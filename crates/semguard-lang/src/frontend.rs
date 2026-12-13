//! A language semguard reads by summarizing each file.

use std::path::Path;
use std::sync::Arc;

use datafox::NumberedFacts;
use semguard_graph::Relation;

use crate::resolve::Scopes;
use crate::summary::FileSummary;
use crate::unit::Place;

/// Numbered per-file facts plus `(symbol_id, line)` definitions for site lookup.
pub type NumberedFile = (NumberedFacts, Vec<(Arc<str>, u32)>);

/// Full-AST numbered facts paired with `(symbol_id, line)` definitions and optional
/// 64-bit hashes of every emitted string (for sound rule pre-filtering).
pub type NumberedFileWithStrings = (
    NumberedFacts,
    Vec<(Arc<str>, u32)>,
    Option<rustc_hash::FxHashSet<u64>>,
);

/// A file's summary, and what its frontend keeps of the file to summarize it again.
#[derive(Debug)]
pub struct Summarized<P> {
    pub summary: FileSummary,
    pub parsed: Option<P>,
}

/// A language semguard reads by summarizing each file.
pub trait Frontend: Send + Sync + 'static {
    /// Its name, as a program says it, and the key of its summaries' cache: `swift`.
    const NAME: &'static str;
    /// The prefix of its relations and of its units' ids: `swift`, `cs`, `py`.
    const PREFIX: &'static str;
    /// The extensions of its files.
    const EXTENSIONS: &'static [&'static str];
    /// Interpreter basenames matched in `#!` shebang lines on extensionless files.
    const SHEBANGS: &'static [&'static str] = &[];
    /// Directories that hold what's built or fetched, never a project's own code.
    const SKIPPED: &'static [&'static str];
    /// Its syntax relations, made with [`ast_relations!`].
    const SYNTAX: &'static [Relation];
    /// Its summary format's version: summaries of another are extracted again. Bump it
    /// whenever what's extracted changes.
    const VERSION: u32;
    /// Whether this frontend evaluates per-file rules directly over ephemeral full-AST
    /// [`NumberedFacts`].
    const USES_AST: bool = false;

    /// How its names are looked up.
    type Scopes: Scopes;

    /// What it keeps of a file it summarized, to summarize the file again sooner after an
    /// edit or emit ephemeral full-AST facts without reparsing.
    type Parsed: std::fmt::Debug + Send + Sync + 'static;

    /// The summary of a file with `text`.
    fn summarize(text: &str) -> FileSummary;

    /// Summarizes `text` and returns its parsed representation when this frontend keeps
    /// one for Step 3 (avoiding a second parse on cold checks).
    fn summarize_with_parsed(text: &str) -> Summarized<Self::Parsed> {
        Summarized {
            summary: Self::summarize(text),
            parsed: None,
        }
    }

    /// The summary of a file with `text`, as [`Frontend::summarize`] makes it, made from
    /// what was kept of the file when it was last summarized (`before`); and what to keep
    /// of it now. By default, nothing is kept.
    fn summarize_again(text: &str, before: Option<Self::Parsed>) -> Summarized<Self::Parsed> {
        let _ = before;
        Self::summarize_with_parsed(text)
    }

    /// Whether `parsed` may be kept in the incremental-reparse cache across edits (false
    /// for trees with parse errors).
    fn is_reusable(_parsed: &Self::Parsed) -> bool {
        true
    }

    /// Parses `text` on demand when a cached file needs full-AST per-file evaluation.
    fn parse_file(_text: &str) -> Option<Self::Parsed> {
        None
    }

    /// Emits ephemeral full-AST [`NumberedFacts`] for `path` from its summary and parsed
    /// tree. `None` when [`Self::USES_AST`] is false.
    fn numbered_facts(
        path: &str,
        summary: &FileSummary,
        parsed: &Self::Parsed,
    ) -> Option<NumberedFile> {
        let _ = (path, summary, parsed);
        None
    }

    /// Like [`Self::numbered_facts`], also returning the 64-bit hashes of every emitted
    /// string when available so per-file rules whose required constants are absent can be
    /// skipped before invoking Datalog.
    fn numbered_facts_with_strings(
        path: &str,
        summary: &FileSummary,
        parsed: &Self::Parsed,
    ) -> Option<NumberedFileWithStrings> {
        Self::numbered_facts(path, summary, parsed).map(|(facts, defs)| (facts, defs, None))
    }

    /// Whether the file named `name` says where a unit is (a `.csproj`, an
    /// `__init__.py`): [`Frontend::unit`] is given every such file's path.
    fn is_marker(name: &str) -> bool {
        let _ = name;
        false
    }

    /// The unit of the file at `path`, given the paths of the project's markers
    /// (sorted) and the root's name.
    fn unit(path: &str, markers: &[String], root_name: &str) -> Place;

    /// Whether `path` is one of its files.
    fn reads(path: &str) -> bool {
        Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| Self::EXTENSIONS.contains(&e))
    }
}
