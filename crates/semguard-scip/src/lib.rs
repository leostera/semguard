//! SCIP indexes as semguard facts: what each method call calls, for Rust (`rust-analyzer
//! scip`) and TypeScript (`scip-typescript index`).
//!
//! semguard resolves paths itself, but a method call's callee depends on its receiver's type,
//! which only a type checker knows. Each method call semguard found is matched to the
//! occurrence of its name where the call has it: its file, line and column. A callee in the
//! project is named as semguard names it, by where it's defined; one outside it, by its
//! language's path (`core::result::Result::unwrap`, `Body#text`, `hono/Context#json`).

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use protobuf::Message;
use scip::types::{Index, SymbolRole};
use semguard_graph::Relation;

#[derive(Debug, thiserror::Error)]
pub enum ScipError {
    #[error(
        "no rust-analyzer: install it (`rustup component add rust-analyzer`) or set SEMGUARD_RUST_ANALYZER"
    )]
    Missing,
    #[error(
        "no scip-typescript: set SEMGUARD_SCIP_TYPESCRIPT, install `scip-typescript` on PATH, or add `node_modules/.bin/scip-typescript`"
    )]
    MissingTs,
    #[error("running {program}: {source}")]
    Run { program: PathBuf, source: io::Error },
    #[error("{tool} failed: {stderr}")]
    Failed { tool: &'static str, stderr: String },
    #[error("reading SCIP index: {0}")]
    Read(String),
}

/// The rust-analyzer to run: `configured` (`SEMGUARD_RUST_ANALYZER`, or one on `PATH`), else
/// the one rustup chooses for the project at `root`, if it installed one.
///
/// # Errors
/// If there is none.
pub fn rust_analyzer(configured: Option<PathBuf>, root: &Path) -> Result<PathBuf, ScipError> {
    if let Some(path) = configured {
        return Ok(path);
    }
    // In the project's root, so its `rust-toolchain` chooses, as it would for cargo. Not
    // installing what it chooses: rustup installs a toolchain a `rust-toolchain.toml` names
    // and it lacks (1.1 GB, half a minute) unless told not to.
    let output = Command::new("rustup")
        .args(["which", "rust-analyzer"])
        .env("RUSTUP_AUTO_INSTALL", "0")
        .current_dir(root)
        .output()
        .map_err(|_| ScipError::Missing)?;
    if !output.status.success() {
        return Err(ScipError::Missing);
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if path.is_empty() {
        return Err(ScipError::Missing);
    }
    Ok(PathBuf::from(path))
}

/// The `scip-typescript` binary to run: `configured` (`SEMGUARD_SCIP_TYPESCRIPT`, or one
/// on `PATH`), else `node_modules/.bin/scip-typescript` inside `root`.
///
/// # Errors
/// If none of the three locations has one.
pub fn scip_typescript(configured: Option<PathBuf>, root: &Path) -> Result<PathBuf, ScipError> {
    if let Some(path) = configured {
        return Ok(path);
    }
    let candidates: &[&str] = if cfg!(windows) {
        &[
            "node_modules/.bin/scip-typescript.cmd",
            "node_modules/.bin/scip-typescript.exe",
        ]
    } else {
        &["node_modules/.bin/scip-typescript"]
    };
    candidates
        .iter()
        .map(|rel| root.join(rel))
        .find(|path| path.is_file())
        .ok_or(ScipError::MissingTs)
}

/// The relations this crate's facts are: `rust:method_target` and `ts:method_target`.
pub const RELATIONS: &[Relation] = &[
    Relation::new(
        "rust:method_target",
        &["From", "Target", "File", "Line"],
        "The method `From` calls at `File:Line` is `Target` (`sqlx::query::Query::execute`), by rust-analyzer's types. Computed once per change when rust-analyzer is installed.",
    ),
    Relation::new(
        "ts:method_target",
        &["From", "Target", "File", "Line"],
        "The method `From` calls at `File:Line` is `Target` (`Body#text`, `Headers#get`, `hono/Context#json`, or a project symbol id), by TypeScript's checker via `scip-typescript`. Computed once per change when `scip-typescript` is installed.",
    ),
];

/// What identifies an indexer binary: its path, size and modification time. Facts it
/// produced are kept under this, so another build computes them again.
#[must_use]
pub fn tool_key(program: &Path) -> String {
    let meta = std::fs::metadata(program).ok();
    let size = meta.as_ref().map_or(0, std::fs::Metadata::len);
    let modified = meta
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    format!("{}:{size}:{modified}", program.display())
}

/// A project indexed into SCIP.
pub struct Scip(Index);

impl Scip {
    /// Runs `rust-analyzer scip` on the project at `root`. rust-analyzer runs the project's
    /// build scripts and proc macros, as `cargo check` does, where cargo would.
    ///
    /// # Errors
    /// If rust-analyzer can't run or fails, or its index can't be read.
    pub fn index(rust_analyzer: &Path, root: &Path) -> Result<Self, ScipError> {
        let dir = tempfile::tempdir().map_err(|err| ScipError::Read(err.to_string()))?;
        let output_path = dir.path().join("index.scip");
        let mut command = Command::new(rust_analyzer);
        command
            .arg("scip")
            .arg(root)
            .arg("--output")
            .arg(&output_path);
        run_and_read(command, rust_analyzer, "rust-analyzer scip", &output_path)
    }

    /// Runs `scip-typescript index` on the TypeScript project at `root`.
    ///
    /// # Errors
    /// If `scip-typescript` can't run or fails, or its index can't be read.
    pub fn index_typescript(scip_typescript: &Path, root: &Path) -> Result<Self, ScipError> {
        let dir = tempfile::tempdir().map_err(|err| ScipError::Read(err.to_string()))?;
        let output_path = dir.path().join("index.scip");
        let mut command = Command::new(scip_typescript);
        command
            .arg("index")
            .arg("--cwd")
            .arg(root)
            .arg("--output")
            .arg(&output_path);
        if root.join("pnpm-workspace.yaml").is_file() {
            command.arg("--pnpm-workspaces");
        } else if root.join("yarn.lock").is_file() && has_package_workspaces(root) {
            command.arg("--yarn-workspaces");
        }
        run_and_read(
            command,
            scip_typescript,
            "scip-typescript index",
            &output_path,
        )
    }

    /// Parses a serialized SCIP index.
    ///
    /// # Errors
    /// If it isn't a valid SCIP protobuf.
    pub fn parse(bytes: &[u8]) -> Result<Self, ScipError> {
        Index::parse_from_bytes(bytes)
            .map(Self)
            .map_err(|err| ScipError::Read(err.to_string()))
    }
}

fn run_and_read(
    mut command: Command,
    program: &Path,
    tool: &'static str,
    output_path: &Path,
) -> Result<Scip, ScipError> {
    let output = command.output().map_err(|source| ScipError::Run {
        program: program.to_path_buf(),
        source,
    })?;
    if !output.status.success() {
        return Err(ScipError::Failed {
            tool,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    let bytes = std::fs::read(output_path).map_err(|err| ScipError::Read(err.to_string()))?;
    Scip::parse(&bytes)
}

fn has_package_workspaces(root: &Path) -> bool {
    std::fs::read_to_string(root.join("package.json"))
        .is_ok_and(|text| text.contains("\"workspaces\""))
}

/// A method call semguard found: in `from`, of `name`, at `file` (relative to the root),
/// 1-based `line`, and 0-based `column` (bytes for Rust; UTF-16 code units for TypeScript).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Call {
    pub from: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
}

/// What a method call calls.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct MethodTarget {
    pub from: String,
    pub target: String,
    pub file: String,
    pub line: u32,
}

/// Where a symbol is defined, and its name: how a callee in the project is found among
/// semguard's symbols.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Defined {
    pub file: String,
    pub line: u32,
    pub name: String,
}

#[derive(Clone, Copy)]
enum Grammar {
    Rust,
    TypeScript,
}

/// What each Rust method call in `calls` calls, according to `scip`: `defined` names a
/// callee in the project by where it's defined.
#[must_use]
pub fn method_targets<S: std::hash::BuildHasher>(
    scip: &Scip,
    calls: &[Call],
    defined: &HashMap<Defined, String, S>,
) -> Vec<MethodTarget> {
    match_targets(scip, calls, defined, Grammar::Rust)
}

/// What each TypeScript method call in `calls` calls, according to `scip`: `defined` names
/// a callee in the project by where it's defined.
#[must_use]
pub fn ts_method_targets<S: std::hash::BuildHasher>(
    scip: &Scip,
    calls: &[Call],
    defined: &HashMap<Defined, String, S>,
) -> Vec<MethodTarget> {
    match_targets(scip, calls, defined, Grammar::TypeScript)
}

fn match_targets<S: std::hash::BuildHasher>(
    scip: &Scip,
    calls: &[Call],
    defined: &HashMap<Defined, String, S>,
    grammar: Grammar,
) -> Vec<MethodTarget> {
    let definitions = definitions(&scip.0);
    let wanted: HashMap<(&str, u32, u32), &Call> = calls
        .iter()
        .map(|call| ((call.file.as_str(), call.line, call.column), call))
        .collect();
    let mut found = HashSet::new();
    for document in &scip.0.documents {
        let doc_path = document.relative_path.replace('\\', "/");
        for occurrence in &document.occurrences {
            if is_definition(occurrence.symbol_roles) || occurrence.symbol.starts_with("local ") {
                continue;
            }
            let [line, column, ..] = occurrence.range[..] else {
                continue;
            };
            let line = u32::try_from(line).unwrap_or(0) + 1;
            let column = u32::try_from(column).unwrap_or(u32::MAX);
            let Some(&call) = wanted.get(&(doc_path.as_str(), line, column)) else {
                continue;
            };
            let symbol = Symbol::parse(&occurrence.symbol);
            // A call's name is a function's: a field or variable there is something else.
            if symbol.function() != Some(call.name.as_str()) {
                continue;
            }
            let target = definitions
                .get(occurrence.symbol.as_str())
                .and_then(|at| defined.get(at))
                .cloned()
                .unwrap_or_else(|| match grammar {
                    Grammar::Rust => symbol.rust_path(),
                    Grammar::TypeScript => symbol.ts_path(),
                });
            found.insert(MethodTarget {
                from: call.from.clone(),
                target,
                file: call.file.clone(),
                line: call.line,
            });
        }
    }
    let mut found: Vec<MethodTarget> = found.into_iter().collect();
    found.sort();
    found
}

fn is_definition(roles: i32) -> bool {
    roles & (SymbolRole::Definition as i32) != 0
}

/// Where each symbol the index defines is defined.
fn definitions(index: &Index) -> HashMap<&str, Defined> {
    let mut found = HashMap::new();
    for document in &index.documents {
        let doc_path = document.relative_path.replace('\\', "/");
        for occurrence in &document.occurrences {
            if !is_definition(occurrence.symbol_roles) {
                continue;
            }
            let (Some(&line), Some(name)) = (
                occurrence.range.first(),
                Symbol::parse(&occurrence.symbol).function(),
            ) else {
                continue;
            };
            found.insert(
                occurrence.symbol.as_str(),
                Defined {
                    file: doc_path.clone(),
                    line: u32::try_from(line).unwrap_or(0) + 1,
                    name: name.to_owned(),
                },
            );
        }
    }
    found
}

/// A SCIP symbol: `<scheme> <manager> <package> <version> <descriptors>`.
#[derive(Debug, PartialEq, Eq)]
struct Symbol<'a> {
    package: &'a str,
    descriptors: Vec<Descriptor<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Descriptor<'a> {
    /// `name/`
    Namespace(&'a str),
    /// `name#`
    Type(&'a str),
    /// `[name]`: an impl's self type, then its trait.
    Parameter(&'a str),
    /// `name().`: a function or method.
    Function(&'a str),
    /// `name.`: a field, constant or variant.
    Term(&'a str),
    /// `(name)`, `name:`, `name!`: nothing a path names.
    Other,
}

impl<'a> Symbol<'a> {
    fn parse(symbol: &'a str) -> Self {
        let mut parts = symbol.splitn(5, ' ');
        let _scheme = parts.next();
        let _manager = parts.next();
        let package = parts.next().unwrap_or_default();
        let _version = parts.next();
        let descriptors = parts.next().map_or_default(descriptors);
        Self {
            package,
            descriptors,
        }
    }

    /// The name of the function or method it is, if it is one.
    fn function(&self) -> Option<&'a str> {
        match self.descriptors.last()? {
            Descriptor::Function(name) => Some(name),
            _ => None,
        }
    }

    /// A Rust path a person reads: its crate, modules, type (an impl's self type; its trait
    /// if the self type is a type parameter) and name.
    fn rust_path(&self) -> String {
        let mut segments = vec![self.package.replace('-', "_")];
        let mut descriptors = self.descriptors.iter().peekable();
        while let Some(descriptor) = descriptors.next() {
            match *descriptor {
                Descriptor::Type("impl") => {
                    let mut parameters = Vec::new();
                    while let Some(Descriptor::Parameter(name)) = descriptors.peek() {
                        parameters.push(type_name(name));
                        descriptors.next();
                    }
                    let generic = parameters.first().is_some_and(|ty| {
                        ty.len() == 1 && ty.chars().all(|c| c.is_ascii_uppercase())
                    });
                    match (parameters.first(), parameters.get(1)) {
                        (Some(_), Some(trait_)) if generic => segments.push(trait_.clone()),
                        (Some(ty), _) => segments.push(ty.clone()),
                        _ => {}
                    }
                }
                Descriptor::Namespace(name)
                | Descriptor::Type(name)
                | Descriptor::Function(name)
                | Descriptor::Term(name) => {
                    segments.push(name.to_owned());
                }
                Descriptor::Parameter(_) | Descriptor::Other => {}
            }
        }
        segments.join("::")
    }

    /// A TypeScript method name: `<Type>#<member>` from the last two descriptors, prefixed
    /// with `<package>/` when outside standard/ambient type packages (`typescript`,
    /// `@types/*`, `@cloudflare/workers-types`).
    fn ts_path(&self) -> String {
        let member = self.function().unwrap_or_default();
        let before = self
            .descriptors
            .len()
            .checked_sub(1)
            .map_or_default(|end| &self.descriptors[..end]);
        let owner = before
            .iter()
            .rev()
            .find_map(|d| match *d {
                Descriptor::Type(ty) => Some(ty),
                _ => None,
            })
            .or_else(|| {
                before.last().and_then(|d| match *d {
                    Descriptor::Namespace(ns) => Some(ns),
                    _ => None,
                })
            });
        let base = match owner {
            Some(owner) => format!("{owner}#{member}"),
            None => member.to_owned(),
        };
        if is_ambient_ts_package(self.package) {
            base
        } else {
            format!("{}/{base}", self.package)
        }
    }
}

fn is_ambient_ts_package(package: &str) -> bool {
    package.is_empty()
        || package == "."
        || package == "typescript"
        || package.starts_with("@types/")
        || package == "@cloudflare/workers-types"
}

/// A type as written in a descriptor, without its generic arguments or references:
/// `` `Result<T, E>` `` is `Result`, `&str` is `str`.
fn type_name(written: &str) -> String {
    let written = written
        .trim_start_matches(['&', '*'])
        .trim_start_matches("mut ");
    written
        .split(['<', '['])
        .next()
        .unwrap_or(written)
        .trim()
        .to_owned()
}

/// The descriptors of a symbol, with backticked names (which may hold any character but a
/// backtick, doubled to escape it) unquoted.
fn descriptors(text: &str) -> Vec<Descriptor<'_>> {
    let mut found = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(inner) = rest.strip_prefix('[') {
            let (name, after) = name(inner);
            found.push(Descriptor::Parameter(name));
            rest = after.strip_prefix(']').unwrap_or(after);
            continue;
        }
        if let Some(inner) = rest.strip_prefix('(') {
            let (_, after) = name(inner);
            found.push(Descriptor::Other);
            rest = after.strip_prefix(')').unwrap_or(after);
            continue;
        }
        let (name, after) = name(rest);
        let Some(suffix) = after.chars().next() else {
            break;
        };
        let after = &after[suffix.len_utf8()..];
        match suffix {
            '/' => {
                found.push(Descriptor::Namespace(name));
                rest = after;
            }
            '#' => {
                found.push(Descriptor::Type(name));
                rest = after;
            }
            '.' => {
                found.push(Descriptor::Term(name));
                rest = after;
            }
            '(' => {
                // `name(disambiguator).`
                let close = after.find(").").map_or(after.len(), |at| at + 2);
                found.push(Descriptor::Function(name));
                rest = &after[close..];
            }
            _ => {
                found.push(Descriptor::Other);
                rest = after;
            }
        }
    }
    found
}

/// A name at the start of `text`, backticked or not, and what follows it.
fn name(text: &str) -> (&str, &str) {
    if let Some(quoted) = text.strip_prefix('`') {
        let end = quoted.find('`').unwrap_or(quoted.len());
        return (&quoted[..end], quoted.get(end + 1..).unwrap_or_default());
    }
    let end = text
        .find(['/', '#', '.', '(', ')', '[', ']', ':', '!'])
        .unwrap_or(text.len());
    (&text[..end], &text[end..])
}

#[cfg(test)]
mod tests {
    use scip::types::{Document, Occurrence};

    use super::*;

    fn occurrence(line: i32, column: i32, symbol: &str, definition: bool) -> Occurrence {
        let mut occurrence = Occurrence::new();
        occurrence.range = vec![line - 1, column, column + 7];
        occurrence.symbol = symbol.to_owned();
        if definition {
            occurrence.symbol_roles = SymbolRole::Definition as i32;
        }
        occurrence
    }

    const STORE: &str = "rust-analyzer cargo demo 0.1.0 impl#[Store]execute().";
    const LOG: &str = "rust-analyzer cargo demo 0.1.0 impl#[Log]execute().";
    const UNWRAP: &str = "rust-analyzer cargo core https://x result/impl#[`Result<T, E>`]unwrap().";

    fn index() -> Scip {
        let mut document = Document::new();
        "src/lib.rs".clone_into(&mut document.relative_path);
        document.occurrences = vec![
            occurrence(4, 11, STORE, true),
            occurrence(10, 11, LOG, true),
            occurrence(14, 10, STORE, false),
            occurrence(15, 8, LOG, false),
            occurrence(15, 20, "rust-analyzer cargo demo 0.1.0 Log#execute.", false),
            occurrence(16, 10, UNWRAP, false),
        ];
        let mut index = Index::new();
        index.documents.push(document);
        Scip::parse(&index.write_to_bytes().unwrap()).unwrap()
    }

    fn call(name: &str, line: u32, column: u32) -> Call {
        Call {
            from: "demo::run".to_owned(),
            name: name.to_owned(),
            file: "src/lib.rs".to_owned(),
            line,
            column,
        }
    }

    #[test]
    fn a_method_call_is_matched_to_what_its_receiver_s_type_has() {
        let defined: HashMap<Defined, String> = [
            (("src/lib.rs", 4), "demo::Store::execute"),
            (("src/lib.rs", 10), "demo::Log::execute"),
        ]
        .into_iter()
        .map(|((file, line), symbol)| {
            let at = Defined {
                file: file.to_owned(),
                line,
                name: "execute".to_owned(),
            };
            (at, symbol.to_owned())
        })
        .collect();
        let calls = [
            call("execute", 14, 10),
            call("execute", 15, 8),
            call("unwrap", 16, 10),
            // No occurrence where this one is; the field `execute` on line 15 isn't it.
            call("execute", 16, 30),
            call("execute", 15, 20),
        ];
        let found: Vec<(String, u32)> = method_targets(&index(), &calls, &defined)
            .into_iter()
            .map(|target| (target.target, target.line))
            .collect();
        assert_eq!(
            found,
            [
                ("core::result::Result::unwrap".to_owned(), 16),
                ("demo::Log::execute".to_owned(), 15),
                ("demo::Store::execute".to_owned(), 14),
            ],
            "a field of the same name is no method; a call with no occurrence has no target"
        );
    }

    #[test]
    fn a_symbol_reads_as_a_path() {
        let path = |symbol: &str| Symbol::parse(symbol).rust_path();
        assert_eq!(
            path(
                "rust-analyzer cargo core https://github.com/rust-lang/rust/library/core result/impl#[`Result<T, E>`]unwrap()."
            ),
            "core::result::Result::unwrap"
        );
        assert_eq!(
            path(
                "rust-analyzer cargo core https://github.com/rust-lang/rust/library/core option/impl#[`Option<T>`]unwrap()."
            ),
            "core::option::Option::unwrap"
        );
        assert_eq!(
            path("rust-analyzer cargo semguard-server 0.1.0 lock/impl#[ServerLock]acquire()."),
            "semguard_server::lock::ServerLock::acquire"
        );
        assert_eq!(
            path(
                "rust-analyzer cargo core https://github.com/rust-lang/rust/library/core cmp/PartialEq#ne()."
            ),
            "core::cmp::PartialEq::ne"
        );
        assert_eq!(
            path(
                "rust-analyzer cargo alloc https://github.com/rust-lang/rust/library/alloc string/impl#[T][ToString]to_string()."
            ),
            "alloc::string::ToString::to_string"
        );
        assert_eq!(
            path(
                "rust-analyzer cargo alloc https://github.com/rust-lang/rust/library/alloc str/impl#[str][ToOwned]to_owned()."
            ),
            "alloc::str::str::to_owned"
        );
        assert_eq!(
            Symbol::parse("rust-analyzer cargo std https://x fs/remove_file().").function(),
            Some("remove_file")
        );
        assert_eq!(
            Symbol::parse("rust-analyzer cargo semguard 0.1.0 main/Args#root.").function(),
            None
        );
    }

    #[test]
    fn typescript_symbols_name_stdlib_and_packages() {
        let ts_path = |symbol: &str| Symbol::parse(symbol).ts_path();
        assert_eq!(
            ts_path("scip-typescript npm typescript 5.7.2 lib/`lib.dom.d.ts`/Body#text()."),
            "Body#text"
        );
        assert_eq!(
            ts_path("scip-typescript npm typescript 5.7.2 lib/`lib.dom.d.ts`/Headers#get()."),
            "Headers#get"
        );
        assert_eq!(
            ts_path(
                "scip-typescript npm typescript 5.7.2 lib/`lib.es2015.collection.d.ts`/Map#get()."
            ),
            "Map#get"
        );
        assert_eq!(
            ts_path(
                "scip-typescript npm @cloudflare/workers-types 4.20250101.0 `index.d.ts`/Cache#put()."
            ),
            "Cache#put"
        );
        assert_eq!(
            ts_path("scip-typescript npm hono 4.6.0 dist/types/`context.d.ts`/Context#json()."),
            "hono/Context#json"
        );
        assert_eq!(
            ts_path("scip-typescript npm @types/node 22.0.0 `fs.d.ts`/promises/readFile()."),
            "promises#readFile"
        );
    }

    #[test]
    fn typescript_method_targets_match_definitions_and_externals() {
        let local_sym = "scip-typescript npm demo 0.1.0 src/`store.ts`/Store#execute().";
        let headers_get = "scip-typescript npm typescript 5.7.2 lib/`lib.dom.d.ts`/Headers#get().";
        let map_get =
            "scip-typescript npm typescript 5.7.2 lib/`lib.es2015.collection.d.ts`/Map#get().";
        let hono_json = "scip-typescript npm hono 4.6.0 dist/types/`context.d.ts`/Context#json().";

        let mut store_doc = Document::new();
        "src/store.ts".clone_into(&mut store_doc.relative_path);
        store_doc.occurrences = vec![occurrence(3, 2, local_sym, true)];

        let mut app_doc = Document::new();
        "src/app.ts".clone_into(&mut app_doc.relative_path);
        app_doc.occurrences = vec![
            occurrence(5, 10, headers_get, false),
            occurrence(6, 8, map_get, false),
            occurrence(7, 12, local_sym, false),
            occurrence(8, 11, hono_json, false),
        ];

        let mut idx = Index::new();
        idx.documents.push(store_doc);
        idx.documents.push(app_doc);
        let scip = Scip::parse(&idx.write_to_bytes().unwrap()).unwrap();

        let defined: HashMap<Defined, String> = HashMap::from([(
            Defined {
                file: "src/store.ts".to_owned(),
                line: 3,
                name: "execute".to_owned(),
            },
            "src/store.ts#Store.execute".to_owned(),
        )]);
        let calls = [
            Call {
                from: "src/app.ts#handle".to_owned(),
                name: "get".to_owned(),
                file: "src/app.ts".to_owned(),
                line: 5,
                column: 10,
            },
            Call {
                from: "src/app.ts#handle".to_owned(),
                name: "get".to_owned(),
                file: "src/app.ts".to_owned(),
                line: 6,
                column: 8,
            },
            Call {
                from: "src/app.ts#handle".to_owned(),
                name: "execute".to_owned(),
                file: "src/app.ts".to_owned(),
                line: 7,
                column: 12,
            },
            Call {
                from: "src/app.ts#handle".to_owned(),
                name: "json".to_owned(),
                file: "src/app.ts".to_owned(),
                line: 8,
                column: 11,
            },
            // Unresolved call on `any` has no occurrence in SCIP.
            Call {
                from: "src/app.ts#handle".to_owned(),
                name: "get".to_owned(),
                file: "src/app.ts".to_owned(),
                line: 9,
                column: 6,
            },
        ];
        let found: Vec<(String, u32)> = ts_method_targets(&scip, &calls, &defined)
            .into_iter()
            .map(|t| (t.target, t.line))
            .collect();
        assert_eq!(
            found,
            vec![
                ("Headers#get".to_owned(), 5),
                ("Map#get".to_owned(), 6),
                ("hono/Context#json".to_owned(), 8),
                ("src/store.ts#Store.execute".to_owned(), 7),
            ]
        );
    }
}
