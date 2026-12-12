//! semguard's Rust frontend: a Cargo workspace to a [`Graph`] and the `rust:*` facts
//! (RFD0001, "Extracting Rust").
//!
//! - [`workspace`]: the packages, their targets and dependencies, from the manifests.
//! - [`extract`]: one file to a [`summary::FileSummary`], with `syn`; cached by content.
//! - [`resolve`]: the summaries to a graph, resolving every path through the module system.
//!
//! Resolution is syntactic: method calls, macro expansions and `cfg` are approximated as the
//! RFD describes.

mod ast;
mod body;
pub mod comments;
pub mod extract;
pub mod file_facts;
mod raw_ast;
pub mod resolve;
pub use ast::FileSource;
pub use file_facts::FileContext;
pub use resolve::MethodCallSite;
pub mod summary;
mod syntax;
pub mod workspace;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use semguard_cache::Inputs;
use semguard_cache::{FileCache, Found};
use semguard_graph::{FactSet, FactValue, Graph, Relation};

use crate::resolve::{CrateSpec, Instance, LoadedFile, Tree};
use crate::summary::{FileSummary, ItemIx, ItemKind, Scope};
use crate::workspace::{TargetKind, Workspace, WorkspaceError};

/// The extractor's name and version, for [`semguard_cache::extractor_key`].
pub const EXTRACTOR: (&str, u32) = ("rust-syn", summary::VERSION);

/// A Rust file's syntax: its full `syn` AST, line tags, and comments (RFD0008, RFD0024).
/// Checked one file at a time, over that file's syntax and its resolved slice of symbols
/// and crates.
pub const SYNTAX: &[&str] = &[
    "rust:file",
    "rust:node",
    "rust:parent",
    "rust:text",
    "rust:decl_node",
    "rust:node_open_comment",
    "rust:line_tag",
    "rust:comment",
    "rust:comment_span",
    "rust:comment_fenced",
    "rust:comment_word",
    "rust:comment_code_word",
    "rust:comment_beside",
    "rust:comment_run",
];

/// The project relations a Rust file's per-file facts also carry, scoped to that file's
/// symbols and crates.
pub const OF_A_FILE: &[&str] = &[
    "symbol",
    "parent",
    "within",
    "defined_at",
    "rust:crate",
    "rust:test_only",
];

/// Whether `relation` is a file's syntax ([`SYNTAX`]).
#[must_use]
pub fn is_syntax(relation: &str) -> bool {
    SYNTAX.contains(&relation)
}

/// Whether a rule that reads Rust's syntax one file at a time may read `relation`.
#[must_use]
pub fn of_a_file(relation: &str) -> bool {
    is_syntax(relation) || OF_A_FILE.contains(&relation)
}

/// The full syntax facts of the Rust file at `path` (relative to the project root) from
/// its source `text`, without project resolution (for `semguard facts --file`).
#[must_use]
pub fn syntax_facts(path: &str, text: &str) -> FactSet {
    let (summary, raw_ast) = extract::summarize_with_ast(text.as_bytes());
    let graph = Graph::new();
    let context = FileContext {
        name: Arc::from(path),
        summary: Arc::new(summary),
        digest: semguard_cache::Digest::of_bytes(text.as_bytes()),
        instances: Vec::new(),
        raw_ast: raw_ast.map(Arc::new),
    };
    let (numbered, _) = ast::numbered(&context, &graph, text);
    ast::to_fact_set(numbered)
}

/// [`EXTRACTOR`] as [`semguard_cache::extractor_key`] has it: what's kept of a file's syntax
/// is kept under it.
#[must_use]
pub fn extractor_key() -> String {
    semguard_cache::extractor_key(EXTRACTOR.0, EXTRACTOR.1)
}

/// Which of [`RELATIONS`] an analysis writes as facts. The graph is the same whatever is
/// wanted, and so is every relation that is: one not wanted is only left out.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    /// `None` for every relation.
    only: Option<rustc_hash::FxHashSet<&'static str>>,
}

impl Wanted {
    /// Every relation.
    #[must_use]
    pub fn all() -> Self {
        Self { only: None }
    }

    /// No project-wide `rust:*` facts: only the graph and per-file contexts.
    #[must_use]
    pub fn none() -> Self {
        Self {
            only: Some(FxHashSet::default()),
        }
    }

    /// The relations `read`.
    #[must_use]
    pub fn only(read: impl Fn(&str) -> bool) -> Self {
        let only = RELATIONS
            .iter()
            .map(|relation| relation.name)
            .filter(|relation| read(relation))
            .collect();
        Self { only: Some(only) }
    }

    #[must_use]
    pub fn wants(&self, relation: &str) -> bool {
        self.only
            .as_ref()
            .is_none_or(|only| only.contains(relation))
    }

    /// Whether any of `relations` is wanted.
    #[must_use]
    pub fn any(&self, relations: &[&str]) -> bool {
        relations.iter().any(|relation| self.wants(relation))
    }
}

/// The relations only Rust has (RFD0001, "The Rust relations"; RFD0003; RFD0024).
pub const RELATIONS: &[Relation] = &[
    Relation::new(
        "rust:crate",
        &["C", "Package", "Target"],
        "Crate `C` is `Package`'s `lib`, `bin`, `test`, `example`, `bench` or `build` target.",
    ),
    Relation::new(
        "rust:visibility",
        &["S", "Vis"],
        "`S`'s visibility: `pub`, `pub(crate)`, `pub(super)`, `pub(in path)` or `private`.",
    ),
    Relation::new(
        "rust:reexport",
        &["Module", "Target", "Kind"],
        "`Module` re-exports `Target` via `pub use`: `Kind` is `named` or `glob`.",
    ),
    Relation::new(
        "rust:trait_impl",
        &["Impl", "Type", "Trait"],
        "`Impl` implements `Trait` for `Type`.",
    ),
    Relation::new(
        "rust:inherent_impl",
        &["Impl", "Type"],
        "`Impl` is an inherent impl of `Type`.",
    ),
    Relation::new(
        "rust:attribute",
        &["S", "Path"],
        "`S` has the attribute `#[Path...]`: `test`, `allow`, `cfg`, `tokio::main`.",
    ),
    Relation::new(
        "rust:derive",
        &["S", "Trait"],
        "`S` derives `Trait`, as written: `Debug`, `serde::Serialize`.",
    ),
    Relation::new(
        "rust:test_only",
        &["S"],
        "`S` is under `#[cfg(test)]` or is a `#[test]`.",
    ),
    Relation::new(
        "rust:unsafe",
        &["S"],
        "`S` is an `unsafe fn` or contains an `unsafe` block.",
    ),
    Relation::new(
        "rust:method_call",
        &["From", "Name", "File", "Line"],
        "`From` calls a method `.Name(...)`, whatever it's called on.",
    ),
    Relation::new(
        "rust:unresolved",
        &["From", "Path", "File", "Line"],
        "A path written in `From` that semguard couldn't resolve.",
    ),
    Relation::new(
        "rust:parse_error",
        &["File", "Message"],
        "`File` doesn't parse; its other facts are what could be read.",
    ),
    Relation::new(
        "rust:lines",
        &["F", "N"],
        "Function `F` spans `N` lines, from its signature to its closing brace.",
    ),
    Relation::new(
        "rust:code_lines",
        &["F", "N"],
        "Of those, the `N` lines that hold a token of its signature or body: none is blank or only a comment.",
    ),
    Relation::new(
        "rust:params",
        &["F", "N"],
        "Function `F` has `N` parameters, `self` included.",
    ),
    Relation::new(
        "rust:param",
        &["F", "I", "Name", "Type"],
        "`F`'s parameter `I` (0-based, `self` first): its pattern and type, as written, without spaces.",
    ),
    Relation::new(
        "rust:returns",
        &["F", "Type"],
        "`F`'s return type as written, without spaces; `()` when none.",
    ),
    Relation::new(
        "rust:body_hash",
        &["F", "H"],
        "The hash of `F`'s body's tokens: two functions with one hash have the same body.",
    ),
    Relation::new(
        "rust:body_shape",
        &["F", "H"],
        "The same, with every identifier and literal replaced by a placeholder: bodies of one shape.",
    ),
    Relation::new(
        "rust:forwards",
        &["F", "G"],
        "`F`'s body is one call of the path `G` (resolved), passing `F`'s parameters in order.",
    ),
    Relation::new(
        "rust:delegates",
        &["F", "M"],
        "`F`'s body is one method call `.M(...)` on `self` or a field of it, passing its parameters in order.",
    ),
    Relation::new(
        "rust:field",
        &["S", "I", "Name", "Type"],
        "Struct or variant `S`'s field `I`: its name (or `I`, for a tuple field) and its type as written.",
    ),
    Relation::new(
        "rust:field_attribute",
        &["S", "I", "Attr"],
        "Attribute path `Attr` on struct, union or variant `S`'s field `I` (as written: `serde`, `debug`, `cfg`).",
    ),
    Relation::new(
        "rust:field_visibility",
        &["S", "I", "Vis"],
        "Visibility of struct, union or variant `S`'s field `I`: `pub`, `pub(crate)`, `pub(super)`, `pub(in ...)` or `private`.",
    ),
    Relation::new(
        "rust:literal",
        &["S", "Kind", "Text", "File", "Line"],
        "A literal written in `S`, outside macro calls: `str` (its value, up to 100 characters), `int` or `float` (its digits).",
    ),
    Relation::new(
        "rust:file",
        &["File"],
        "The path of the Rust file currently being checked.",
    ),
    Relation::new(
        "rust:node",
        &["Id", "Kind", "Line", "EndLine", "Children"],
        "Each node in a Rust file's `syn` AST, numbered within the file, with its kind, start and end lines, and child count.",
    ),
    Relation::new(
        "rust:parent",
        &["Id", "Parent", "Field", "Index"],
        "A Rust AST node's parent, the field name in its parent, and its 0-based index.",
    ),
    Relation::new(
        "rust:text",
        &["Id", "Text"],
        "The single-line source text of an atomic Rust AST node (identifiers, paths, tokens), up to 200 bytes.",
    ),
    Relation::new(
        "rust:decl_node",
        &["S", "Id"],
        "Links a resolved Rust module or item symbol `S` to its AST node id `Id`.",
    ),
    Relation::new(
        "rust:node_open_comment",
        &["Id", "C"],
        "Comment `C` is the first token immediately after the opening `{` of braced node `Id`.",
    ),
    Relation::new(
        "rust:line_tag",
        &["Line", "Tag"],
        "Non-code metadata on 1-based `Line`: `blank` (whitespace-only) or `attr` (a single-line attribute).",
    ),
    Relation::new(
        "rust:comment",
        &["C", "Kind", "Text", "File", "Line"],
        "Each comment, by its kind: `line` (`//`), `block` (`/* */`) or `doc` (`///`, `//!`, `/** */`). Its text is without its delimiters, nor a block's leading `*`s, trimmed; `C` is the file and its place in it (`src/lib.rs~c3`).",
    ),
    Relation::new(
        "rust:comment_span",
        &["C", "StartLine", "StartCol", "EndLine", "Form"],
        "1-based start line, byte column, end line, and lexical form (`line` for `//`/`///`/`//!`, `block` for `/*`/`/**`/`/*!`) of comment `C`.",
    ),
    Relation::new(
        "rust:comment_fenced",
        &["C"],
        "Doc comment line `C` is inside a markdown fenced code block.",
    ),
    Relation::new(
        "rust:comment_word",
        &["C", "Word"],
        "The words of comment `C`'s text, lowercased, split where an identifier's case changes (`getUser` is `get` and `user`).",
    ),
    Relation::new(
        "rust:comment_code_word",
        &["C", "Word"],
        "The words of the first line of the code right after comment `C`, outside strings, if nothing but whitespace comes between and the code starts on a later line.",
    ),
    Relation::new(
        "rust:comment_beside",
        &["C", "Side"],
        "Something is written beside comment `C`: `before` it on its first line, or `after` it on its last. Code, or another comment.",
    ),
    Relation::new(
        "rust:comment_run",
        &["C", "Next"],
        "Comment `Next` follows comment `C` with nothing but whitespace between: a paragraph of `//` lines is a run of comments.",
    ),
    Relation::new(
        "cargo:package",
        &["P", "Dir"],
        "A workspace member, and its directory relative to the root (`.` for the root).",
    ),
    Relation::new(
        "cargo:dependency",
        &["P", "Name", "Kind", "Source"],
        "A dependency of package `P`, by the name code uses it by; `normal`, `dev` or `build`; from a `registry`, a `path` or `git`, after `workspace = true`.",
    ),
];

/// A project's graph and its Rust facts.
#[derive(Debug)]
pub struct Analysis {
    pub graph: Graph,
    pub facts: FactSet,
    /// Each `rust:method_call`, with its column.
    pub method_calls: Vec<MethodCallSite>,
    /// Every module file, with its resolved context: what its per-file syntax is made of.
    pub file_contexts: Vec<FileContext>,
    pub files: FileStats,
    /// How many module files' references were replayed from the last run, not resolved.
    pub replayed: usize,
    pub stages: Stages,
}

impl Analysis {
    /// Each loaded file ready for per-file rule evaluation.
    #[must_use]
    pub fn file_sources(&self) -> Vec<FileSource<'_>> {
        self.file_contexts
            .iter()
            .map(|ctx| FileSource::new(ctx, &self.graph))
            .collect()
    }
}

/// What the cache keeps of the last run's resolution, per worktree.
const RESOLUTIONS: &str = "resolutions";

/// How long each stage of [`analyze`] took.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stages {
    /// Reading the workspace's manifests.
    pub workspace: Duration,
    /// Finding every module's file and its summary, from the cache or by parsing it.
    pub load: Duration,
    /// Resolving names into a graph and the `rust:*` facts.
    pub resolve: Duration,
    /// The phases of `resolve`.
    pub resolving: resolve::ResolveStages,
}

/// How each file's summary was found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileStats {
    pub by_stat: usize,
    pub by_content: usize,
    pub computed: usize,
}

impl FileStats {
    #[must_use]
    pub const fn total(&self) -> usize {
        self.by_stat + self.by_content + self.computed
    }
}

/// The workspace's packages, where they are, and what they depend on.
fn cargo_facts(root: &Path, workspace: &Workspace, facts: &mut FactSet) {
    for package in &workspace.packages {
        let name: FactValue = package.name.as_str().into();
        let dir = package.dir.strip_prefix(root).unwrap_or(&package.dir);
        let dir = if dir.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            dir.to_string_lossy().into_owned()
        };
        facts.insert("cargo:package", vec![name.clone(), dir.as_str().into()]);
        for dependency in &package.dependencies {
            facts.insert(
                "cargo:dependency",
                vec![
                    name.clone(),
                    dependency.name.as_str().into(),
                    dependency.kind.as_str().into(),
                    dependency.source.as_str().into(),
                ],
            );
        }
    }
}

/// Every module file of the Cargo workspace at `root`, with its summary, from `cache` or
/// by parsing it: what its syntax is made of, without resolving anything.
///
/// # Errors
/// If a manifest can't be read or parsed.
pub fn sources(
    root: &Path,
    cache: &FileCache,
    excluded: &(dyn Fn(&str) -> bool + Sync),
    inputs: &Inputs,
) -> Result<Vec<LoadedFile>, WorkspaceError> {
    let workspace = Workspace::discover(root, excluded, inputs)?;
    let mut loader = Loader::new(root, cache, excluded, inputs);
    Ok(loader.tree(&workspace).files)
}

/// Analyzes the Cargo workspace at `root`. Paths `excluded` (relative to `root`) are left
/// out: a member package, or a module's file.
///
/// # Errors
/// If a manifest can't be read or parsed.
pub fn analyze(
    root: &Path,
    cache: &FileCache,
    excluded: &(dyn Fn(&str) -> bool + Sync),
    inputs: &Inputs,
    wanted: &Wanted,
) -> Result<Analysis, WorkspaceError> {
    let started = Instant::now();
    let workspace = Workspace::discover(root, excluded, inputs)?;
    let workspace_took = started.elapsed();
    let started = Instant::now();
    let mut loader = Loader::new(root, cache, excluded, inputs);
    let tree = loader.tree(&workspace);
    let load = started.elapsed();
    let started = Instant::now();
    let previous: Arc<resolve::Resolutions> = cache.kept(RESOLUTIONS).unwrap_or_default();
    let mut resolved = resolve::resolve(&tree, &previous, wanted);
    let unchanged = resolved.resolutions.len() == previous.len()
        && resolved
            .resolutions
            .keys()
            .all(|key| previous.contains_key(key));
    if !unchanged {
        cache.keep(RESOLUTIONS, resolved.resolutions);
    }
    cargo_facts(root, &workspace, &mut resolved.facts);
    // Freeing every file's summary, one allocation at a time, was 4% of a cached check;
    // nothing waits for it.
    #[cfg(not(target_family = "wasm"))]
    std::thread::spawn(move || drop(tree));
    #[cfg(target_family = "wasm")]
    drop(tree);
    Ok(Analysis {
        graph: resolved.graph,
        facts: resolved.facts,
        method_calls: resolved.method_calls,
        file_contexts: resolved.file_contexts,
        files: loader.stats,
        replayed: resolved.replayed,
        stages: Stages {
            workspace: workspace_took,
            load,
            resolve: started.elapsed(),
            resolving: resolved.stages,
        },
    })
}

struct Loader<'a> {
    root: &'a Path,
    cache: &'a FileCache,
    excluded: &'a (dyn Fn(&str) -> bool + Sync),
    ignores: semguard_cache::walk::IgnoreFiles<'a>,
    inputs: &'a Inputs,
    files: Vec<LoadedFile>,
    by_path: FxHashMap<PathBuf, Option<usize>>,
    stats: FileStats,
}

/// A file's summary, and whether the cache had it.
struct Summarized {
    /// The file's path relative to the project root.
    rel: String,
    summary: Arc<FileSummary>,
    how: Found,
    digest: semguard_cache::Digest,
    raw_ast: Option<Arc<raw_ast::RawAst>>,
}

/// A module file to instantiate: who declares it, in which crate, and where it is.
struct Pending {
    declared_by: Option<(usize, ItemIx)>,
    krate: usize,
    path: PathBuf,
    /// Whether its own `mod` declarations are relative to its directory (a crate root,
    /// a `mod.rs`, or a file loaded by `#[path]`), not to a directory named after it.
    is_mod_rs: bool,
}

impl<'a> Loader<'a> {
    fn new(
        root: &'a Path,
        cache: &'a FileCache,
        excluded: &'a (dyn Fn(&str) -> bool + Sync),
        inputs: &'a Inputs,
    ) -> Self {
        Self {
            root,
            cache,
            excluded,
            ignores: semguard_cache::walk::IgnoreFiles::new(root, inputs),
            inputs,
            files: Vec::new(),
            by_path: FxHashMap::default(),
            stats: FileStats::default(),
        }
    }

    fn tree(&mut self, workspace: &Workspace) -> Tree {
        let crates = crate_specs(workspace);
        let mut tree = Tree::default();
        let mut pending: Vec<Pending> = Vec::new();
        for (krate, (_, root)) in crates.iter().enumerate() {
            pending.push(Pending {
                declared_by: None,
                krate,
                path: root.clone(),
                is_mod_rs: true,
            });
        }
        tree.crates = crates.into_iter().map(|(spec, _)| spec).collect();

        let mut instantiated: FxHashSet<(usize, PathBuf)> = FxHashSet::default();
        while !pending.is_empty() {
            self.load(pending.iter().map(|p| &p.path));
            let mut next = Vec::new();
            for p in pending {
                let file = self.by_path.get(&p.path).copied().flatten();
                let Some(file) = file.filter(|_| instantiated.insert((p.krate, p.path.clone())))
                else {
                    if let Some(declared_by) = p.declared_by {
                        tree.missing.push(declared_by);
                    }
                    continue;
                };
                let instance = tree.instances.len();
                tree.instances.push(Instance {
                    file,
                    krate: p.krate,
                    declared_by: p.declared_by,
                });
                if let Some(declared_by) = p.declared_by {
                    tree.children.insert(declared_by, instance);
                }
                self.declared_modules(&p, file, instance, &mut tree, &mut next);
            }
            pending = next;
        }
        tree.files = std::mem::take(&mut self.files);
        tree
    }

    /// Queues the files that the `mod a;` items of `file`, loaded as `instance` from
    /// `p`, declare, or notes that they're missing.
    fn declared_modules(
        &self,
        p: &Pending,
        file: usize,
        instance: usize,
        tree: &mut Tree,
        next: &mut Vec<Pending>,
    ) {
        let summary = Arc::clone(&self.files[file].summary);
        for (ix, item) in summary.items.iter().enumerate() {
            let ItemKind::FileModule { path: attr } = &item.kind else {
                continue;
            };
            let ix = ItemIx::try_from(ix).expect("fewer than 2^32 items");
            let candidates = module_candidates(&p.path, p.is_mod_rs, &summary, ix);
            let Some(path) = candidates
                .into_iter()
                .find(|candidate| self.includes(candidate))
            else {
                tree.missing.push((instance, ix));
                continue;
            };
            let is_mod_rs = attr.is_some() || path.file_name().is_some_and(|name| name == "mod.rs");
            next.push(Pending {
                declared_by: Some((instance, ix)),
                krate: p.krate,
                path,
                is_mod_rs,
            });
        }
    }

    fn relative(&self, path: &Path) -> Option<String> {
        path.strip_prefix(self.root)
            .ok()
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
    }

    /// Whether `path` is a file of the project that isn't excluded.
    fn includes(&self, path: &Path) -> bool {
        self.relative(path).is_some_and(|rel| {
            !(self.excluded)(&rel) && !self.ignores.excludes(&rel, semguard_cache::Kind::File)
        }) && self.inputs.is_file(path)
    }

    /// Loads the files not loaded yet, in parallel.
    fn load<'p>(&mut self, paths: impl Iterator<Item = &'p PathBuf>) {
        let mut new: Vec<PathBuf> = paths
            .filter(|path| !self.by_path.contains_key(*path))
            .cloned()
            .collect();
        new.sort();
        new.dedup();
        let loaded: Vec<(PathBuf, Option<Summarized>)> = new
            .into_par_iter()
            .map(|path| {
                let found = self.relative(&path).and_then(|rel| {
                    let mut raw_ast: Option<Arc<raw_ast::RawAst>> = None;
                    let loaded = self
                        .cache
                        .load(&rel, &path, self.inputs, |bytes| {
                            let (summary, ast) = extract::summarize_with_ast(bytes);
                            raw_ast = ast.map(Arc::new);
                            summary
                        })
                        .ok()?;
                    Some(Summarized {
                        rel,
                        summary: loaded.value,
                        how: loaded.found,
                        digest: loaded.digest,
                        raw_ast,
                    })
                });
                (path, found)
            })
            .collect();
        for (path, found) in loaded {
            let Some(Summarized {
                rel,
                summary,
                how,
                digest,
                raw_ast,
            }) = found
            else {
                self.by_path.insert(path, None);
                continue;
            };
            match how {
                Found::ByStat => self.stats.by_stat += 1,
                Found::ByContent => self.stats.by_content += 1,
                Found::Computed => self.stats.computed += 1,
            }
            self.by_path.insert(path, Some(self.files.len()));
            self.files.push(LoadedFile {
                name: rel.into(),
                summary,
                digest,
                raw_ast,
            });
        }
    }
}

/// Where the file of `mod name;` (item `ix` of the file at `file`) may be, in order.
fn module_candidates(
    file: &Path,
    is_mod_rs: bool,
    summary: &FileSummary,
    ix: ItemIx,
) -> Vec<PathBuf> {
    let item = &summary.items[ix as usize];
    let file_dir = file.parent().unwrap_or(Path::new(""));
    let mut dir = if is_mod_rs {
        file_dir.to_path_buf()
    } else {
        file_dir.join(file.file_stem().unwrap_or_default())
    };
    let mut inline = Vec::new();
    let mut scope = item.scope;
    while let Scope::Item(parent) = scope {
        let parent = &summary.items[parent as usize];
        if parent.kind == ItemKind::InlineModule {
            inline.push(parent.name.as_str());
        }
        scope = parent.scope;
    }
    for name in inline.iter().rev() {
        dir.push(name);
    }
    match &item.kind {
        ItemKind::FileModule { path: Some(path) } if inline.is_empty() => vec![file_dir.join(path)],
        ItemKind::FileModule { path: Some(path) } => vec![dir.join(path)],
        _ => vec![
            dir.join(format!("{}.rs", item.name)),
            dir.join(&item.name).join("mod.rs"),
        ],
    }
}

/// Every target of every package as a crate, with the extern crates its code can name.
fn crate_specs(workspace: &Workspace) -> Vec<(CrateSpec, PathBuf)> {
    let mut lib_of: FxHashMap<&str, usize> = FxHashMap::default();
    let mut index = 0;
    for package in &workspace.packages {
        for target in &package.targets {
            if target.kind == TargetKind::Lib {
                lib_of.insert(package.name.as_str(), index);
            }
            index += 1;
        }
    }
    let mut specs = Vec::new();
    for package in &workspace.packages {
        for target in &package.targets {
            let mut externs: FxHashMap<String, Option<usize>> = package
                .dependencies
                .iter()
                .filter(|dep| {
                    target.kind != TargetKind::Build
                        || dep.kind == crate::workspace::DependencyKind::Build
                })
                .map(|dep| (dep.name.clone(), lib_of.get(dep.package.as_str()).copied()))
                .collect();
            if !matches!(target.kind, TargetKind::Lib | TargetKind::Build)
                && let Some(&lib) = lib_of.get(package.name.as_str())
            {
                let lib_name = package
                    .targets
                    .iter()
                    .find(|t| t.kind == TargetKind::Lib)
                    .map(|t| t.name.clone());
                externs.insert(
                    lib_name.unwrap_or_else(|| package.name.replace('-', "_")),
                    Some(lib),
                );
            }
            let id = match target.kind {
                TargetKind::Lib => target.name.clone(),
                kind => format!("{}:{}", kind.as_str(), target.name),
            };
            specs.push((
                CrateSpec {
                    id,
                    name: target.name.clone(),
                    package: package.name.clone(),
                    target: target.kind.as_str(),
                    externs,
                },
                target.root.clone(),
            ));
        }
    }
    specs
}
