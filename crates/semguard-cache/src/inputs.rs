//! What a check read of a project, and whether any of it changed since (RFD0002, "Inputs").
//!
//! A check reads the project only through an [`Inputs`], which records every file it read,
//! every path whose kind it asked (a module file looked for, a `src/main.rs` that isn't
//! there), and every directory it listed. [`Inputs::changed`] looks at each again: a report
//! is still the project's report exactly when nothing it was computed from changed.

use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHasher};

use crate::digest::Digest;
use crate::stat::{Observation, Stat, Timestamp};

/// What is at a path, following symlinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Missing,
    File,
    Dir,
    /// Something else, or something that couldn't be looked at.
    Other,
}

impl Kind {
    fn of(path: &Path) -> Self {
        match fs::metadata(path) {
            Ok(meta) if meta.is_file() => Self::File,
            Ok(meta) if meta.is_dir() => Self::Dir,
            Err(err) if err.kind() == io::ErrorKind::NotFound => Self::Missing,
            Ok(_) | Err(_) => Self::Other,
        }
    }
}

/// How a path was looked at. A path looked at in two ways is two inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Look {
    /// [`Inputs::kind`].
    Kind,
    /// [`Inputs::read`].
    Read,
    /// [`Inputs::read_dir`].
    List,
    /// [`Inputs::entries`].
    Entries,
    /// [`Inputs::shebang_interpreter`].
    Shebang,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    Kind(Kind),
    /// A file's bytes: its `stat` when read, and the digest of what was read, for when the
    /// `stat` can't vouch for it.
    Read {
        observation: Observation,
        digest: Digest,
    },
    /// A directory's names: the digest of them, sorted.
    Listed(Digest),
    /// A directory's entries: its `stat` when listed, and the digest of its entries'
    /// sorted names and kinds, for when the `stat` can't vouch for them.
    Entries {
        observation: Observation,
        digest: Digest,
    },
    /// The interpreter named by a file's `#!` line, if any.
    Shebang {
        observation: Observation,
        interpreter: Option<String>,
    },
}

/// What one check read of a project.
#[derive(Debug)]
pub struct Inputs {
    /// When the check started: a `stat` vouches for a file only once it's older than this
    /// by the racy window.
    started: Timestamp,
    seen: Shards<Shard>,
    /// Each directory listed with [`Inputs::entries`], as it was: every frontend walks the
    /// tree, and a check lists each directory once.
    listed: Shards<FxHashMap<PathBuf, Listed>>,
    /// What the check before this one listed: a directory whose `stat` vouches for its
    /// listing then isn't listed again.
    before: FxHashMap<PathBuf, Listed>,
}

/// A directory's entries, sorted, each with its kind.
pub type Listing = Arc<[(PathBuf, Kind)]>;

/// A directory as it was listed: its `stat` then, and its entries.
#[derive(Debug, Clone)]
struct Listed {
    observation: Observation,
    digest: Digest,
    entries: Listing,
}

/// How many locks what was seen, and what was listed, are each spread over: a parallel
/// walk lists and records from every thread at once, and one lock had them waiting on each
/// other.
const SHARDS: usize = 64;

type Shard = FxHashMap<(PathBuf, Look), Seen>;

/// What is kept of each path, in shards by path.
#[derive(Debug)]
struct Shards<T> {
    shards: [Mutex<T>; SHARDS],
}

impl<T: Default> Default for Shards<T> {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::default()),
        }
    }
}

impl<T> Shards<T> {
    /// The shard of `path`.
    fn of(&self, path: &Path) -> MutexGuard<'_, T> {
        let mut hasher = FxHasher::default();
        path.hash(&mut hasher);
        // The remainder is below `SHARDS`, so it fits.
        #[allow(clippy::cast_possible_truncation)]
        let shard = (hasher.finish() % SHARDS as u64) as usize;
        lock(&self.shards[shard])
    }

    /// Every shard, locked.
    fn all(&self) -> Vec<MutexGuard<'_, T>> {
        self.shards.iter().map(lock).collect()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for Inputs {
    fn default() -> Self {
        Self::new()
    }
}

impl Inputs {
    #[must_use]
    pub fn new() -> Self {
        Self {
            started: Timestamp::now(),
            seen: Shards::default(),
            listed: Shards::default(),
            before: FxHashMap::default(),
        }
    }

    /// What a check after `previous` reads: a directory whose `stat` is what it was when
    /// `previous` listed it has the entries it had, as a file whose `stat` is the same has
    /// the same contents. A long-running process checks a project again this way, and
    /// lists only the directories an edit changed.
    #[must_use]
    pub fn after(previous: &Self) -> Self {
        Self {
            before: previous
                .listed
                .all()
                .iter()
                .flat_map(|shard| shard.iter())
                .map(|(path, listed)| (path.clone(), listed.clone()))
                .collect(),
            ..Self::new()
        }
    }

    /// When the check started: what a `stat` taken during it is observed as of.
    #[must_use]
    pub const fn started(&self) -> Timestamp {
        self.started
    }

    fn record(&self, path: &Path, look: Look, seen: Seen) {
        self.seen.of(path).insert((path.to_path_buf(), look), seen);
    }

    /// The digest of what was read: every file's contents, every path's kind and every
    /// directory's entries, not when they were seen. The same project read the same way has
    /// the same fingerprint, whatever its files' times.
    #[must_use]
    pub fn fingerprint(&self) -> Digest {
        self.fingerprint_of(|_, _| true)
    }

    /// The digest of what was read at the paths, and the ways, `keep` keeps, as
    /// [`Inputs::fingerprint`].
    #[must_use]
    pub fn fingerprint_of(&self, keep: impl Fn(&Path, Look) -> bool) -> Digest {
        let shards = self.seen.all();
        let mut entries: Vec<(&PathBuf, Look, Vec<u8>)> = shards
            .iter()
            .flat_map(|shard| shard.iter())
            .filter(|((path, look), _)| keep(path, *look))
            .map(|((path, look), seen)| {
                let what = match seen {
                    Seen::Kind(kind) => vec![*kind as u8],
                    Seen::Read { digest, .. }
                    | Seen::Listed(digest)
                    | Seen::Entries { digest, .. } => digest.as_ref().to_vec(),
                    Seen::Shebang { interpreter, .. } => interpreter
                        .as_deref()
                        .map_or_else(Vec::new, |s| s.as_bytes().to_vec()),
                };
                (path, *look, what)
            })
            .collect();
        entries.sort();
        let looks: Vec<[u8; 1]> = entries.iter().map(|(_, look, _)| [*look as u8]).collect();
        Digest::of_parts(
            entries
                .iter()
                .zip(&looks)
                .flat_map(|((path, _, what), look)| {
                    [
                        path.as_os_str().as_encoded_bytes(),
                        look.as_slice(),
                        what.as_slice(),
                    ]
                }),
        )
    }

    /// What is at `path`.
    pub fn kind(&self, path: &Path) -> Kind {
        let kind = Kind::of(path);
        self.record(path, Look::Kind, Seen::Kind(kind));
        kind
    }

    pub fn is_file(&self, path: &Path) -> bool {
        self.kind(path) == Kind::File
    }

    pub fn is_dir(&self, path: &Path) -> bool {
        self.kind(path) == Kind::Dir
    }

    /// The bytes of the file at `path`.
    ///
    /// # Errors
    /// If it can't be read; what is at `path` is recorded instead.
    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        // The stat is taken before the read: a change between them shows as changed.
        let read = fs::metadata(path).and_then(|meta| Ok((Stat::of(&meta), fs::read(path)?)));
        match read {
            Ok((stat, bytes)) => {
                self.saw_read(path, stat, Digest::of_bytes(&bytes));
                Ok(bytes)
            }
            Err(err) => {
                self.kind(path);
                Err(err)
            }
        }
    }

    /// The file at `path`, as UTF-8.
    ///
    /// # Errors
    /// If it can't be read, or isn't UTF-8.
    pub fn read_to_string(&self, path: &Path) -> io::Result<String> {
        String::from_utf8(self.read(path)?)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }

    /// The interpreter basename named by a `#!` shebang on the first line of `path`
    /// (e.g. `bash` for `#!/usr/bin/env bash` or `sh` for `#!/bin/sh`), reading at most
    /// 256 bytes and caching the result per path on this [`Inputs`].
    #[must_use]
    pub fn shebang_interpreter(&self, path: &Path) -> Option<String> {
        if let Some(Seen::Shebang { interpreter, .. }) =
            self.seen.of(path).get(&(path.to_path_buf(), Look::Shebang))
        {
            return interpreter.clone();
        }
        let Ok(meta) = fs::metadata(path) else {
            self.kind(path);
            return None;
        };
        let stat = Stat::of(&meta);
        let interpreter = read_shebang(path);
        self.record(
            path,
            Look::Shebang,
            Seen::Shebang {
                observation: Observation::new(stat, self.started),
                interpreter: interpreter.clone(),
            },
        );
        interpreter
    }

    /// That the file at `path` had `stat`, and bytes whose digest is `digest`: for a reader
    /// (the file cache) that knows its digest without reading it again.
    pub fn saw_read(&self, path: &Path, stat: Stat, digest: Digest) {
        let observation = Observation::new(stat, self.started);
        self.record(
            path,
            Look::Read,
            Seen::Read {
                observation,
                digest,
            },
        );
    }

    /// The entries of the directory at `path`, sorted.
    ///
    /// # Errors
    /// If it can't be listed; what is at `path` is recorded instead.
    pub fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        match list(path) {
            Ok((entries, digest)) => {
                self.record(path, Look::List, Seen::Listed(digest));
                Ok(entries)
            }
            Err(err) => {
                self.kind(path);
                Err(err)
            }
        }
    }

    /// The entries of the directory at `path`, sorted, each with its kind (not following
    /// symlinks: a symlink is [`Kind::Other`]). One input: the names and kinds together,
    /// as the directory gives them, without a `stat` per entry. Listed once per check:
    /// asked again, it's what it was; and not at all if the check before this one
    /// listed it, and its `stat` vouches that nothing was added, removed or renamed in it
    /// since.
    ///
    /// # Errors
    /// If it can't be listed; what is at `path` is recorded instead.
    pub fn entries(&self, path: &Path) -> io::Result<Listing> {
        if let Some(listed) = self.listed.of(path).get(path) {
            return Ok(Arc::clone(&listed.entries));
        }
        // The stat is taken before the listing: a change between them shows as changed.
        let listed = fs::metadata(path).and_then(|meta| {
            let stat = Stat::of(&meta);
            match self.before.get(path) {
                Some(before) if before.observation.holds_for(&stat) => Ok(before.clone()),
                _ => typed_list(path).map(|(entries, digest)| Listed {
                    observation: Observation::new(stat, self.started),
                    digest,
                    entries: entries.into(),
                }),
            }
        });
        match listed {
            Ok(listed) => {
                let seen = Seen::Entries {
                    observation: listed.observation,
                    digest: listed.digest,
                };
                self.record(path, Look::Entries, seen);
                let entries = Arc::clone(&listed.entries);
                self.listed.of(path).insert(path.to_path_buf(), listed);
                Ok(entries)
            }
            Err(err) => {
                self.kind(path);
                Err(err)
            }
        }
    }

    /// How many inputs there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.seen.all().iter().map(|shard| shard.len()).sum()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// An input that changed since it was recorded, or `None` if none did. Inputs are
    /// looked at in parallel: a large project has tens of thousands.
    ///
    /// A file whose `stat` is the same, and old enough that a change within its timestamp
    /// would show, is the same file. One that can't be vouched for by its `stat` is read
    /// again: if its digest is the same, it is the same file, and is observed again, now.
    /// A directory's entries are looked at the same way: its `stat` changes when an entry
    /// is added, removed or renamed.
    #[must_use]
    pub fn changed(&self) -> Option<PathBuf> {
        let now = Timestamp::now();
        self.seen.shards.par_iter().find_map_any(|shard| {
            lock(shard)
                .iter_mut()
                .find_map(|((path, _), seen)| (!still(path, seen, now)).then(|| path.clone()))
        })
    }
}

/// Whether what was seen of `path` is still what's there; a file vouched for by its digest,
/// not its `stat`, is observed again, now.
fn still(path: &Path, seen: &mut Seen, now: Timestamp) -> bool {
    match seen {
        Seen::Kind(kind) => Kind::of(path) == *kind,
        Seen::Listed(digest) => list(path).is_ok_and(|(_, now)| now == *digest),
        Seen::Entries {
            observation,
            digest,
        } => match fs::metadata(path) {
            Err(_) => false,
            Ok(meta) => {
                let stat = Stat::of(&meta);
                if observation.holds_for(&stat) {
                    true
                } else if typed_list(path).is_ok_and(|(_, listed)| listed == *digest) {
                    *observation = Observation::new(stat, now);
                    true
                } else {
                    false
                }
            }
        },
        Seen::Read {
            observation,
            digest,
        } => match fs::metadata(path) {
            Err(_) => false,
            Ok(meta) => {
                let stat = Stat::of(&meta);
                if observation.holds_for(&stat) {
                    true
                } else if stat.size() != observation.stat().size() {
                    false
                } else if fs::read(path).is_ok_and(|bytes| Digest::of_bytes(&bytes) == *digest) {
                    *observation = Observation::new(stat, now);
                    true
                } else {
                    false
                }
            }
        },
        Seen::Shebang {
            observation,
            interpreter,
        } => match fs::metadata(path) {
            Err(_) => false,
            Ok(meta) => {
                let stat = Stat::of(&meta);
                if observation.holds_for(&stat) {
                    true
                } else if read_shebang(path) == *interpreter {
                    *observation = Observation::new(stat, now);
                    true
                } else {
                    false
                }
            }
        },
    }
}

/// Reads up to 256 bytes of `path` and extracts the shebang interpreter basename, if any.
fn read_shebang(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf).ok()?;
    parse_shebang(&buf[..n])
}

/// Parses `#! /usr/bin/env [-S] <interp>` or `#! /bin/<interp>` into `<interp>`.
fn parse_shebang(bytes: &[u8]) -> Option<String> {
    if !bytes.starts_with(b"#!") {
        return None;
    }
    let line_end = bytes
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(bytes.len());
    let line = std::str::from_utf8(&bytes[2..line_end]).ok()?.trim();
    let mut parts = line.split_whitespace();
    let first = parts.next()?;
    let cmd = first.rsplit('/').next().unwrap_or(first);
    if cmd == "env" {
        for arg in parts {
            if arg.starts_with('-') || arg.contains('=') {
                continue;
            }
            let name = arg.rsplit('/').next().unwrap_or(arg);
            return (!name.is_empty()).then(|| name.to_owned());
        }
        None
    } else {
        (!cmd.is_empty()).then(|| cmd.to_owned())
    }
}

/// A directory's entries, sorted, and the digest of their names.
fn list(path: &Path) -> io::Result<(Vec<PathBuf>, Digest)> {
    let mut entries: Vec<PathBuf> = fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<_>>()?;
    entries.sort();
    let digest = Digest::of_parts(
        entries
            .iter()
            .filter_map(|entry| entry.file_name())
            .map(std::ffi::OsStr::as_encoded_bytes),
    );
    Ok((entries, digest))
}

/// A directory's entries with their kinds, sorted, and the digest of both.
fn typed_list(path: &Path) -> io::Result<(Vec<(PathBuf, Kind)>, Digest)> {
    let mut entries: Vec<(PathBuf, Kind)> = fs::read_dir(path)?
        .map(|entry| {
            let entry = entry?;
            let kind = match entry.file_type() {
                Ok(kind) if kind.is_file() => Kind::File,
                Ok(kind) if kind.is_dir() => Kind::Dir,
                Ok(_) | Err(_) => Kind::Other,
            };
            Ok((entry.path(), kind))
        })
        .collect::<io::Result<_>>()?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let kinds: Vec<[u8; 1]> = entries.iter().map(|(_, kind)| [*kind as u8]).collect();
    let digest = Digest::of_parts(entries.iter().zip(&kinds).flat_map(|((entry, _), kind)| {
        [
            entry
                .file_name()
                .map_or(&[][..], std::ffi::OsStr::as_encoded_bytes),
            kind.as_slice(),
        ]
    }));
    Ok((entries, digest))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_typed_listing_changes_with_a_name_or_a_kind() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a"), "").unwrap();
        let inputs = Inputs::new();
        let entries = inputs.entries(tmp.path()).unwrap();
        assert_eq!(&*entries, [(tmp.path().join("a"), Kind::File)]);
        assert_eq!(inputs.changed(), None);
        fs::remove_file(tmp.path().join("a")).unwrap();
        fs::create_dir(tmp.path().join("a")).unwrap();
        assert_eq!(
            inputs.changed(),
            Some(tmp.path().to_path_buf()),
            "a file became a directory"
        );
    }

    #[test]
    fn a_directory_is_listed_once_per_check_and_a_change_to_it_still_shows() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a"), "").unwrap();
        let inputs = Inputs::new();
        let first = inputs.entries(tmp.path()).unwrap();
        fs::write(tmp.path().join("b"), "").unwrap();
        let again = inputs.entries(tmp.path()).unwrap();
        assert_eq!(
            first, again,
            "every frontend reads the listing the check started with"
        );
        assert_eq!(inputs.changed(), Some(tmp.path().to_path_buf()));
    }

    /// What a check that started well after `dir`'s last change listed of it: its `stat`
    /// vouches for what was listed.
    fn listed_long_after(dir: &Path, entries: Listing) -> Inputs {
        let stat = Stat::of(&fs::metadata(dir).unwrap());
        let later = Timestamp::now() + Duration::from_secs(10);
        let previous = Inputs::new();
        let listed = Listed {
            observation: Observation::new(stat, later),
            digest: Digest::of_bytes(b"what was listed"),
            entries,
        };
        previous.listed.of(dir).insert(dir.to_path_buf(), listed);
        previous
    }

    #[test]
    fn a_directory_its_stat_vouches_for_is_not_listed_again() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a"), "").unwrap();
        // Not what's in it: it can only be what was listed before.
        let before: Listing = vec![(tmp.path().join("listed before"), Kind::File)].into();
        let previous = listed_long_after(tmp.path(), Arc::clone(&before));
        let inputs = Inputs::after(&previous);
        assert_eq!(inputs.entries(tmp.path()).unwrap(), before);
        assert_eq!(inputs.changed(), None, "and its stat vouches for it again");
    }

    #[test]
    fn a_directory_changed_since_it_was_listed_is_listed_again() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a"), "").unwrap();
        let before: Listing = vec![(tmp.path().join("a"), Kind::File)].into();
        let previous = listed_long_after(tmp.path(), before);
        fs::write(tmp.path().join("b"), "").unwrap();
        // Its time put back, as a tool may: its ctime still changed.
        let past = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        fs::File::open(tmp.path())
            .unwrap()
            .set_modified(past)
            .unwrap();
        let inputs = Inputs::after(&previous);
        assert_eq!(
            &*inputs.entries(tmp.path()).unwrap(),
            [
                (tmp.path().join("a"), Kind::File),
                (tmp.path().join("b"), Kind::File)
            ]
        );
    }

    #[test]
    fn the_same_reads_have_the_same_fingerprint() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.rs");
        let fingerprint = || {
            let inputs = Inputs::new();
            inputs.read(&file).unwrap();
            inputs.is_file(&tmp.path().join("b.rs"));
            inputs.fingerprint()
        };
        fs::write(&file, "fn a() {}").unwrap();
        let first = fingerprint();
        fs::write(&file, "fn a() {}").unwrap();
        assert_eq!(fingerprint(), first, "a file written again, unchanged");
        fs::write(&file, "fn b() {}").unwrap();
        assert_ne!(fingerprint(), first, "a file changed");
        fs::write(&file, "fn a() {}").unwrap();
        fs::write(tmp.path().join("b.rs"), "").unwrap();
        assert_ne!(fingerprint(), first, "a file looked for appeared");
    }

    #[test]
    fn nothing_changed_is_nothing_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.rs");
        fs::write(&file, "fn a() {}").unwrap();
        let inputs = Inputs::new();
        assert_eq!(inputs.read(&file).unwrap(), b"fn a() {}");
        assert!(!inputs.is_file(&tmp.path().join("b.rs")));
        inputs.read_dir(tmp.path()).unwrap();
        assert_eq!(inputs.len(), 3);
        assert_eq!(inputs.changed(), None);
    }

    #[test]
    fn a_file_changed_is_seen() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.rs");
        fs::write(&file, "fn a() {}").unwrap();
        let inputs = Inputs::new();
        inputs.read(&file).unwrap();
        // The same size: only the content says it changed.
        fs::write(&file, "fn b() {}").unwrap();
        assert_eq!(inputs.changed(), Some(file));
    }

    #[test]
    fn a_file_touched_but_not_changed_is_the_same_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.rs");
        fs::write(&file, "fn a() {}").unwrap();
        let inputs = Inputs::new();
        inputs.read(&file).unwrap();
        fs::write(&file, "fn a() {}").unwrap();
        assert_eq!(inputs.changed(), None);
    }

    #[test]
    fn a_file_where_one_was_looked_for_is_seen() {
        let tmp = tempfile::tempdir().unwrap();
        let probed = tmp.path().join("b.rs");
        let inputs = Inputs::new();
        assert!(!inputs.is_file(&probed));
        assert!(inputs.read(&tmp.path().join("c.rs")).is_err());
        assert_eq!(inputs.changed(), None);
        fs::write(&probed, "").unwrap();
        assert_eq!(inputs.changed(), Some(probed));
    }

    #[test]
    fn an_entry_added_to_a_listed_directory_is_seen() {
        let tmp = tempfile::tempdir().unwrap();
        let inputs = Inputs::new();
        assert_eq!(inputs.read_dir(tmp.path()).unwrap(), Vec::<PathBuf>::new());
        fs::create_dir(tmp.path().join("crate")).unwrap();
        assert_eq!(inputs.changed(), Some(tmp.path().to_path_buf()));
    }
}
