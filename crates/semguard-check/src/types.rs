//! Type facts: what each method call calls (`rust:method_target` via rust-analyzer and
//! `ts:method_target` via `scip-typescript`), for the rules that read them (RFD0003,
//! RFD0026).

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use semguard_cache::{CacheDir, Digest, Home, Inputs, Look, ProjectId};
use semguard_graph::{FactSet, FactValue};
use semguard_lang_rust::MethodCallSite;
use semguard_lang_ts::MethodCallSite as TsMethodCallSite;
use semguard_scip::{Call, Defined, MethodTarget, Scip, ScipError};

/// The relation Rust type facts are.
pub const RELATION: &str = "rust:method_target";

/// The relation TypeScript type facts are.
pub const TS_RELATION: &str = "ts:method_target";

/// Where kept type facts are, if anywhere: the project's cache.
#[derive(Debug, Clone, Copy)]
pub struct Keep<'a> {
    pub home: &'a Home,
    pub project: &'a ProjectId,
}

/// The Rust tree to index.
#[derive(Debug)]
pub struct Tree<'a> {
    pub root: &'a Path,
    /// The rust-analyzer the person named (`SEMGUARD_RUST_ANALYZER`, or one on their `PATH`),
    /// if any; else rustup's for `root`.
    pub rust_analyzer: Option<PathBuf>,
}

/// The TypeScript tree to index.
#[derive(Debug)]
pub struct TsTree<'a> {
    pub root: &'a Path,
    /// The `scip-typescript` the person named (`SEMGUARD_SCIP_TYPESCRIPT`, or one on
    /// `PATH`), if any; else `node_modules/.bin/scip-typescript` under `root`.
    pub scip_typescript: Option<PathBuf>,
    /// Config files already discovered while walking the tree (e.g. `tsconfig*.json`).
    pub configs: &'a [String],
}

/// Type facts as kept: one file per tree, holding the key of what they were computed from.
#[derive(serde::Serialize, serde::Deserialize)]
struct Kept<Targets> {
    key: Digest,
    targets: Targets,
}

/// What rust-analyzer reads that semguard doesn't, and changes what it finds: which versions of
/// the dependencies, which toolchain, and cargo's configuration.
const TOOL_INPUTS: &[&str] = &[
    "Cargo.lock",
    "rust-toolchain",
    "rust-toolchain.toml",
    ".cargo/config.toml",
];

/// What `scip-typescript` reads that changes what TypeScript resolves.
const TS_TOOL_INPUTS: &[&str] = &[
    "package.json",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "pnpm-workspace.yaml",
    "tsconfig.json",
    "node_modules/typescript/package.json",
];

/// What each of `calls` (the Rust method calls in `facts`) calls, in the tree at `tree`:
/// kept from the last check of it, if that read the same sources and matched the same
/// calls with the same rust-analyzer, else from running it.
///
/// # Errors
/// If there is no rust-analyzer, or it fails.
pub fn method_targets(
    tree: &Tree<'_>,
    facts: &FactSet,
    calls: &[MethodCallSite],
    keep: Option<Keep<'_>>,
    inputs: &Inputs,
) -> Result<Vec<MethodTarget>, ScipError> {
    for path in TOOL_INPUTS {
        // A missing one is recorded as missing: its appearing is a change.
        let _ = inputs.read(&tree.root.join(path));
    }
    let rust_analyzer = semguard_scip::rust_analyzer(tree.rust_analyzer.clone(), tree.root)?;
    let calls = as_rust_calls(calls);
    let defined = defined(facts);
    let key = cache_key(inputs, &calls, &defined, &rust_analyzer);
    let name = format!(
        "types/{}",
        Digest::of_bytes(tree.root.as_os_str().as_encoded_bytes())
    );
    let dir = keep.and_then(|keep| CacheDir::open(&keep.home.project_cache(keep.project)));
    if let Some(kept) = dir
        .as_ref()
        .and_then(|dir| dir.read::<Kept<Vec<MethodTarget>>>(&name))
        .filter(|kept| kept.key == key)
    {
        return Ok(kept.targets);
    }
    let scip = Scip::index(&rust_analyzer, tree.root)?;
    let targets = semguard_scip::method_targets(&scip, &calls, &defined);
    if let Some(dir) = &dir {
        let targets: &[MethodTarget] = &targets;
        dir.write(&name, &Kept { key, targets });
    }
    Ok(targets)
}

/// What each of `calls` (the TypeScript method calls in `facts`) calls, in `tree`: kept
/// from the last check if the same sources, `tsconfig` graph, lockfiles, and
/// `scip-typescript` binary were used, else from running `scip-typescript index`.
///
/// # Errors
/// If `scip-typescript` is not found in `SEMGUARD_SCIP_TYPESCRIPT`, `PATH`, or
/// `node_modules/.bin/scip-typescript`, or if it fails.
pub fn ts_method_targets(
    tree: &TsTree<'_>,
    facts: &FactSet,
    calls: &[TsMethodCallSite],
    keep: Option<Keep<'_>>,
    inputs: &Inputs,
) -> Result<Vec<MethodTarget>, ScipError> {
    read_ts_tool_inputs(tree.root, tree.configs, inputs);
    let indexer = semguard_scip::scip_typescript(tree.scip_typescript.clone(), tree.root)?;
    let calls = as_ts_calls(calls);
    let defined = defined(facts);
    let key = cache_key(inputs, &calls, &defined, &indexer);
    let name = format!(
        "types/ts-{}",
        Digest::of_bytes(tree.root.as_os_str().as_encoded_bytes())
    );
    let dir = keep.and_then(|keep| CacheDir::open(&keep.home.project_cache(keep.project)));
    if let Some(kept) = dir
        .as_ref()
        .and_then(|dir| dir.read::<Kept<Vec<MethodTarget>>>(&name))
        .filter(|kept| kept.key == key)
    {
        return Ok(kept.targets);
    }
    let scip = Scip::index_typescript(&indexer, tree.root)?;
    let targets = semguard_scip::ts_method_targets(&scip, &calls, &defined);
    if let Some(dir) = &dir {
        let targets: &[MethodTarget] = &targets;
        dir.write(&name, &Kept { key, targets });
    }
    Ok(targets)
}

fn cache_key(
    inputs: &Inputs,
    calls: &[Call],
    defined: &HashMap<Defined, String>,
    tool: &Path,
) -> Digest {
    Digest::of_parts([
        inputs
            .fingerprint_of(|path, look| !is_semguard_s(path) && look != Look::Entries)
            .as_ref(),
        matched(calls, defined).as_ref(),
        semguard_scip::tool_key(tool).as_bytes(),
        env!("CARGO_PKG_VERSION").as_bytes(),
    ])
}

/// Adds Rust `targets` to `facts` under `rust:method_target`.
pub fn insert(facts: &mut FactSet, targets: Vec<MethodTarget>) {
    insert_into(facts, RELATION, targets);
}

/// Adds TypeScript `targets` to `facts` under `ts:method_target`.
pub fn insert_ts(facts: &mut FactSet, targets: Vec<MethodTarget>) {
    insert_into(facts, TS_RELATION, targets);
}

fn insert_into(facts: &mut FactSet, relation: &'static str, targets: Vec<MethodTarget>) {
    let rows = targets
        .into_iter()
        .map(|target| {
            vec![
                FactValue::from(target.from.as_str()),
                target.target.as_str().into(),
                target.file.as_str().into(),
                target.line.into(),
            ]
        })
        .collect();
    facts.extend_relation(relation, rows);
}

#[derive(serde::Deserialize)]
struct TsConfigRefs {
    extends: Option<TsConfigExtends>,
    references: Option<Vec<TsConfigRef>>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum TsConfigExtends {
    One(String),
    Many(Vec<String>),
}

#[derive(serde::Deserialize)]
struct TsConfigRef {
    path: String,
}

fn read_ts_tool_inputs(root: &Path, configs: &[String], inputs: &Inputs) {
    for path in TS_TOOL_INPUTS {
        let _ = inputs.read(&root.join(path));
    }
    let mut queue: Vec<PathBuf> = vec![root.join("tsconfig.json")];
    for rel in configs {
        queue.push(root.join(rel));
    }
    let mut seen = HashSet::new();
    while let Some(path) = queue.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let Ok(bytes) = inputs.read(&path) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let stripped = strip_jsonc_comments(text);
        let Ok(parsed) = serde_json::from_str::<TsConfigRefs>(&stripped) else {
            continue;
        };
        let base_dir = path.parent().unwrap_or(root);
        if let Some(extends) = parsed.extends {
            let entries = match extends {
                TsConfigExtends::One(one) => vec![one],
                TsConfigExtends::Many(many) => many,
            };
            for entry in entries {
                if let Some(resolved) = resolve_tsconfig_ref(base_dir, &entry) {
                    queue.push(resolved);
                }
            }
        }
        if let Some(refs) = parsed.references {
            for r in refs {
                if let Some(resolved) = resolve_tsconfig_ref(base_dir, &r.path) {
                    queue.push(resolved);
                }
            }
        }
    }
}

fn resolve_tsconfig_ref(base_dir: &Path, target: &str) -> Option<PathBuf> {
    if !target.starts_with('.') {
        return None;
    }
    let candidate = base_dir.join(target);
    if candidate.extension().is_some() {
        return Some(candidate);
    }
    let with_json = candidate.with_extension("json");
    if with_json.is_file() {
        Some(with_json)
    } else {
        Some(candidate.join("tsconfig.json"))
    }
}

fn strip_jsonc_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        if in_string {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i] as char);
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            let Some(ch) = text[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            let Some(ch) = text[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn text(value: &FactValue) -> Option<&str> {
    match value {
        FactValue::Str(text) => Some(text),
        FactValue::Int(_) => None,
    }
}

fn number(value: &FactValue) -> Option<u32> {
    match value {
        FactValue::Int(number) => u32::try_from(*number).ok(),
        FactValue::Str(_) => None,
    }
}

/// Whether `path` is semguard's own: its configuration, rules, library or baseline.
fn is_semguard_s(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == crate::config::FILE)
        || path
            .components()
            .any(|part| part == Component::Normal(".semguard".as_ref()))
}

/// The Rust method calls semguard found, as the index is matched against them.
fn as_rust_calls(sites: &[MethodCallSite]) -> Vec<Call> {
    sites
        .iter()
        .map(|site| Call {
            from: site.from.to_string(),
            name: site.name.clone(),
            file: site.file.to_string(),
            line: site.line,
            column: site.column,
        })
        .collect()
}

/// The TypeScript method calls semguard found, as the index is matched against them.
fn as_ts_calls(sites: &[TsMethodCallSite]) -> Vec<Call> {
    sites
        .iter()
        .map(|site| Call {
            from: site.from.clone(),
            name: site.name.clone(),
            file: site.file.clone(),
            line: site.line,
            column: site.column,
        })
        .collect()
}

/// The digest of what the index is matched against: a project whose files are the same but
/// whose calls aren't (`files.exclude` changed) matches them again.
fn matched(calls: &[Call], defined: &HashMap<Defined, String>) -> Digest {
    let mut lines: Vec<String> = calls
        .iter()
        .map(|c| {
            format!(
                "call {} {} {}:{}:{}",
                c.from, c.name, c.file, c.line, c.column
            )
        })
        .chain(
            defined
                .iter()
                .map(|(at, id)| format!("defined {}:{} {} {id}", at.file, at.line, at.name)),
        )
        .collect();
    lines.sort_unstable();
    Digest::of_parts(lines.iter().map(String::as_bytes))
}

/// Every symbol of the project by where it's defined and its name.
fn defined(facts: &FactSet) -> HashMap<Defined, String> {
    let names: HashMap<&str, &str> = facts
        .get("symbol")
        .iter()
        .filter_map(|row| match row.as_slice() {
            [symbol, _, name] => Some((text(symbol)?, text(name)?)),
            _ => None,
        })
        .collect();
    facts
        .get("defined_at")
        .iter()
        .filter_map(|row| match row.as_slice() {
            [symbol, file, line] => {
                let symbol = text(symbol)?;
                Some((
                    Defined {
                        file: text(file)?.to_owned(),
                        line: number(line)?,
                        name: (*names.get(symbol)?).to_owned(),
                    },
                    symbol.to_owned(),
                ))
            }
            _ => None,
        })
        .collect()
}
