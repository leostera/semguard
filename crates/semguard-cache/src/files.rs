//! Per-file results kept by content, shared by every worktree, branch and CI run of a project,
//! and each worktree's stat index, so an unchanged file isn't even read.

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rustc_hash::FxHashMap;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::digest::Digest;
use crate::dir::CacheDir;
use crate::home::Home;
use crate::inputs::Inputs;
use crate::later;
use crate::memory::{Memories, Memory};
use crate::project::ProjectId;
use crate::stat::{Observation, Stat, Timestamp};

/// The key results of one extractor are kept under: its `name` and `version` (bumped
/// whenever what it produces changes) and semguard's version. Shared across machines, so a CI
/// run and a laptop reuse each other's results. A debug build adds its binary's size and
/// mtime: every rebuild is a new key, so a stale result is never read while developing.
#[must_use]
pub fn extractor_key(name: &str, version: u32) -> String {
    let key = format!("{name}-v{version}-{}", env!("CARGO_PKG_VERSION"));
    if cfg!(debug_assertions) {
        let build = std::env::current_exe()
            .and_then(std::fs::metadata)
            .map(|meta| Stat::of(&meta))
            .map_or_else(
                |_| "unknown".to_owned(),
                |stat| Digest::of_bytes(&postcard::to_stdvec(&stat).unwrap_or_default()).short(12),
            );
        format!("{key}-dev{build}")
    } else {
        key
    }
}

/// What one worktree knows of a file: how it was seen, and its content's digest.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Seen {
    observation: Observation,
    digest: Digest,
}

/// How a result was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The file's `stat` was unchanged, so it wasn't read.
    ByStat,
    /// The file was read, and a result for its content was kept (by any worktree).
    ByContent,
    /// Computed.
    Computed,
}

/// What inspecting a file against the stat index found without reading a cached blob.
#[derive(Debug)]
pub enum Inspected {
    /// The file's `stat` matched the previous observation, so it wasn't read.
    StatHit { digest: Digest },
    /// The file was read and digested (stat missed or changed).
    Read { digest: Digest, bytes: Vec<u8> },
}

/// A result, and how it was found.
#[derive(Debug)]
pub struct Loaded<T> {
    pub value: T,
    pub found: Found,
    /// The digest of the file's content.
    pub digest: Digest,
}

/// Per-file results of one extractor for one worktree of one project.
///
/// Never changes an answer by failing: anything unreadable is a miss, anything unwritable
/// is skipped, and a cache that can't be opened computes everything.
#[derive(Debug)]
pub struct FileCache {
    dir: Option<CacheDir>,
    extractor: String,
    tree: String,
    /// When this run started: a `stat` is trusted only if its timestamps are older than this.
    started: Timestamp,
    before: FxHashMap<String, Seen>,
    now: Mutex<FxHashMap<String, Seen>>,
    /// What a server keeps of this cache between checks, if one does.
    memory: Option<Arc<Memory>>,
}

impl FileCache {
    /// The cache of `extractor`'s results for the worktree at `root` of `project`.
    #[must_use]
    pub fn open(home: &Home, project: &ProjectId, root: &Path, extractor: &str) -> Self {
        let started = Timestamp::now();
        let dir = CacheDir::open(&home.project_cache(project));
        let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let tree = format!(
            "trees/{}",
            Digest::of_parts([
                canonical.as_os_str().as_encoded_bytes(),
                extractor.as_bytes()
            ])
        );
        let before = dir
            .as_ref()
            .and_then(|dir| dir.read(&tree))
            .unwrap_or_default();
        Self {
            dir,
            extractor: extractor.to_owned(),
            tree,
            started,
            before,
            now: Mutex::default(),
            memory: None,
        }
    }

    /// The cache, reading through what `memories` keeps of it, and keeping there what it
    /// reads and computes (RFD0019): a check after an edit reads from disk only what
    /// changed. Without `memories`, or if the cache keeps nothing, it's as it was.
    #[must_use]
    pub fn remembering(mut self, memories: Option<&Memories>) -> Self {
        if self.dir.is_some() {
            self.memory = memories.map(|memories| memories.of(&self.tree));
        }
        self
    }

    /// A cache that keeps nothing: every result is computed.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            dir: None,
            extractor: String::new(),
            tree: String::new(),
            started: Timestamp::now(),
            before: FxHashMap::default(),
            now: Mutex::default(),
            memory: None,
        }
    }

    /// The result kept at `key` in `dir`: in memory if it's there, else read (and then
    /// kept in memory).
    fn read<T: DeserializeOwned + Send + Sync + 'static>(
        &self,
        dir: &CacheDir,
        key: &str,
    ) -> Option<Arc<T>> {
        if let Some(memory) = &self.memory
            && let Some(value) = memory.get::<T>(key)
        {
            return Some(value);
        }
        let value = Arc::new(dir.read::<T>(key)?);
        if let Some(memory) = &self.memory {
            memory.put(key, Arc::clone(&value));
        }
        Some(value)
    }

    /// Writes `value` at `key` in `dir`, and keeps it in memory.
    fn write<T: Serialize + Send + Sync + 'static>(
        &self,
        dir: &CacheDir,
        key: &str,
        value: &Arc<T>,
    ) {
        let Some(memory) = &self.memory else {
            dir.write(key, &**value);
            return;
        };
        memory.put(key, Arc::clone(value));
        // A server answers before its disk is written: its next check reads its memory.
        let (dir, key, value) = (dir.clone(), key.to_owned(), Arc::clone(value));
        later::later(move || dir.write(&key, &*value));
    }

    /// Checks `path` against the stat index without reading or writing any per-file blob.
    ///
    /// On a stat hit, returns [`Inspected::StatHit`] without reading the file's bytes.
    /// Otherwise reads the file, hashes it, records it in both `inputs` and the stat index,
    /// and returns [`Inspected::Read`].
    ///
    /// # Errors
    /// If the file can't be stat'd or read.
    pub fn inspect(&self, name: &str, path: &Path, inputs: &Inputs) -> io::Result<Inspected> {
        let stat = match std::fs::metadata(path) {
            Ok(meta) => Stat::of(&meta),
            Err(err) => {
                inputs.kind(path);
                return Err(err);
            }
        };
        if self.dir.is_some()
            && let Some(seen) = self.before.get(name)
            && seen.observation.holds_for(&stat)
        {
            self.remember(name, seen.clone());
            inputs.saw_read(path, stat, seen.digest);
            return Ok(Inspected::StatHit {
                digest: seen.digest,
            });
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => {
                inputs.kind(path);
                return Err(err);
            }
        };
        let digest = Digest::of_bytes(&bytes);
        inputs.saw_read(path, stat, digest);
        self.remember(
            name,
            Seen {
                observation: Observation::new(stat, self.started),
                digest,
            },
        );
        Ok(Inspected::Read { digest, bytes })
    }

    /// The result for the file at `path` (named `name`, relative to the worktree's root):
    /// kept, or computed from its bytes by `compute` and kept.
    ///
    /// # Errors
    /// If the file can't be read.
    pub fn load<T: Serialize + DeserializeOwned + Send + Sync + 'static>(
        &self,
        name: &str,
        path: &Path,
        inputs: &Inputs,
        compute: impl FnOnce(&[u8]) -> T,
    ) -> io::Result<Loaded<Arc<T>>> {
        let stat = match std::fs::metadata(path) {
            Ok(meta) => Stat::of(&meta),
            Err(err) => {
                inputs.kind(path);
                return Err(err);
            }
        };
        if let Some(dir) = &self.dir
            && let Some(seen) = self.before.get(name)
            && seen.observation.holds_for(&stat)
            && let Some(value) = self.read(dir, &self.blob(seen.digest))
        {
            self.remember(name, seen.clone());
            inputs.saw_read(path, stat, seen.digest);
            return Ok(Loaded {
                value,
                found: Found::ByStat,
                digest: seen.digest,
            });
        }

        // The stat is taken before the read: a change after it shows next run.
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => {
                inputs.kind(path);
                return Err(err);
            }
        };
        let digest = Digest::of_bytes(&bytes);
        inputs.saw_read(path, stat, digest);
        self.remember(
            name,
            Seen {
                observation: Observation::new(stat, self.started),
                digest,
            },
        );
        if let Some(dir) = &self.dir
            && let Some(value) = self.read(dir, &self.blob(digest))
        {
            return Ok(Loaded {
                value,
                found: Found::ByContent,
                digest,
            });
        }
        let value = Arc::new(compute(&bytes));
        if let Some(dir) = &self.dir {
            self.write(dir, &self.blob(digest), &value);
        }
        Ok(Loaded {
            value,
            found: Found::Computed,
            digest,
        })
    }

    fn remember(&self, name: &str, seen: Seen) {
        self.now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned(), seen);
    }

    fn blob(&self, digest: Digest) -> String {
        let hex = digest.to_string();
        format!("files/{}/{}/{hex}", self.extractor, &hex[..2])
    }

    /// What was kept as `name` for this worktree by [`Self::keep`]: a result of the whole
    /// worktree, not of one file. `None` if nothing was, or it can't be read.
    #[must_use]
    pub fn kept<T: DeserializeOwned + Send + Sync + 'static>(&self, name: &str) -> Option<Arc<T>> {
        self.read(self.dir.as_ref()?, &format!("{}.{name}", self.tree))
    }

    /// Keeps `value` as `name` for this worktree, if the cache keeps anything.
    pub fn keep<T: Serialize + Send + Sync + 'static>(&self, name: &str, value: T) {
        if let Some(dir) = &self.dir {
            self.write(dir, &format!("{}.{name}", self.tree), &Arc::new(value));
        }
    }

    /// What the last check of this worktree in this process left as `name`: none in a
    /// check of its own process, nor with a cache that keeps nothing.
    #[must_use]
    pub fn left<T: Send + Sync + 'static>(&self, name: &str) -> Option<Arc<T>> {
        self.memory.as_ref()?.left(&format!("{}.{name}", self.tree))
    }

    /// Whether the last check of this worktree saw a file named `name`: one summarized
    /// again was edited since.
    #[must_use]
    pub fn last_saw(&self, name: &str) -> bool {
        self.before.contains_key(name)
    }

    /// What every check of this worktree in this process shares as `name`, and changes in
    /// place: none in a check of its own process, nor with a cache that keeps nothing.
    #[must_use]
    pub fn shared<T: Default + Send + Sync + 'static>(&self, name: &str) -> Option<Arc<T>> {
        let memory = self.memory.as_ref()?;
        Some(memory.left_or_default(&format!("{}.{name}", self.tree)))
    }

    /// Whether a check leaves anything for the next: only one with a memory (in `semguard
    /// server`) does.
    #[must_use]
    pub fn leaves(&self) -> bool {
        self.memory.is_some()
    }

    /// Leaves `value` as `name` for the next check of this worktree in this process, if
    /// there's one to leave it for.
    pub fn leave<T: Send + Sync + 'static>(&self, name: &str, value: T) {
        if let Some(memory) = &self.memory {
            memory.leave(&format!("{}.{name}", self.tree), value);
        }
    }

    /// Keeps what this run saw of the worktree, if it differs from what the last run saw;
    /// and drops from memory what it didn't use.
    pub fn save(&self) {
        if let Some(memory) = &self.memory {
            memory.sweep();
        }
        let Some(dir) = &self.dir else { return };
        let now = self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *now != self.before {
            if self.memory.is_some() {
                let (dir, tree, now) = (dir.clone(), self.tree.clone(), now.clone());
                later::later(move || dir.write(&tree, &now));
            } else {
                dir.write(&self.tree, &*now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn cache(home: &Path, root: &Path) -> FileCache {
        FileCache::open(
            &Home::at(home.to_path_buf()),
            &ProjectId::named("test"),
            root,
            "len-v1",
        )
    }

    fn len(cache: &FileCache, root: &Path, name: &str) -> (usize, Found) {
        let loaded = cache
            .load(name, &root.join(name), &Inputs::new(), <[u8]>::len)
            .unwrap();
        (*loaded.value, loaded.found)
    }

    #[test]
    fn a_remembered_result_is_read_from_memory_not_the_disk() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("x.rs"), "fn x() {}").unwrap();
        let memories = Memories::default();
        let first = cache(home.path(), root.path()).remembering(Some(&memories));
        assert_eq!(len(&first, root.path(), "x.rs"), (9, Found::Computed));
        first.save();
        crate::flush();

        // The disk forgets it: the memory doesn't, so it isn't computed again.
        fs::remove_dir_all(home.path().join("cache")).unwrap();
        let second = cache(home.path(), root.path()).remembering(Some(&memories));
        let computed = std::sync::atomic::AtomicBool::new(false);
        let loaded = second
            .load("x.rs", &root.path().join("x.rs"), &Inputs::new(), |bytes| {
                computed.store(true, std::sync::atomic::Ordering::Relaxed);
                bytes.len()
            })
            .unwrap();
        assert_eq!((*loaded.value, loaded.found), (9, Found::ByContent));
        assert!(!computed.into_inner());
        second.save();
        assert_eq!(memories.len(), 1, "it was used, so it's kept");

        // A check that doesn't read it drops it.
        cache(home.path(), root.path())
            .remembering(Some(&memories))
            .save();
        assert!(memories.is_empty());
    }

    #[test]
    fn what_a_server_keeps_is_on_disk_once_its_writes_are_flushed() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("x.rs"), "fn x() {}").unwrap();
        let memories = Memories::default();
        let served = cache(home.path(), root.path()).remembering(Some(&memories));
        assert_eq!(len(&served, root.path(), "x.rs"), (9, Found::Computed));
        served.keep("answers", vec![1_u8, 2, 3]);
        served.save();
        crate::flush();

        // Another process reads it from the disk.
        let other = cache(home.path(), root.path());
        assert_eq!(len(&other, root.path(), "x.rs"), (9, Found::ByContent));
        assert_eq!(
            other.kept::<Vec<u8>>("answers").as_deref(),
            Some(&vec![1, 2, 3])
        );
        assert!(
            other.before.contains_key("x.rs"),
            "and what it saw of the worktree"
        );
    }

    #[test]
    fn a_result_is_kept_by_content_across_worktrees() {
        let home = tempfile::tempdir().unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(a.path().join("x.rs"), "fn x() {}").unwrap();
        fs::write(b.path().join("x.rs"), "fn x() {}").unwrap();

        let first = cache(home.path(), a.path());
        assert_eq!(len(&first, a.path(), "x.rs"), (9, Found::Computed));
        first.save();

        // Another worktree with the same file: read, but not computed.
        let other = cache(home.path(), b.path());
        assert_eq!(len(&other, b.path(), "x.rs"), (9, Found::ByContent));
    }

    #[test]
    fn a_changed_file_is_computed_again() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("x.rs"), "fn x() {}").unwrap();
        let first = cache(home.path(), root.path());
        len(&first, root.path(), "x.rs");
        first.save();

        fs::write(root.path().join("x.rs"), "fn longer() {}").unwrap();
        let second = cache(home.path(), root.path());
        assert_eq!(len(&second, root.path(), "x.rs"), (14, Found::Computed));
    }

    #[test]
    fn a_fresh_stat_is_not_trusted() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("x.rs"), "fn x() {}").unwrap();
        let first = cache(home.path(), root.path());
        len(&first, root.path(), "x.rs");
        first.save();

        // Written just now: within the racy window, so it's read again (and found by content).
        let second = cache(home.path(), root.path());
        assert_eq!(len(&second, root.path(), "x.rs"), (9, Found::ByContent));
    }

    #[test]
    fn a_disabled_cache_computes_everything() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("x.rs"), "fn x() {}").unwrap();
        let cache = FileCache::disabled();
        assert_eq!(len(&cache, root.path(), "x.rs"), (9, Found::Computed));
        assert_eq!(len(&cache, root.path(), "x.rs"), (9, Found::Computed));
    }
}
