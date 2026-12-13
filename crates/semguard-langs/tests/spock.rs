//! Spock summaries and AST facts tested on real `.spock` specs.

#![cfg(feature = "spock")]
use semguard_graph::FactValue;
use semguard_lang::Frontend as _;
use semguard_langs::spock::Spock;

const SPEC: &str = r"// Mutual exclusion spec.
struct State {
    holder: Int,
}

impl State {
    fn init() -> Set<State> {
        { State { holder: 0 } }
    }

    action acquire(self) -> State {
        require self.holder == 0;
        State { holder: 1 }
    }

    fn ok(self) -> Bool {
        self.holder >= 0
    }
}

model small {
    init = State::init;
    next = State::acquire;
    invariants = [State::ok];
}
";

#[test]
fn summarizes_and_emits_spock_ast_facts() {
    let summary = Spock::summarize(SPEC);
    assert!(summary.error.is_none(), "{:?}", summary.error);
    assert!(
        summary.decls.iter().any(|d| d.name == "State"),
        "decls={:?}",
        summary.decls
    );
    assert!(
        summary.decls.iter().any(|d| d.name == "acquire"),
        "decls={:?}",
        summary.decls
    );
    assert!(
        summary.decls.iter().any(|d| d.name == "small"),
        "decls={:?}",
        summary.decls
    );
    let facts = semguard_lang::file_facts::<Spock>("mutex.spock", SPEC);
    let has_model = facts.get("spock:node").iter().any(|row| {
        row.iter()
            .any(|v| matches!(v, FactValue::Str(s) if s.as_ref() == "model_item"))
    });
    assert!(has_model, "expected model_item in spock:node");
}

#[test]
fn imports_keep_module_paths_and_aliases() {
    let source = "use consensus;\nuse lib::paxos as small;\nuse base::net::{Rpc, GoodRpc as G};\n";
    let summary = Spock::summarize(source);
    assert!(summary.error.is_none(), "{:?}", summary.error);
    assert_eq!(summary.imports.len(), 4);
    assert_eq!(summary.imports[0].path, ["consensus"]);
    assert_eq!(summary.imports[0].alias, None);
    assert_eq!(summary.imports[1].path, ["lib", "paxos"]);
    assert_eq!(summary.imports[1].alias.as_deref(), Some("small"));
    assert_eq!(summary.imports[1].line, 2);
    assert_eq!(summary.imports[2].path, ["base", "net", "Rpc"]);
    assert_eq!(summary.imports[2].alias, None);
    assert_eq!(summary.imports[3].path, ["base", "net", "GoodRpc"]);
    assert_eq!(summary.imports[3].alias.as_deref(), Some("G"));

    let facts = semguard_lang::file_facts::<Spock>("imports.spock", source);
    assert_eq!(
        facts
            .get("spock:parent")
            .iter()
            .filter(|row| {
                matches!(&row[2], FactValue::Str(field) if field.as_ref() == "module")
            })
            .count(),
        3
    );
    assert!(
        facts.get("spock:text").iter().any(|row| {
            matches!(&row[1], FactValue::Str(text) if text.as_ref() == "lib::paxos")
        })
    );
}

#[test]
fn choices_quantifiers_and_new_expressions_keep_nested_facts() {
    let source = r"fn steps() -> State {
    any {
        first(),
        any p: Proc { second(p), third(p) },
        any p: Proc { let q = prepare(p); fourth(q) },
    }
}
fn ok() -> Bool {
    all p: Proc { exists q: Proc { choose r: Proc { check(p, q, r) } } }
}
fn bounded() -> Bool {
    within(3) { eventually(done()) }
}
fn draw() -> State {
    random x in draws() { finish(x) }
}
fn mask() -> u8 { 255u8 }
";
    let summary = Spock::summarize(source);
    assert!(summary.error.is_none(), "{:?}", summary.error);
    for name in [
        "first",
        "second",
        "third",
        "prepare",
        "fourth",
        "check",
        "eventually",
        "done",
        "draws",
        "finish",
    ] {
        assert!(
            summary
                .refs
                .iter()
                .any(|reference| reference.path == [name]),
            "missing reference to {name}: {:?}",
            summary.refs
        );
    }

    let facts = semguard_lang::file_facts::<Spock>("expressions.spock", source);
    for kind in [
        "any_expr",
        "quant_all",
        "quant_exists",
        "quant_choose",
        "within_expr",
        "random_expr",
        "bitvec",
    ] {
        let nodes: Vec<_> = facts
            .get("spock:node")
            .iter()
            .filter(|row| matches!(&row[1], FactValue::Str(text) if text.as_ref() == kind))
            .collect();
        assert!(!nodes.is_empty(), "missing {kind}");
        for node in nodes {
            let children = facts
                .get("spock:parent")
                .iter()
                .filter(|row| row[1] == node[0])
                .count();
            assert_eq!(
                node[4],
                FactValue::Int(i64::try_from(children).unwrap()),
                "{kind}"
            );
        }
    }
}

#[test]
fn traits_model_type_bindings_and_v017_expressions_emit_facts() {
    let source = r#"trait Net<Msg> {
    action send(self, m: Msg) -> Self;
    fn pending(&self) -> Int;
}

struct Bag {
    count: Int,
}

impl Net<Int> for Bag {
    action send(self, m: Int) -> Self {
        Bag { count: self.count + m }
    }

    fn pending(&self) -> Int {
        self.count
    }
}

fn classify(x: Result<Int, String>) -> Result<Int, String> {
    let v = x?;
    let label = "ok";
    let ch = 'a';
    let ratio = 1.5;
    let res = Result::<Int, String>::Ok(v);
    match v {
        n if guard_ok(n) => Result::Ok(n),
        _ => res,
    }
}

model pinned {
    type Net<Int> = Bag;
    init = Bag::init;
}
"#;
    let summary = Spock::summarize(source);
    assert!(summary.error.is_none(), "{:?}", summary.error);
    for decl in ["Net", "send", "pending", "Bag", "classify", "pinned"] {
        assert!(
            summary.decls.iter().any(|d| d.name == decl),
            "missing decl {decl}: {:?}",
            summary.decls
        );
    }
    for name in ["Net", "Bag", "guard_ok"] {
        assert!(
            summary.refs.iter().any(|r| r.path == [name]),
            "missing ref {name}: {:?}",
            summary.refs
        );
    }

    let facts = semguard_lang::file_facts::<Spock>("v017.spock", source);
    for kind in [
        "trait_item",
        "impl_item",
        "model_type",
        "try_expr",
        "match_expr",
        "string",
        "char",
        "float",
        "generic_path",
    ] {
        let nodes: Vec<_> = facts
            .get("spock:node")
            .iter()
            .filter(|row| matches!(&row[1], FactValue::Str(text) if text.as_ref() == kind))
            .collect();
        assert!(!nodes.is_empty(), "missing {kind}");
        for node in nodes {
            let children = facts
                .get("spock:parent")
                .iter()
                .filter(|row| row[1] == node[0])
                .count();
            assert_eq!(
                node[4],
                FactValue::Int(i64::try_from(children).unwrap()),
                "{kind}"
            );
        }
    }
}

#[test]
fn malformed_input_retains_diagnostics_and_is_not_reusable() {
    let parsed = Spock::summarize_with_parsed("fn broken(");
    assert!(parsed.summary.error.is_some());
    assert!(
        parsed.summary.decls.is_empty(),
        "{:?}",
        parsed.summary.decls
    );
    assert!(!Spock::is_reusable(parsed.parsed.as_ref().unwrap()));
}
