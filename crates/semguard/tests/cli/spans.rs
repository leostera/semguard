//! Ranges come from the parser snapshot, never by searching the matched line.

use super::{json, semguard, write};
use serde_json::json;

const SOURCE: &str = "export function order() {\r\n  /* 🎬 */ cards.a.sort(); cards.b.sort();\r\n  cards\r\n    .c.sort();\r\n}\r\n";
const RULE: &str = "% Pass a comparator.\nts:expr(Target, _, call, sort, File, Line), !ts:argument(Target, 0, _)\n";

#[test]
fn spans_distinguish_neighbors_and_survive_cached_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", "{}");
    write(root, ".semguard/rules/sort.dl", RULE);
    write(root, "src/cards.ts", SOURCE);
    let check = || json(&semguard(root, home.path(), &["check", "--format", "json"]));
    let first = check();
    assert_eq!(first["counts"]["errors"], 3);
    let rows = first["violations"].as_array().unwrap();
    for (excerpt, start, end) in [
        ("cards.a.sort()", [2, 12], [2, 26]),
        ("cards.b.sort()", [2, 28], [2, 42]),
        ("cards…", [3, 3], [4, 14]),
    ] {
        let row = rows
            .iter()
            .find(|v| v["span"]["snippet"] == excerpt)
            .unwrap_or_else(|| panic!("{rows:?}"));
        assert_eq!(
            row["span"]["start"],
            json!({"line":start[0], "column":start[1]})
        );
        assert_eq!(row["span"]["end"], json!({"line":end[0], "column":end[1]}));
        assert_eq!(row["line"], start[0]);
    }
    let again = check();
    assert_eq!(again["files"]["computed"], 0);
    assert_eq!(again["violations"], first["violations"]);
    for args in [&["check"][..], &["check", "--format", "full"][..]] {
        let text = String::from_utf8(semguard(root, home.path(), args).stdout).unwrap();
        assert!(
            text.contains(
                "src/cards.ts:2:28-2:42  error[sort]\n  cards.b.sort()\n  Pass a comparator."
            ),
            "{text}"
        );
        assert!(!text.contains("~e") && !text.contains("Target:"), "{text}");
    }
    let github =
        String::from_utf8(semguard(root, home.path(), &["check", "--format", "github"]).stdout)
            .unwrap();
    assert!(
        github.contains("file=src/cards.ts,line=2,endLine=2,col=28,endColumn=42,title=sort"),
        "{github}"
    );
    assert!(
        github.contains("file=src/cards.ts,line=3,endLine=4,title=sort"),
        "{github}"
    );
    let baseline = semguard(root, home.path(), &["baseline"]);
    assert!(baseline.status.success());
    write(root, "src/cards.ts", &format!("\n{SOURCE}"));
    let moved = check();
    assert_eq!(moved["counts"]["baselined"], 3, "{moved}");
    assert_eq!(moved["counts"]["errors"], 0);
    assert_eq!(moved["violations"][0]["span"]["start"]["line"], 3);
}

#[test]
fn line_only_and_ambiguous_matches_dont_invent_columns() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", "{}");
    write(root, "src/cards.ts", "a.sort(); b.sort();\n");
    write(
        root,
        ".semguard/rules/by-line.dl",
        "found(File, Line) :- ts:expr(_, _, call, sort, File, Line).\nfound(File, Line)",
    );
    write(
        root,
        ".semguard/rules/by-pair.dl",
        "ts:expr(A, _, call, sort, File, Line), ts:expr(B, _, call, sort, File, Line), A != B",
    );
    let output = semguard(root, home.path(), &["check", "--format", "json"]);
    let report = json(&output);
    let full =
        String::from_utf8(semguard(root, home.path(), &["check", "--format", "full"]).stdout)
            .unwrap();
    assert!(
        full.contains("src/cards.ts:1  error[by-pair]") && !full.contains("~e"),
        "{full}"
    );
    assert_eq!(report["counts"]["errors"], 3, "{report}");
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v.get("span").is_none() && v["line"] == 1)
    );
}

#[test]
fn the_relation_distinguishes_a_binding_from_its_value_and_from_raw_nodes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(root, "package.json", "{}");
    write(
        root,
        "src/cards.ts",
        "export const ordered = () => cards.sort();\n",
    );
    for (rule, query) in [
        ("binding", "ts:binding(B, _, const, ordered, File, Line)"),
        ("function", "ts:function(F, _, arrow, File, Line)"),
        (
            "node",
            "ts:file(File), ts:node(N, \"CallExpression\", Line, _, _)",
        ),
    ] {
        write(root, &format!(".semguard/rules/{rule}.dl"), query);
    }
    let report = json(&semguard(root, home.path(), &["check", "--format", "json"]));
    assert_eq!(report["counts"]["errors"], 3, "{report}");
    let snippets: Vec<_> = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["span"]["snippet"].as_str().unwrap())
        .collect();
    assert_eq!(snippets, ["ordered", "() => cards.sort()", "cards.sort()"]);
}

#[test]
fn disjunctive_queries_and_typescript_pack_rules_report_source_spans() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(root, "package.json", "{}");
    write(
        root,
        "semguard.toml",
        "[rules]\npacks = [\"typescript\"]\nwarn = [\"typescript/no-explicit-any\", \"typescript/no-non-null-assertion\"]\n",
    );
    write(
        root,
        ".semguard/rules/disjunct.dl",
        "% No eval or debugger.\nts:expr(Call, _, call, eval, File, Line);\nts:statement(Stmt, _, debugger, File, Line)\n",
    );
    write(
        root,
        "src/app.ts",
        "export function run(a: any, b: any, xs?: string[]) {\n  eval(\"1\");\n  debugger;\n  return xs![0]!;\n}\n",
    );
    let report = json(&semguard(root, home.path(), &["check", "--format", "json"]));
    let rows = report["violations"].as_array().unwrap();

    let by_rule = |rule: &str| -> Vec<&str> {
        rows.iter()
            .filter(|v| v["rule"] == rule)
            .map(|v| {
                v["span"]["snippet"]
                    .as_str()
                    .unwrap_or_else(|| panic!("missing span for {rule}: {v}"))
            })
            .collect()
    };

    assert_eq!(by_rule("typescript/no-explicit-any"), ["any", "any"]);
    assert_eq!(
        by_rule("typescript/no-non-null-assertion"),
        ["xs!", "xs![0]!"]
    );
    assert_eq!(by_rule("disjunct"), ["eval(\"1\")", "debugger;"]);
}
