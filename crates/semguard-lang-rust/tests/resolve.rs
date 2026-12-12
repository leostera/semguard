//! Resolution on a small workspace written to a temporary directory.

use std::fs;
use std::path::Path;

use semguard_cache::{FileCache, Inputs};
use semguard_graph::{FactSet, FactValue, Graph, RefKind, core_facts};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"app\"\n[dependencies]\nserde = \"1\"\n",
    );
    write(
        root,
        "src/lib.rs",
        r#"
mod config;
pub mod graph;
pub use graph::Graph;
use std::env;

pub fn start() -> Graph {
    let g = Graph::new();
    helper();
    config::port();
    env::var("X").ok();
    g
}

fn helper() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t() {
        start();
    }
}
"#,
    );
    write(
        root,
        "src/config.rs",
        "pub fn port() -> u16 {\n    std::env::var(\"PORT\").map(|p| p.len() as u16).unwrap_or(80)\n}\n",
    );
    write(
        root,
        "src/graph/mod.rs",
        r"
mod node;
pub use self::node::Node;

#[derive(Debug)]
pub struct Graph {
    nodes: Vec<Node>,
}

impl Graph {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    pub fn lift(&self) {}
}

impl std::fmt::Display for Graph {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.lift();
        Ok(())
    }
}
",
    );
    write(
        root,
        "src/graph/node.rs",
        r"
use crate::graph::Graph;

pub struct Node;

pub trait Visit {
    fn visit(&self, graph: &Graph);
}

impl Visit for Node {
    fn visit(&self, _: &Graph) {
        crate::start();
    }
}
",
    );
    write(root, "src/main.rs", "fn main() {\n    app::start();\n}\n");
    tmp
}

fn analyze(root: &Path) -> semguard_lang_rust::Analysis {
    semguard_lang_rust::analyze(
        root,
        &FileCache::disabled(),
        &|_| false,
        &Inputs::new(),
        &semguard_lang_rust::Wanted::all(),
    )
    .unwrap()
}

fn has_symbol(graph: &Graph, id: &str) -> bool {
    graph.get(id).is_some()
}

fn refs(graph: &Graph, kind: RefKind) -> Vec<(String, String)> {
    let mut refs: Vec<(String, String)> = graph
        .refs()
        .iter()
        .filter(|reference| reference.kind == kind)
        .map(|reference| {
            (
                graph.symbol(reference.from).id.to_string(),
                graph.symbol(reference.to).id.to_string(),
            )
        })
        .collect();
    refs.sort();
    refs.dedup();
    refs
}

fn pair(from: &str, to: &str) -> (String, String) {
    (from.to_owned(), to.to_owned())
}

fn rows(facts: &FactSet, relation: &str) -> Vec<String> {
    facts
        .get(relation)
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| match value {
                    FactValue::Str(s) => s.to_string(),
                    FactValue::Int(i) => i.to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

#[test]
fn items_become_symbols_named_by_their_paths() {
    let tmp = fixture();
    let analysis = analyze(tmp.path());
    let graph = &analysis.graph;
    for id in [
        "app",
        "app::config::port",
        "app::graph",
        "app::graph::node::Node",
        "app::graph::Graph",
        "impl app::graph::Graph",
        "app::graph::Graph::new",
        "impl std::fmt::Display for app::graph::Graph",
        "<app::graph::Graph as std::fmt::Display>::fmt",
        "impl app::graph::node::Visit for app::graph::node::Node",
        "<app::graph::node::Node as app::graph::node::Visit>::visit",
        "bin:app::main",
    ] {
        assert!(has_symbol(graph, id), "no symbol {id}");
    }
    assert_eq!(analysis.files.total(), 5);
}

#[test]
fn calls_resolve_through_imports_reexports_and_impls() {
    let tmp = fixture();
    let graph = analyze(tmp.path()).graph;
    let calls = refs(&graph, RefKind::Call);
    for expected in [
        pair("app::start", "app::graph::Graph::new"),
        pair("app::start", "app::helper"),
        pair("app::start", "app::config::port"),
        pair("app::start", "std::env::var"),
        pair("app::config::port", "std::env::var"),
        pair("bin:app::main", "app::start"),
        pair(
            "<app::graph::node::Node as app::graph::node::Visit>::visit",
            "app::start",
        ),
        pair("app::tests::t", "app::start"),
    ] {
        assert!(
            calls.contains(&expected),
            "no call {expected:?} in {calls:#?}"
        );
    }
    let methods = refs(&graph, RefKind::Method);
    assert!(methods.contains(&pair(
        "<app::graph::Graph as std::fmt::Display>::fmt",
        "app::graph::Graph::lift"
    )));
}

#[test]
fn a_function_and_a_module_calling_each_other_are_a_cycle() {
    let tmp = fixture();
    let graph = analyze(tmp.path()).graph;
    let core = core_facts(&graph);
    let members: Vec<String> = rows(&core.facts, "scc_member");
    assert!(members.contains(&"0 app::graph".to_owned()), "{members:?}");
    assert!(members.contains(&"0 app::start".to_owned()), "{members:?}");
}

#[test]
fn rust_facts_describe_impls_tests_and_visibility() {
    let tmp = fixture();
    let facts = analyze(tmp.path()).facts;
    assert!(rows(&facts, "rust:trait_impl").contains(
        &"impl app::graph::node::Visit for app::graph::node::Node app::graph::node::Node app::graph::node::Visit".to_owned()
    ));
    let test_only = rows(&facts, "rust:test_only");
    assert!(
        test_only.contains(&"app::tests".to_owned())
            && test_only.contains(&"app::tests::t".to_owned())
    );
    assert!(rows(&facts, "rust:visibility").contains(&"app::graph::Graph pub".to_owned()));
    assert!(rows(&facts, "rust:derive").contains(&"app::graph::Graph Debug".to_owned()));
    assert!(rows(&facts, "rust:crate").contains(&"bin:app app bin".to_owned()));
    assert_eq!(rows(&facts, "rust:unresolved"), Vec::<String>::new());
}

#[test]
fn an_item_a_derive_gives_a_type_resolves_to_the_type() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Cargo.toml", "[package]\nname = \"app\"\n");
    write(
        root,
        "src/lib.rs",
        "mod config;\n\npub fn start() {\n    config::Config::default();\n}\n",
    );
    write(
        root,
        "src/config.rs",
        "#[derive(Default)]\npub struct Config;\n",
    );
    let analysis = analyze(root);
    assert!(
        refs(&analysis.graph, RefKind::Call).contains(&pair("app::start", "app::config::Config")),
        "{:#?}",
        refs(&analysis.graph, RefKind::Call)
    );
    assert_eq!(
        rows(&analysis.facts, "rust:unresolved"),
        Vec::<String>::new()
    );
}

#[test]
fn a_crate_is_named_in_its_facts_as_its_symbol_is() {
    // Two packages' integration tests are both `it`: their crates' symbols are told apart,
    // and `rust:crate` names each as its symbol is, so a rule can join the two.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"a\", \"b\"]\n",
    );
    for package in ["a", "b"] {
        write(
            root,
            &format!("{package}/Cargo.toml"),
            &format!("[package]\nname = \"{package}\"\n"),
        );
        write(root, &format!("{package}/src/lib.rs"), "pub fn f() {}\n");
        write(
            root,
            &format!("{package}/tests/it/main.rs"),
            "#[test]\nfn t() {}\n",
        );
    }
    let analysis = analyze(root);
    let tests: Vec<String> = rows(&analysis.facts, "rust:crate")
        .into_iter()
        .filter(|row| row.ends_with(" test"))
        // The id, without the package and the target (the id may have a space).
        .map(|row| row.rsplitn(3, ' ').nth(2).unwrap().to_owned())
        .collect();
    assert_eq!(tests.len(), 2, "{tests:?}");
    assert_ne!(tests[0], tests[1], "two crates, one name");
    for id in &tests {
        assert!(has_symbol(&analysis.graph, id), "{id} isn't a symbol");
    }
}

#[test]
fn a_module_in_a_file_of_its_own_is_defined_there() {
    let tmp = fixture();
    let core = core_facts(&analyze(tmp.path()).graph);
    let defined = rows(&core.facts, "defined_at");
    assert!(
        defined.contains(&"app::config src/config.rs 1".to_owned()),
        "{defined:#?}"
    );
    assert!(
        defined.contains(&"app::graph src/graph/mod.rs 1".to_owned()),
        "{defined:#?}"
    );
}

#[test]
fn every_input_of_an_analysis_is_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Cargo.toml", "[package]\nname = \"app\"\n");
    write(root, "src/lib.rs", "mod missing;\npub fn f() {}\n");
    let inputs = Inputs::new();
    semguard_lang_rust::analyze(
        root,
        &FileCache::disabled(),
        &|_| false,
        &inputs,
        &semguard_lang_rust::Wanted::all(),
    )
    .unwrap();
    assert_eq!(inputs.changed(), None);

    // The module's file didn't exist; now it does, and the analysis would differ.
    write(root, "src/missing.rs", "pub fn g() {}\n");
    assert!(
        inputs
            .changed()
            .is_some_and(|path| path.ends_with("missing.rs"))
    );
}

#[test]
fn a_method_call_is_never_an_edge_to_a_method_its_crate_cannot_have() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"core\", \"app\", \"other\"]\n",
    );
    write(root, "core/Cargo.toml", "[package]\nname = \"core\"\n");
    write(
        root,
        "core/src/lib.rs",
        "pub struct Set;\nimpl Set {\n    pub fn grow(&self) {}\n}\n\n#[cfg(test)]\nmod tests {\n    struct Tree;\n    impl Tree {\n        fn add(&self) {}\n    }\n    #[test]\n    fn t() {\n        Tree.add();\n    }\n}\n",
    );
    write(
        root,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\n[dependencies]\ncore = { path = \"../core\" }\n",
    );
    write(
        root,
        "app/src/lib.rs",
        "pub fn run(set: &core::Set, b: &mut Vec<u8>) {\n    set.grow();\n    b.add();\n    b.shrink();\n}\n",
    );
    write(root, "other/Cargo.toml", "[package]\nname = \"other\"\n");
    write(
        root,
        "other/src/lib.rs",
        "pub struct Pool;\nimpl Pool {\n    pub fn shrink(&self) {}\n}\n",
    );
    let graph = analyze(root).graph;
    let methods = refs(&graph, RefKind::Method);
    assert_eq!(
        methods,
        [
            pair("app::run", "core::Set::grow"),
            pair("core::tests::t", "core::tests::Tree::add"),
        ]
    );
}

#[test]
fn functions_fields_literals_and_manifests_are_facts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"app\"\n[dependencies]\nserde = \"1\"\n[dev-dependencies]\nlocal = { path = \"../local\" }\n",
    );
    write(
        root,
        "src/lib.rs",
        r#"
pub struct Point(pub u8, u8);

pub enum Shape {
    Circle { radius: f64 },
}

pub fn area(shape: &Shape, scale: bool) -> f64 {
    let label = "circle";
    match shape {
        Shape::Circle { radius } => radius * 3.14 * 2.0,
    }
}

pub fn measure(shape: &Shape, scale: bool) -> f64 {
    area(shape, scale)
}

pub struct Wrapper {
    inner: Point,
}

impl Wrapper {
    pub fn first(&self) -> u8 {
        self.inner.first()
    }
}

impl Point {
    pub fn first(&self) -> u8 {
        self.0
    }
}
"#,
    );
    let facts = analyze(root).facts;
    let has = |relation: &str, row: &str| {
        let rows = rows(&facts, relation);
        assert!(
            rows.contains(&row.to_owned()),
            "no {relation}({row}) in {rows:#?}"
        );
    };
    has("rust:params", "app::area 2");
    has("rust:param", "app::area 1 scale bool");
    has("rust:param", "app::Wrapper::first 0 self &Self");
    has("rust:returns", "app::area f64");
    has("rust:lines", "app::area 6");
    has("rust:forwards", "app::measure app::area");
    has("rust:delegates", "app::Wrapper::first first");
    has("rust:field", "app::Point 1 1 u8");
    has("rust:field", "app::Shape::Circle 0 radius f64");
    has("rust:field", "app::Wrapper 0 inner Point");
    has("rust:literal", "app::area str circle src/lib.rs 9");
    has("rust:literal", "app::area float 3.14 src/lib.rs 11");
    has("cargo:package", "app .");
    has("cargo:dependency", "app serde normal registry");
    has("cargo:dependency", "app local dev path");
    let hashes = rows(&facts, "rust:body_hash");
    let hash_of = |f: &str| {
        hashes
            .iter()
            .find_map(|row| row.strip_prefix(&format!("{f} ")))
            .unwrap()
            .to_owned()
    };
    assert_ne!(hash_of("app::area"), hash_of("app::measure"));
}

#[test]
fn how_code_is_written_is_a_fact_and_its_comments_are_its_syntax() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Cargo.toml", "[package]\nname = \"app\"\n");
    write(
        root,
        "src/lib.rs",
        r"#[derive(Default)]
pub struct S { a: u8, b: u8 }

// Get the value
pub fn get_value(x: Option<u8>, y: Option<u8>, s: &S) -> u8 {
    use std::cmp::max;
    let v: u8 = 1;
    let Some(x) = x else { return 0 };
    if let Some(y) = y {
        if let Some(_) = Some(y) {
            return max(x, y);
        }
    }
    let S { a, .. } = s;
    let ref r = v;
    let _ = S { a: *a, ..Default::default() };
    let _ = S { a: 1, ..S { a: 2, b: *r } };
    match Some(x) {
        Some(_) => v, // one
        _ => 0,
    }
}
",
    );
    let analysis = analyze(root);
    assert!(
        analysis.facts.get("rust:node").is_empty(),
        "AST nodes are a file's syntax, never the project's"
    );
    assert!(
        analysis.facts.get("rust:comment").is_empty(),
        "comments are a file's syntax, never the project's"
    );
    let src = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    let facts = analysis.file_sources()[0].facts_from_text(&src);
    let nodes = rows(&facts, "rust:node");
    for expected in [
        "ItemUse",
        "ExprMatch",
        "Arm",
        "PatRest",
        "PatWild",
        "ExprStruct",
        "ExprCall",
    ] {
        assert!(
            nodes.iter().any(|r| r.contains(expected)),
            "missing {expected} in {nodes:#?}"
        );
    }
    let decl_nodes = rows(&facts, "rust:decl_node");
    assert!(
        decl_nodes.iter().any(|r| r.starts_with("app::get_value ")),
        "{decl_nodes:#?}"
    );
    assert_eq!(
        rows(&facts, "rust:comment"),
        [
            "src/lib.rs~c0 line Get the value src/lib.rs 4",
            "src/lib.rs~c1 line one src/lib.rs 19",
        ]
    );
    let led = rows(&facts, "rust:comment_code_word");
    assert!(led.contains(&"src/lib.rs~c0 get".to_owned()), "{led:?}");
    // The trailing comment has code beside it: which code it speaks of is the rules' call.
    assert_eq!(
        rows(&facts, "rust:comment_beside"),
        ["src/lib.rs~c1 before"]
    );
}

#[test]
fn a_file_s_context_digest_changes_when_its_enclosing_module_becomes_cfg_test() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Cargo.toml", "[package]\nname = \"app\"\n");
    write(root, "src/lib.rs", "mod child;\n");
    let child_src = "pub fn f() { use std::fmt; }\n";
    write(root, "src/child.rs", child_src);
    let before = analyze(root);
    let child_before = before
        .file_sources()
        .into_iter()
        .find(|s| s.name() == "src/child.rs")
        .unwrap();
    let digest_before = child_before.digest();
    assert!(
        child_before
            .facts_from_text(child_src)
            .get("rust:test_only")
            .is_empty(),
        "not under #[cfg(test)] yet"
    );

    write(root, "src/lib.rs", "#[cfg(test)]\nmod child;\n");
    let after = analyze(root);
    let child_after = after
        .file_sources()
        .into_iter()
        .find(|s| s.name() == "src/child.rs")
        .unwrap();
    assert_ne!(
        digest_before,
        child_after.digest(),
        "enclosing #[cfg(test)] must invalidate cached per-file answers for untouched child.rs"
    );
    assert!(
        !child_after
            .facts_from_text(child_src)
            .get("rust:test_only")
            .is_empty(),
        "child's items are now rust:test_only"
    );
}

#[test]
fn pub_use_reexports_are_facts_and_private_uses_are_not() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Cargo.toml", "[package]\nname = \"app\"\n");
    write(
        root,
        "src/lib.rs",
        r"mod inner {
    pub struct Kept;
    pub fn shown() {}
    pub fn hidden() {}
}
mod bulk {
    pub fn via_glob() {}
}
pub use inner::Kept;
pub use inner::shown;
pub use bulk::*;
use inner::hidden;
",
    );
    let analysis = analyze(root);
    let reexports = rows(&analysis.facts, "rust:reexport");
    assert!(
        reexports.iter().any(|r| r == "app app::inner::Kept named"),
        "named type re-export: {reexports:?}"
    );
    assert!(
        reexports.iter().any(|r| r == "app app::inner::shown named"),
        "named fn re-export: {reexports:?}"
    );
    assert!(
        reexports.iter().any(|r| r == "app app::bulk glob"),
        "glob module re-export: {reexports:?}"
    );
    assert!(
        !reexports.iter().any(|r| r.contains("hidden")),
        "private use is not a re-export: {reexports:?}"
    );
}

#[test]
fn field_attributes_visibility_and_raw_ast_details_are_facts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Cargo.toml", "[package]\nname = \"app\"\n");
    let source = r#"#![deny(clippy::cast_possible_truncation)]

use std::collections::HashMap as MyMap;

#[derive(Debug)]
pub struct Config {
    #[serde(default)]
    pub retries: u32,
    #[debug("{:?}", url.as_str())]
    pub(crate) url: String,
    secret: String,
}

pub enum Msg {
    Data {
        #[serde(rename = "v")]
        x: u8,
    },
    Pair(#[serde(default)] u8),
}

pub fn handle(m: Msg, cfg: &Config) -> u8 {
    let _ = format!("hi {}", b"ok".len());
    let _ = cfg.retries;
    match m {
        Msg::Data { x } => x,
        Msg::Pair(v) => v,
    }
}
"#;
    write(root, "src/lib.rs", source);

    // Project-level field attributes and visibility (Issue #9 & #6)
    let facts = analyze(root).facts;
    let has = |relation: &str, row: &str| {
        let found = rows(&facts, relation);
        assert!(
            found.contains(&row.to_owned()),
            "no {relation}({row}) in {found:#?}"
        );
    };
    has("rust:field_attribute", "app::Config 0 serde");
    has("rust:field_attribute", "app::Config 1 debug");
    has("rust:field_attribute", "app::Msg::Data 0 serde");
    has("rust:field_attribute", "app::Msg::Pair 0 serde");
    has("rust:field_visibility", "app::Config 0 pub");
    has("rust:field_visibility", "app::Config 1 pub(crate)");
    has("rust:field_visibility", "app::Config 2 private");

    // Per-file raw_ast syntax facts (Issue #6)
    let syntax = semguard_lang_rust::syntax_facts("src/lib.rs", source);
    let node_texts: Vec<(String, String)> = syntax
        .get("rust:text")
        .iter()
        .filter_map(|trow| {
            let [FactValue::Int(id), FactValue::Str(text)] = trow.as_slice() else {
                return None;
            };
            let kind = syntax.get("rust:node").iter().find_map(|nrow| {
                let [FactValue::Int(nid), FactValue::Str(kind), ..] = nrow.as_slice() else {
                    return None;
                };
                (*nid == *id).then(|| kind.to_string())
            })?;
            Some((kind, text.to_string()))
        })
        .collect();
    let has_node_text = |kind: &str, text: &str| {
        assert!(
            node_texts.iter().any(|(k, t)| k == kind && t == text),
            "missing ({kind}, {text:?}) in {node_texts:#?}"
        );
    };
    has_node_text("Attribute", "#![deny(clippy::cast_possible_truncation)]");
    has_node_text("Attribute", "#[serde(default)]");
    has_node_text("Attribute", "#[debug(\"{:?}\", url.as_str())]");
    has_node_text("UseRename", "HashMap as MyMap");
    has_node_text("UseAlias", "MyMap");
    has_node_text("Field", "retries");
    has_node_text("Visibility", "pub");
    has_node_text("Visibility", "pub(crate)");
    has_node_text("ExprField", "retries");
    has_node_text("ExprLit", "\"hi {}\"");
    has_node_text("ExprLit", "b\"ok\"");
    has_node_text("PatStruct", "Msg::Data");
    has_node_text("PatTupleStruct", "Msg::Pair");
}
