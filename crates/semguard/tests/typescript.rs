//! TypeScript (RFD0004): a check over the fact database, kept up to date file by file,
//! answers what a check from nothing answers.

// The Rust project there isn't this test's.
#[allow(dead_code)]
mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::{json, write};

fn semguard(root: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args(["--root", root.to_str().unwrap()])
        .args(args)
        .env("SEMGUARD_HOME", home)
        .env("SEMGUARD_SERVER", "off")
        .output()
        .unwrap()
}

/// A TypeScript project whose `ui` and `data` directories import each other.
fn project() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", "{ \"name\": \"demo\" }\n");
    write(
        root,
        "src/ui/button.ts",
        "import { load } from '../data/load';\nexport function Button() { return load(); }\n",
    );
    write(
        root,
        "src/data/load.ts",
        "import { Button } from '../ui/button';\nexport function load() { return Button; }\n",
    );
    write(
        root,
        "src/main.ts",
        "import { Button } from './ui/button';\nimport { missing } from './nowhere';\nButton();\nmissing();\n",
    );
    write(
        root,
        ".semguard/rules/no-directory-cycles.dl",
        "% Directories must not depend on each other in a cycle.\nscc(Parent, Scc, _), scc_member(Scc, Dir), symbol(Dir, directory, _)\n",
    );
    write(
        root,
        ".semguard/rules/unresolved-imports.dl",
        "% Relative imports resolve.\nts:unresolved(File, Specifier)\n",
    );
    write(
        root,
        ".semguard/rules/no-calls-into-ui.dl",
        "% Only `ui` calls into `ui`.\nref(From, To, call, File, Line), within(To, \"src/ui\"), !within(From, \"src/ui\")\n",
    );
    tmp
}

/// The violations of a check, each as its rule and bindings, sorted.
fn violations(output: &Output) -> Vec<String> {
    let report = json(output);
    let mut found: Vec<String> = report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| format!("{} {}", v["rule"].as_str().unwrap(), v["bindings"]))
        .collect();
    found.sort();
    found
}

/// The project's violations from its fact database, and from nothing: they must agree.
fn checked(root: &Path, home: &Path) -> (Vec<String>, serde_json::Value) {
    let warm = semguard(root, home, &["check", "--format", "json"]);
    let cold = semguard(root, home, &["check", "--no-cache", "--format", "json"]);
    let found = violations(&warm);
    assert_eq!(
        found,
        violations(&cold),
        "the database answers what a check from nothing does"
    );
    (found, json(&warm))
}

fn rules(found: &[String]) -> Vec<&str> {
    let mut rules: Vec<&str> = found.iter().map(|v| v.split(' ').next().unwrap()).collect();
    rules.sort_unstable();
    rules
}

#[test]
fn the_database_follows_every_change() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let root = tmp.path();

    let (found, report) = checked(root, home.path());
    assert_eq!(
        rules(&found),
        // `load.ts` names `Button` but doesn't call it.
        [
            "no-calls-into-ui",
            "no-directory-cycles",
            "no-directory-cycles",
            "unresolved-imports"
        ],
        "{found:#?}"
    );
    // package.json is kept to see imports move, but isn't counted: as without the database.
    assert_eq!(report["files"]["computed"], 3, "three sources");
    assert_eq!(report["files"]["total"], 3);

    // Nothing changed: nothing is read again.
    let (_, report) = checked(root, home.path());
    assert_eq!(report["files"]["computed"], 0);

    // Breaking the cycle: one file extracted again.
    write(
        root,
        "src/data/load.ts",
        "export function load() { return 1; }\n",
    );
    let (found, report) = checked(root, home.path());
    assert_eq!(report["files"]["computed"], 1);
    assert!(
        !found.iter().any(|v| v.starts_with("no-directory-cycles")),
        "{found:#?}"
    );

    // The import that didn't resolve now does: `main.ts` is extracted again though it
    // didn't change.
    write(root, "src/nowhere.ts", "export function missing() {}\n");
    let (found, report) = checked(root, home.path());
    assert_eq!(report["files"]["computed"], 2, "the new file, and main.ts");
    assert_eq!(
        report["files"]["total"], 4,
        "main.ts counted once, as computed: {}",
        report["files"]
    );
    assert!(
        !found.iter().any(|v| v.starts_with("unresolved-imports")),
        "{found:#?}"
    );

    // A file removed is forgotten.
    std::fs::remove_file(root.join("src/ui/button.ts")).unwrap();
    let (found, _) = checked(root, home.path());
    assert!(
        !found.iter().any(|v| v.contains("src/ui/button.ts#")),
        "{found:#?}"
    );
}

#[test]
fn query_and_facts_read_the_database() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let output = semguard(
        tmp.path(),
        home.path(),
        &[
            "query",
            "--format",
            "json",
            "ts:import(\"src/main.ts\", Local, Target, _, _)",
        ],
    );
    let answers = json(&output);
    let mut targets: Vec<String> = answers
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["Target"].as_str().unwrap().to_owned())
        .collect();
    targets.sort();
    assert_eq!(targets, ["./nowhere", "src/ui/button.ts"]);

    let output = semguard(tmp.path(), home.path(), &["facts", "ts:export"]);
    let facts = String::from_utf8_lossy(&output.stdout);
    assert!(
        facts.contains("ts:export(\"src/data/load.ts\", \"load\", \"src/data/load.ts#load\")."),
        "{facts}"
    );
}

#[test]
fn a_rule_that_reads_syntax_checks_each_file_and_keeps_what_it_finds() {
    let tmp = project();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    let (_, report) = checked(root, home.path());
    let files = report["files"]["computed"].as_u64().unwrap();

    write(
        root,
        ".semguard/rules/no-calls.dl",
        "% No calls.\nts:expr(_, _, call, Text, File, Line)\n",
    );
    let (found, report) = checked(root, home.path());
    let calls = |found: &[String]| found.iter().filter(|v| v.starts_with("no-calls ")).count();
    assert_eq!(calls(&found), 3, "Button(), load(), missing(): {found:?}");
    assert_eq!(
        report["files"]["computed"], 0,
        "checked, not extracted again: {report}"
    );

    // What the rule found is kept: from the database, a check finds it again, and
    // nothing's checked again.
    let (again, report) = checked(root, home.path());
    assert_eq!(again, found);
    assert_eq!(report["files"]["computed"], 0);
    assert!(
        report["rules_ms"]["files.no-calls"].as_f64().unwrap() < 1.0,
        "{report}"
    );

    // A changed file is checked again, alone.
    write(
        root,
        "src/main.ts",
        "import { Button } from './ui/button';\nButton();\n",
    );
    let (found, report) = checked(root, home.path());
    assert_eq!(calls(&found), 2, "missing() is gone: {found:?}");
    assert_eq!(report["files"]["computed"], 1, "{report}");

    // Without the rule, what it found is forgotten.
    std::fs::remove_file(root.join(".semguard/rules/no-calls.dl")).unwrap();
    let (found, report) = checked(root, home.path());
    assert_eq!(calls(&found), 0, "{found:?}");
    assert_eq!(report["files"]["computed"], 0, "{report}");
    assert!(files > 0);
}

#[test]
fn human_output_shows_each_finding_once_from_changed_and_cached_files() {
    let tmp = project();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(
        root,
        ".semguard/rules/no-calls.dl",
        "% No calls.\nts:expr(_, _, call, Text, File, Line)\n",
    );

    let assert_calls = |flags: &[&str], count| {
        let mut args = vec!["check"];
        args.extend_from_slice(flags);
        let output = semguard(root, home.path(), &args);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(text.matches("error[no-calls]:").count(), count, "{text}");
    };
    assert_calls(&["--no-cache"], 3);
    assert_calls(&[], 3);
    assert_calls(&[], 3);
    write(root, "src/main.ts", "export function run() {}\n");
    assert_calls(&[], 1);
}

#[test]
fn a_file_s_syntax_is_never_kept_but_can_be_asked_for() {
    let tmp = project();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(
        root,
        ".semguard/rules/no-calls.dl",
        "% No calls.\nts:expr(_, _, call, Text, File, Line)\n",
    );
    checked(root, home.path());

    let facts = semguard(root, home.path(), &["facts"]);
    let facts = String::from_utf8_lossy(&facts.stdout);
    assert!(facts.contains("ts:import("), "{facts}");
    assert!(
        !facts.contains("ts:expr("),
        "a file's syntax isn't kept: {facts}"
    );
    let asked = semguard(root, home.path(), &["facts", "ts:expr"]);
    assert!(!asked.status.success());
    assert!(
        String::from_utf8_lossy(&asked.stderr).contains("--file"),
        "{asked:?}"
    );

    let one = semguard(
        root,
        home.path(),
        &["facts", "--file", "src/main.ts", "ts:expr"],
    );
    assert!(one.status.success(), "{one:?}");
    let one = String::from_utf8_lossy(&one.stdout);
    assert_eq!(
        one.lines().filter(|l| l.contains("call")).count(),
        2,
        "{one}"
    );
    assert!(one.lines().all(|l| l.starts_with("ts:expr(")), "{one}");

    // A query that reads syntax is answered file by file.
    let query = semguard(
        root,
        home.path(),
        &[
            "query",
            "--format",
            "json",
            "ts:expr(_, _, call, Text, File, _)",
        ],
    );
    assert!(query.status.success(), "{query:?}");
    let answers = json(&query);
    assert_eq!(answers.as_array().unwrap().len(), 3, "{answers}");
}

#[test]
fn a_rule_reads_one_file_or_the_project_not_both() {
    let tmp = project();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(
        root,
        ".semguard/rules/called-often.dl",
        "% Calls to what's used a lot.\nts:expr(_, _, call, Text, File, _), fan_in(File, N), N > 10\n",
    );
    let output = semguard(root, home.path(), &["check"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("fan_in"), "{stderr}");
}

/// A project of Python and TypeScript: the rules read Python's facts in memory and
/// TypeScript's in the database, together, whichever holds more of them.
#[test]
fn a_rule_reads_the_facts_in_memory_and_the_database_together() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", "{ \"name\": \"demo\" }\n");
    write(
        root,
        "web/app.ts",
        "export function start() { return 1; }\n",
    );
    write(root, "pyproject.toml", "[project]\nname = \"demo\"\n");
    for module in ["one", "two", "three"] {
        write(
            root,
            &format!("demo/{module}.py"),
            "def a():\n    return 1\n\ndef b():\n    return a()\n\nclass C:\n    def d(self):\n        return b()\n",
        );
    }
    write(
        root,
        ".semguard/rules/functions.dl",
        "% Every function, wherever it's defined.\nsymbol(S, function, _), defined_at(S, File, Line)\n",
    );
    let home = tempfile::tempdir().unwrap();
    let (found, _) = checked(root, home.path());
    let files: std::collections::BTreeSet<&str> = found
        .iter()
        .filter_map(|v| v.split("\"File\":\"").nth(1)?.split('"').next())
        .collect();
    assert_eq!(
        files.into_iter().collect::<Vec<_>>(),
        ["demo/one.py", "demo/three.py", "demo/two.py", "web/app.ts"],
        "{found:#?}"
    );
}

#[test]
fn vue_single_file_components_are_discovered_and_checked() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(root, "package.json", "{ \"name\": \"vue-demo\" }\n");
    write(
        root,
        "src/Badge.vue",
        "<template><span class=\"badge\"><slot /></span></template>\n",
    );
    write(
        root,
        "src/App.vue",
        "<template>\n\
         \x20 <Badge @click=\"run\">Hello</Badge>\n\
         </template>\n\
         <script setup lang=\"ts\">\n\
         import Badge from './Badge.vue';\n\
         const run = () => { debugger; };\n\
         </script>\n",
    );
    write(
        root,
        "semguard.toml",
        "[rules]\npacks = [\"typescript\"]\ndeny = [\"typescript/no-debugger\"]\n",
    );
    write(
        root,
        ".semguard/rules/no-click.dl",
        "% No inline @click handlers in Vue templates.\n\
         ts:file(File), vue:node(Id, \"directive_value\", Line, _, _), vue:text(Id, \"click\")\n",
    );

    let out = semguard(root, home.path(), &["check", "--format", "json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let report = json(&out);
    let violations = report["violations"].as_array().unwrap();
    let has_debugger = violations.iter().any(|v| {
        v["rule"] == "typescript/no-debugger"
            && v["file"] == "src/App.vue"
            && v["line"] == 6
            && v["span"]["snippet"] == "debugger;"
    });
    let has_click = violations.iter().any(|v| {
        v["rule"] == "no-click"
            && v["file"] == "src/App.vue"
            && v["line"] == 2
            && v["span"]["snippet"] == "click"
    });
    assert!(has_debugger, "missing debugger violation: {report}");
    assert!(has_click, "missing vue template violation: {report}");

    // Project-level vue:tag and ts:import resolution to .vue files work in queries.
    let q = semguard(
        root,
        home.path(),
        &[
            "query",
            "--format",
            "json",
            "ts:import(File, _, Target, _, _), vue:tag(File, \"Badge\", _)",
        ],
    );
    assert!(q.status.success(), "{q:?}");
    let rows = json(&q);
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .any(|r| r["File"] == "src/App.vue" && r["Target"] == "src/Badge.vue"),
        "{rows}"
    );
}

#[test]
fn astro_components_extract_frontmatter_and_scripts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(root, "package.json", "{ \"name\": \"astro-demo\" }\n");
    write(
        root,
        "src/lib/data.ts",
        "export function load(): string { return 'ok'; }\n",
    );
    write(
        root,
        "src/components/Card.astro",
        "---\n\
         const title: string = 'card';\n\
         ---\n\
         <div>{title}</div>\n",
    );
    write(
        root,
        "src/pages/index.astro",
        "---\n\
         import Card from '../components/Card.astro';\n\
         import { load } from '../lib/data';\n\
         const value = load();\n\
         debugger;\n\
         ---\n\
         <Card />\n\
         <script>\n\
           const client = 1;\n\
           debugger;\n\
         </script>\n\
         <script is:inline>\n\
           window.__boot = true;\n\
         </script>\n",
    );
    write(
        root,
        "semguard.toml",
        "[rules]\npacks = [\"typescript\"]\ndeny = [\"typescript/no-debugger\"]\n",
    );
    write(
        root,
        ".semguard/rules/no-inline-astro-script.dl",
        "% Disallow inline Astro scripts.\n\
         astro:script(File, \"inline\", Line, _)\n",
    );

    let out = semguard(root, home.path(), &["check", "--format", "json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let report = json(&out);
    let violations = report["violations"].as_array().unwrap();
    let debugger_lines: Vec<u64> = violations
        .iter()
        .filter(|v| v["rule"] == "typescript/no-debugger" && v["file"] == "src/pages/index.astro")
        .map(|v| v["line"].as_u64().unwrap())
        .collect();
    assert_eq!(
        debugger_lines,
        vec![5, 10],
        "expected frontmatter (5) and client script (10) debugger violations: {report}"
    );
    assert!(
        violations.iter().any(|v| {
            v["rule"] == "no-inline-astro-script"
                && v["file"] == "src/pages/index.astro"
                && v["line"] == 12
        }),
        "missing astro:script inline violation: {report}"
    );

    let q = semguard(
        root,
        home.path(),
        &[
            "query",
            "--format",
            "json",
            "ts:import(File, _, Target, _, _)",
        ],
    );
    assert!(q.status.success(), "{q:?}");
    let rows = json(&q);
    let arr = rows.as_array().unwrap();
    assert!(
        arr.iter().any(|r| {
            r["File"] == "src/pages/index.astro" && r["Target"] == "src/components/Card.astro"
        }),
        "expected .astro -> .astro import: {rows}"
    );
    assert!(
        arr.iter().any(|r| {
            r["File"] == "src/pages/index.astro" && r["Target"] == "src/lib/data.ts"
        }),
        "expected .astro -> .ts import: {rows}"
    );
}
