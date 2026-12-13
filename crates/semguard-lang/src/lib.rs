//! What semguard's frontends of summarized languages share (RFD0009, RFD0014): Swift's
//! (`semguard-lang-swift`), C#'s (`semguard-lang-csharp`) and Python's (`semguard-lang-python`).
//!
//! Each file is summarized from its text alone ([`summary::FileSummary`]: what it
//! declares, the names it writes, its imports, comments and the patterns rules name),
//! and the summary is kept by its content. Resolving every file's names against the
//! others' declarations makes the project's graph ([`resolve`]), whose core relations
//! are Rust's and TypeScript's; a file's syntax (`swift:*`, `cs:*`, `py:*`) is its own,
//! read one file at a time ([`facts`]).
//!
//! A language is a [`Frontend`]: how its files are found and grouped into units, how
//! one is summarized, and how its names are looked up ([`resolve::Scopes`]).

use std::marker::PhantomData;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// Files at or above this byte size serialize their AST parsing/summarization so parallel
/// workers never hold multiple multi-megabyte parse trees in memory simultaneously.
const GIANT_FILE_BYTES: usize = 4 * 1024 * 1024;
static GIANT_PARSE_GATE: Mutex<()> = Mutex::new(());

use rayon::prelude::*;
use semguard_cache::{Digest, FileCache, Found, Inputs};
use semguard_graph::{FactSet, Graph};

pub mod ast;
pub mod extract;
pub mod facts;
mod frontend;
#[cfg(feature = "tree-sitter")]
pub mod grammar;
pub mod ids;
pub mod layout;
pub mod native;
#[cfg(feature = "tree-sitter")]
pub mod oracle;
mod parses;
pub mod resolve;
#[cfg(feature = "tree-sitter")]
pub mod sitter;
pub mod summary;
mod unit;
pub mod units;

pub use frontend::{Frontend, NumberedFile, NumberedFileWithStrings, Summarized};
pub use summary::FileSummary;
pub use unit::{Place, Unit};

/// The key of the cache of `F`'s summaries, and of what its files' checks found: with the
/// version of the syntax facts too, if its files are read into them.
#[must_use]
pub fn extractor_key<F: Frontend>() -> String {
    if F::USES_AST {
        semguard_cache::extractor_key(&format!("{}-ast{}", F::NAME, ast::VERSION), F::VERSION)
    } else {
        semguard_cache::extractor_key(F::NAME, F::VERSION)
    }
}

/// Whether `relation` is `F`'s syntax.
#[must_use]
pub fn is_syntax<F: Frontend>(relation: &str) -> bool {
    F::SYNTAX.iter().any(|r| r.name == relation)
}

/// Whether a rule that reads `F`'s syntax one file at a time may read `relation`: its
/// syntax, or a core relation a file's facts have of it.
#[must_use]
pub fn of_a_file<F: Frontend>(relation: &str) -> bool {
    is_syntax::<F>(relation) || facts::OF_A_FILE.contains(&relation)
}

/// A file, summarized.
#[derive(Debug)]
pub struct Source<F: Frontend> {
    /// Its path from the root, with `/`.
    pub name: Arc<str>,
    pub digest: Digest,
    /// Shared with the cache's memory, where a server keeps it between checks.
    pub summary: Arc<FileSummary>,
    /// Parsed tree from this check (when the file was parsed now), avoiding a second parse
    /// during Step 3 full-AST evaluation.
    pub parsed: Option<Arc<F::Parsed>>,
    /// Its unit's index in [`Project::units`].
    pub unit: usize,
    frontend: PhantomData<fn() -> F>,
}

impl<F: Frontend> Source<F> {
    /// Its facts, as [`facts::facts`] has them.
    #[must_use]
    pub fn facts(&self) -> FactSet {
        facts::facts::<F>(&self.name, &self.summary)
    }

    /// Ephemeral full-AST [`datafox::NumberedFacts`] for this file, reusing `self.parsed`
    /// when available or reading and parsing from `root` on demand.
    #[must_use]
    pub fn numbered_facts(&self, root: &Path, inputs: &Inputs) -> Option<NumberedFile> {
        if !F::USES_AST {
            return None;
        }
        if let Some(parsed) = &self.parsed {
            return F::numbered_facts(&self.name, &self.summary, parsed);
        }
        let text = inputs.read_to_string(&root.join(&*self.name)).ok()?;
        let parsed = F::parse_file(&text)?;
        F::numbered_facts(&self.name, &self.summary, &parsed)
    }

    /// Like [`Self::numbered_facts`], also returning emitted string hashes when available.
    #[must_use]
    pub fn numbered_facts_with_strings(
        &self,
        root: &Path,
        inputs: &Inputs,
    ) -> Option<frontend::NumberedFileWithStrings> {
        if !F::USES_AST {
            return None;
        }
        if let Some(parsed) = &self.parsed {
            return F::numbered_facts_with_strings(&self.name, &self.summary, parsed);
        }
        let text = inputs.read_to_string(&root.join(&*self.name)).ok()?;
        let parsed = F::parse_file(&text)?;
        F::numbered_facts_with_strings(&self.name, &self.summary, &parsed)
    }
}

/// How each file's summary was found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileStats {
    pub by_stat: usize,
    pub by_content: usize,
    pub computed: usize,
}

/// A project's files of one language: what compiles each, and each one's summary.
#[derive(Debug)]
pub struct Project<F: Frontend> {
    pub units: Vec<Unit>,
    /// Sorted by name.
    pub sources: Vec<Source<F>>,
    pub files: FileStats,
}

impl<F: Frontend> Project<F> {
    /// Adds the project's units, files and declarations to `graph`, with what each name
    /// written resolves to: what it found, if `replay` keeps it.
    pub fn resolve_into(
        &self,
        graph: &mut Graph,
        replay: resolve::Replay<'_>,
    ) -> Option<resolve::Resolutions> {
        let files: Vec<resolve::File<'_>> = self
            .sources
            .iter()
            .map(|source| resolve::File {
                name: &source.name,
                digest: source.digest,
                unit: source.unit,
                summary: &source.summary,
            })
            .collect();
        resolve::resolve::<F::Scopes>(graph, &self.units, &files, replay)
    }
}

/// `F`'s files under `root` that a `.gitignore` doesn't ignore, nor `excluded`, each
/// summarized: kept in `cache` if it was, else now. A file that can't be read is left
/// out, as one that was removed would be.
pub fn load<F: Frontend>(
    root: &Path,
    cache: &FileCache,
    excluded: &(dyn Fn(&str) -> bool + Sync),
    inputs: &Inputs,
) -> Project<F> {
    let layout = layout::layout::<F>(root, excluded, inputs);
    load_layout::<F>(layout, cache, inputs)
}

/// Like [`load`], but reuses a shared repository walk (`Step 0`, RFD0024) instead of
/// walking the filesystem again per language.
pub fn load_walked<F: Frontend>(
    root: &Path,
    walked: &[semguard_cache::walk::Walked],
    cache: &FileCache,
    inputs: &Inputs,
) -> Project<F> {
    let layout = layout::from_walked::<F>(root, walked, inputs);
    load_layout::<F>(layout, cache, inputs)
}

/// Maximum files whose parsed AST trees are held in memory at once during streaming load.
const CHUNK_SIZE: usize = 256;

/// Like [`load_walked`], but streams files in bounded chunks, invoking `on_chunk` while each
/// chunk's parsed ASTs are still hot in memory and dropping all parsed trees before the next
/// chunk starts. Keeps peak memory bounded even on 60k+ file codebases like the Linux kernel.
///
/// # Errors
/// Returns any error returned by `on_chunk`.
pub fn load_walked_streaming<F: Frontend, E>(
    root: &Path,
    walked: &[semguard_cache::walk::Walked],
    cache: &FileCache,
    inputs: &Inputs,
    mut on_chunk: impl FnMut(&[Source<F>]) -> Result<(), E>,
) -> Result<Project<F>, E> {
    let layout = layout::from_walked::<F>(root, walked, inputs);
    let parses = cache.shared::<parses::Parses<F::Parsed>>(&format!("{}.parses", F::NAME));
    let mut files = FileStats::default();
    let mut sources = Vec::with_capacity(layout.files.len());
    let mut iter = layout.files.into_iter();
    loop {
        let batch: Vec<layout::SourceFile> = iter.by_ref().take(CHUNK_SIZE).collect();
        if batch.is_empty() {
            break;
        }
        let loaded: Vec<(Source<F>, Found)> = batch
            .into_par_iter()
            .filter_map(|file| load_one::<F>(file, cache, inputs, parses.as_deref()))
            .collect();
        let mut chunk = Vec::with_capacity(loaded.len());
        for (source, found) in loaded {
            match found {
                Found::ByStat => files.by_stat += 1,
                Found::ByContent => files.by_content += 1,
                Found::Computed => files.computed += 1,
            }
            chunk.push(source);
        }
        on_chunk(&chunk)?;
        for mut source in chunk {
            // Drop ephemeral parsed trees before loading the next chunk.
            source.parsed = None;
            sources.push(source);
        }
    }
    Ok(Project {
        units: layout.units,
        sources,
        files,
    })
}

/// Lists `F`'s files from a shared repository walk without loading summaries or parsing.
#[must_use]
pub fn walked_files<F: Frontend>(
    root: &Path,
    walked: &[semguard_cache::walk::Walked],
    inputs: &Inputs,
) -> Vec<layout::SourceFile> {
    layout::from_walked::<F>(root, walked, inputs).files
}

fn load_one<F: Frontend>(
    file: layout::SourceFile,
    cache: &FileCache,
    inputs: &Inputs,
    parses: Option<&parses::Parses<F::Parsed>>,
) -> Option<(Source<F>, Found)> {
    let name: Arc<str> = file.name.into();
    let mut tree: Option<Arc<F::Parsed>> = None;
    let loaded = cache
        .load(&name, &file.path, inputs, |bytes| {
            let _giant = (bytes.len() >= GIANT_FILE_BYTES).then(|| {
                GIANT_PARSE_GATE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
            });
            let text = String::from_utf8_lossy(bytes);
            match parses {
                Some(parses) if cache.last_saw(&name) => {
                    let (summary, p) = parses.summarize::<F>(&name, &text);
                    tree = p;
                    summary
                }
                _ => {
                    let Summarized { summary, parsed: p } = F::summarize_with_parsed(&text);
                    tree = p.map(Arc::new);
                    summary
                }
            }
        })
        .ok()?;
    let source = Source {
        name,
        digest: loaded.digest,
        summary: loaded.value,
        parsed: tree,
        unit: file.unit,
        frontend: PhantomData,
    };
    Some((source, loaded.found))
}

fn load_layout<F: Frontend>(
    layout: layout::Layout,
    cache: &FileCache,
    inputs: &Inputs,
) -> Project<F> {
    let parses = cache.shared::<parses::Parses<F::Parsed>>(&format!("{}.parses", F::NAME));
    let loaded: Vec<(Source<F>, Found)> = layout
        .files
        .into_par_iter()
        .filter_map(|file| load_one::<F>(file, cache, inputs, parses.as_deref()))
        .collect();
    let mut files = FileStats::default();
    let sources = loaded
        .into_iter()
        .map(|(source, found)| {
            match found {
                Found::ByStat => files.by_stat += 1,
                Found::ByContent => files.by_content += 1,
                Found::Computed => files.computed += 1,
            }
            source
        })
        .collect();
    Project {
        units: layout.units,
        sources,
        files,
    }
}

/// The facts of `F`'s file at `path` (from the root) with `text`.
#[must_use]
pub fn file_facts<F: Frontend>(path: &str, text: &str) -> FactSet {
    if F::USES_AST {
        let Summarized { summary, parsed } = F::summarize_with_parsed(text);
        if let Some(parsed) = parsed
            && let Some((numbered, _)) = F::numbered_facts(path, &summary, &parsed)
        {
            return ast::to_fact_set_for::<F>(numbered);
        }
    }
    facts::facts::<F>(path, &F::summarize(text))
}
