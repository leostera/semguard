//! Rules that read the syntax of a language whose files are summarized (Rust's comments,
//! RFD0008; Swift's and C#, RFD0009), checked one file at a time over the syntax its
//! summary has. What each finds in a file is kept by the file's path and content, so a
//! check evaluates them again only in files that changed.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use rayon::prelude::*;
use rustc_hash::FxHashMap;
use semguard_cache::{Digest, FileCache, Inputs, Inspected};
use semguard_graph::FactSet;
use semguard_lang::{
    FileStats, Frontend, NumberedFile, NumberedFileWithStrings, Summarized as LangSummarized,
};
use semguard_lang_rust::FileSource;
use serde::{Deserialize, Serialize};

use crate::evaluate::EvalError;
use crate::files::{self, Answer, Checked, FileChecks};

const STREAM_CHUNK_SIZE: usize = 256;
/// Files at or above this byte size serialize AST extraction + evaluation so parallel workers
/// never hold multiple 6–24 MiB generated files' AST stores simultaneously (e.g. Linux `asic_reg`).
const GIANT_FILE_BYTES: usize = 4 * 1024 * 1024;
static GIANT_FILE_GATE: Mutex<()> = Mutex::new(());

/// A summarized file: its per-file facts come either as pre-numbered full-AST facts or
/// as a [`FactSet`] from its summary.
pub trait Summarized: Sync {
    /// Its path from the root.
    fn name(&self) -> &str;
    fn digest(&self) -> Digest;
    fn facts(&self) -> FactSet;
    fn numbered(&self, _root: &Path, _inputs: &Inputs) -> Option<NumberedFile> {
        None
    }
    fn numbered_with_strings(
        &self,
        root: &Path,
        inputs: &Inputs,
    ) -> Option<NumberedFileWithStrings> {
        self.numbered(root, inputs)
            .map(|(facts, defs)| (facts, defs, None))
    }
}

impl<S: Summarized> Summarized for &S {
    fn name(&self) -> &str {
        (*self).name()
    }

    fn digest(&self) -> Digest {
        (*self).digest()
    }

    fn facts(&self) -> FactSet {
        (*self).facts()
    }

    fn numbered(&self, root: &Path, inputs: &Inputs) -> Option<NumberedFile> {
        (*self).numbered(root, inputs)
    }

    fn numbered_with_strings(
        &self,
        root: &Path,
        inputs: &Inputs,
    ) -> Option<NumberedFileWithStrings> {
        (*self).numbered_with_strings(root, inputs)
    }
}

impl Summarized for FileSource<'_> {
    fn name(&self) -> &str {
        FileSource::name(self)
    }

    fn digest(&self) -> Digest {
        FileSource::digest(self)
    }

    fn facts(&self) -> FactSet {
        FactSet::new()
    }

    fn numbered(&self, root: &Path, inputs: &Inputs) -> Option<NumberedFile> {
        FileSource::numbered(self, root, inputs)
    }
}

impl<F: semguard_lang::Frontend> Summarized for semguard_lang::Source<F> {
    fn name(&self) -> &str {
        &self.name
    }

    fn digest(&self) -> Digest {
        self.digest
    }

    fn facts(&self) -> FactSet {
        semguard_lang::Source::facts(self)
    }

    fn numbered(&self, root: &Path, inputs: &Inputs) -> Option<NumberedFile> {
        semguard_lang::Source::numbered_facts(self, root, inputs)
    }

    fn numbered_with_strings(
        &self,
        root: &Path,
        inputs: &Inputs,
    ) -> Option<NumberedFileWithStrings> {
        semguard_lang::Source::numbered_facts_with_strings(self, root, inputs)
    }
}

/// Compact cache of per-file check results: stores rule keys once for the whole repository
/// and only non-empty per-rule answer blobs per file (avoiding millions of empty entries on
/// 60k+ file codebases).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct KeptCache {
    keys: Vec<String>,
    files: FxHashMap<String, KeptFile>,
}

/// What a file's checks found, as [`files::encode`] keeps it, storing only rules that had at
/// least one answer (indexed into [`KeptCache::keys`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeptFile {
    digest: Digest,
    found: Vec<(u16, Vec<u8>)>,
}

impl KeptCache {
    /// Maps each requested rule key to its index in `self.keys`, if every requested key is
    /// already present in this cache.
    fn key_indices(&self, keys: &[String]) -> Option<Vec<u16>> {
        keys.iter()
            .map(|key| {
                self.keys
                    .iter()
                    .position(|kept| kept == key)
                    .and_then(|ix| u16::try_from(ix).ok())
            })
            .collect()
    }

    /// Decodes the cached answers for `name` if its `digest` matches and every requested key
    /// is covered by `key_map`.
    fn answers(&self, name: &str, digest: Digest, key_map: &[u16]) -> Option<Vec<Vec<Answer>>> {
        let file = self.files.get(name)?;
        if file.digest != digest {
            return None;
        }
        key_map
            .iter()
            .map(
                |&idx| match file.found.iter().find(|(kept, _)| *kept == idx) {
                    Some((_, bytes)) => files::decode(bytes),
                    None => Some(Vec::new()),
                },
            )
            .collect()
    }

    /// Remaps an existing file entry's rule indices into a new `keys` table when reusing it.
    fn remap_entry(&self, name: &str, key_map: &[u16]) -> Option<KeptFile> {
        let existing = self.files.get(name)?;
        let mut found = Vec::new();
        for (new_idx, &old_idx) in key_map.iter().enumerate() {
            if let Some((_, bytes)) = existing.found.iter().find(|(kept, _)| *kept == old_idx)
                && let Ok(new_idx) = u16::try_from(new_idx)
            {
                found.push((new_idx, bytes.clone()));
            }
        }
        Some(KeptFile {
            digest: existing.digest,
            found,
        })
    }
}

/// Incremental per-chunk evaluator for [`semguard_lang::load_walked_streaming`].
/// Evaluates each chunk while its parsed AST trees are still hot, reusing already-encoded
/// cache entries for unchanged files instead of re-encoding the entire repository on an edit.
pub struct StreamChecker<'a> {
    checks: &'a FileChecks<'a>,
    root: &'a Path,
    inputs: &'a Inputs,
    kept: Arc<KeptCache>,
    key_map: Option<Vec<u16>>,
    checked: Checked,
    updated: Vec<(String, KeptFile)>,
    seen: Vec<String>,
    dirty: bool,
}

impl<'a> StreamChecker<'a> {
    #[must_use]
    pub fn new(
        checks: &'a FileChecks<'a>,
        root: &'a Path,
        inputs: &'a Inputs,
        cache: &FileCache,
        kept_as: &str,
    ) -> Self {
        let kept: Arc<KeptCache> = if checks.is_empty() {
            Arc::default()
        } else {
            cache.kept(kept_as).unwrap_or_default()
        };
        let key_map = kept.key_indices(checks.keys());
        Self {
            checks,
            root,
            inputs,
            kept,
            key_map,
            checked: Checked::default(),
            updated: Vec::new(),
            seen: Vec::new(),
            dirty: false,
        }
    }

    /// Evaluates one chunk of summarized sources.
    ///
    /// # Errors
    /// If a rule can't be evaluated.
    pub fn check_chunk<S: Summarized>(&mut self, sources: &[S]) -> Result<(), EvalError> {
        if self.checks.is_empty() || sources.is_empty() {
            return Ok(());
        }
        let kept = &self.kept;
        let key_map = self.key_map.as_deref();
        let checks = self.checks;
        let root = self.root;
        let inputs = self.inputs;
        let parallel_rules = sources.len() == 1;
        let found: Vec<(Vec<Vec<Answer>>, Option<KeptFile>)> = sources
            .par_iter()
            .map(|source| {
                let reused =
                    key_map.and_then(|map| kept.answers(source.name(), source.digest(), map));
                let (answers, newly_kept) = if let Some(answers) = reused {
                    (answers, None)
                } else {
                    let answers = match source.numbered_with_strings(root, inputs) {
                        Some((numbered, definitions, hashes)) => checks
                            .check_numbered_with_strings(
                                numbered,
                                source.name(),
                                definitions,
                                hashes.as_ref(),
                                parallel_rules,
                            )?,
                        None if parallel_rules => checks.check(&source.facts())?,
                        None => checks.check_serial(&source.facts())?,
                    };
                    let encoded = encode_kept(source.digest(), &answers);
                    (answers, Some(encoded))
                };
                checks.report_file(&answers);
                Ok((answers, newly_kept))
            })
            .collect::<Result<_, EvalError>>()?;
        for (source, (answers, newly_kept)) in sources.iter().zip(found) {
            self.seen.push(source.name().to_owned());
            if let Some(entry) = newly_kept {
                self.dirty = true;
                self.updated.push((source.name().to_owned(), entry));
            }
            self.checked.add(self.checks, answers);
        }
        Ok(())
    }

    /// Saves updated per-file results to `cache` and returns the collected violations.
    pub fn finish(mut self, cache: &FileCache, kept_as: &str) -> Checked {
        if !self.checks.is_empty() && (self.dirty || self.kept.files.len() != self.seen.len()) {
            let mut files: FxHashMap<String, KeptFile> =
                FxHashMap::with_capacity_and_hasher(self.seen.len(), rustc_hash::FxBuildHasher);
            if let Some(map) = &self.key_map {
                let same_keys = self.kept.keys == self.checks.keys();
                for name in self.seen {
                    let entry = if same_keys {
                        self.kept.files.get(&name).cloned()
                    } else {
                        self.kept.remap_entry(&name, map)
                    };
                    if let Some(entry) = entry {
                        files.insert(name, entry);
                    }
                }
            }
            for (name, entry) in self.updated {
                files.insert(name, entry);
            }
            cache.keep(
                kept_as,
                KeptCache {
                    keys: self.checks.keys().to_vec(),
                    files,
                },
            );
        }
        self.checked.took = self.checks.took();
        self.checked
    }
}

/// Streams per-file rules directly over `F`'s walked files in bounded chunks without building
/// `FileSummary` blobs or a project graph. Used when no project-level rule needs the graph.
///
/// # Errors
/// If a rule can't be evaluated.
pub fn check_walked_files_only<F: Frontend>(
    checks: &FileChecks<'_>,
    files: Vec<semguard_lang::layout::SourceFile>,
    inputs: &Inputs,
    cache: &FileCache,
    kept_as: &str,
) -> Result<(Checked, FileStats), EvalError> {
    let mut stats = FileStats::default();
    if checks.is_empty() {
        stats.by_stat = files.len();
        return Ok((Checked::default(), stats));
    }
    let kept: Arc<KeptCache> = cache.kept(kept_as).unwrap_or_default();
    let key_map = kept.key_indices(checks.keys());
    let mut checked = Checked::default();
    let mut updated: Vec<(String, KeptFile)> = Vec::new();
    let mut seen: Vec<String> = Vec::with_capacity(files.len());
    let mut dirty = false;

    let mut iter = files.into_iter();
    loop {
        let batch: Vec<semguard_lang::layout::SourceFile> =
            iter.by_ref().take(STREAM_CHUNK_SIZE).collect();
        if batch.is_empty() {
            break;
        }
        let single_file = batch.len() == 1;
        let chunk: Vec<Option<CheckedWalked>> = batch
            .into_par_iter()
            .map(|file| {
                check_one_walked_file::<F>(
                    file,
                    checks,
                    &kept,
                    key_map.as_deref(),
                    cache,
                    inputs,
                    single_file,
                )
            })
            .collect::<Result<_, EvalError>>()?;
        for item in chunk.into_iter().flatten() {
            match item.hit {
                FileHit::Stat => stats.by_stat += 1,
                FileHit::Content => stats.by_content += 1,
                FileHit::Computed => stats.computed += 1,
            }
            seen.push(item.name.clone());
            if let Some(entry) = item.newly_kept {
                dirty = true;
                updated.push((item.name, entry));
            }
            checked.add(checks, item.answers);
        }
    }
    if dirty || kept.files.len() != seen.len() {
        let mut next_files: FxHashMap<String, KeptFile> =
            FxHashMap::with_capacity_and_hasher(seen.len(), rustc_hash::FxBuildHasher);
        if let Some(map) = &key_map {
            let same_keys = kept.keys == checks.keys();
            for name in seen {
                let entry = if same_keys {
                    kept.files.get(&name).cloned()
                } else {
                    kept.remap_entry(&name, map)
                };
                if let Some(entry) = entry {
                    next_files.insert(name, entry);
                }
            }
        }
        for (name, entry) in updated {
            next_files.insert(name, entry);
        }
        cache.keep(
            kept_as,
            KeptCache {
                keys: checks.keys().to_vec(),
                files: next_files,
            },
        );
    }
    checked.took = checks.took();
    Ok((checked, stats))
}

#[derive(Clone, Copy)]
enum FileHit {
    Stat,
    Content,
    Computed,
}

struct CheckedWalked {
    name: String,
    hit: FileHit,
    answers: Vec<Vec<Answer>>,
    newly_kept: Option<KeptFile>,
}

fn check_one_walked_file<F: Frontend>(
    file: semguard_lang::layout::SourceFile,
    checks: &FileChecks<'_>,
    kept: &KeptCache,
    key_map: Option<&[u16]>,
    cache: &FileCache,
    inputs: &Inputs,
    single_file: bool,
) -> Result<Option<CheckedWalked>, EvalError> {
    let Ok(inspected) = cache.inspect(&file.name, &file.path, inputs) else {
        return Ok(None);
    };
    let (digest, bytes_opt, hit) = match inspected {
        Inspected::StatHit { digest } => (digest, None, FileHit::Stat),
        Inspected::Read { digest, bytes } => (digest, Some(bytes), FileHit::Content),
    };
    if let Some(answers) = key_map.and_then(|map| kept.answers(&file.name, digest, map)) {
        checks.report_file(&answers);
        return Ok(Some(CheckedWalked {
            name: file.name,
            hit,
            answers,
            newly_kept: None,
        }));
    }
    let bytes = match bytes_opt {
        Some(bytes) => bytes,
        None => match inputs.read(&file.path) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(None),
        },
    };
    let is_giant = bytes.len() >= GIANT_FILE_BYTES;
    let _giant = is_giant.then(|| {
        GIANT_FILE_GATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    });
    let parallel_rules = single_file || is_giant;
    let text = String::from_utf8_lossy(&bytes);
    let LangSummarized { summary, parsed } = F::summarize_with_parsed(&text);
    let answers = if F::USES_AST
        && let Some(parsed) = &parsed
        && let Some((numbered, definitions, hashes)) =
            F::numbered_facts_with_strings(&file.name, &summary, parsed)
    {
        checks.check_numbered_with_strings(
            numbered,
            &file.name,
            definitions,
            hashes.as_ref(),
            parallel_rules,
        )?
    } else {
        let facts = semguard_lang::facts::facts::<F>(&file.name, &summary);
        if parallel_rules {
            checks.check(&facts)?
        } else {
            checks.check_serial(&facts)?
        }
    };
    checks.report_file(&answers);
    let entry = encode_kept(digest, &answers);
    Ok(Some(CheckedWalked {
        name: file.name,
        hit: FileHit::Computed,
        answers,
        newly_kept: Some(entry),
    }))
}

fn encode_kept(digest: Digest, answers: &[Vec<Answer>]) -> KeptFile {
    let found = answers
        .iter()
        .enumerate()
        .filter(|(_, rows)| !rows.is_empty())
        .filter_map(|(idx, rows)| Some((u16::try_from(idx).ok()?, files::encode(rows))))
        .collect();
    KeptFile { digest, found }
}

/// What `checks` find in each of `sources`: kept in `cache` as `kept` if it was, else
/// found now and kept.
///
/// # Errors
/// If a rule can't be evaluated.
pub fn check<S: Summarized>(
    checks: &FileChecks<'_>,
    sources: &[S],
    root: &Path,
    inputs: &Inputs,
    cache: &FileCache,
    kept_as: &str,
) -> Result<Checked, EvalError> {
    let mut stream = StreamChecker::new(checks, root, inputs, cache, kept_as);
    stream.check_chunk(sources)?;
    Ok(stream.finish(cache, kept_as))
}
