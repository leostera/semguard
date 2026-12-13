//! `semguard` on a small project that breaks its rules, checked in its own process.

mod common;
#[path = "cli/never_ignore.rs"]
mod never_ignore;
#[path = "cli/spans.rs"]
mod spans;
#[path = "cli/warnings.rs"]
mod warnings;

use std::path::Path;
use std::process::{Command, Output};

use common::{json, project, write};

/// `semguard` with `args`, checking in its own process: a test leaves no server running.
fn semguard(root: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args(["--root", root.to_str().unwrap()])
        .args(args)
        .env("SEMGUARD_HOME", home)
        .env("SEMGUARD_SERVER", "off")
        .output()
        .unwrap()
}

#[test]
fn rust_targets_and_declared_modules_respect_gitignore() {
    let tmp = project();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(
        root,
        "src/bin/tool.rs",
        "fn main() { let _ = std::env::var(\"X\"); }",
    );
    write(root, ".gitignore", "src/*.rs\nsrc/bin/\n");
    write(root, "src/.gitignore", "!lib.rs\n");
    let check = || json(&semguard(root, home.path(), &["check", "--format", "json"]));
    let report = check();
    assert_eq!(report["counts"]["warnings"], 1, "{report}");
    assert_eq!(report["counts"]["errors"], 0, "{report}");
    write(root, ".gitignore", "");
    let report = check();
    assert_eq!(report["counts"]["warnings"], 2, "{report}");
    assert_eq!(report["counts"]["errors"], 2, "{report}");
}

#[test]
fn a_cycle_fails_the_check_and_a_warning_does_not() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let output = semguard(tmp.path(), home.path(), &["check", "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json(&output);
    assert_eq!(report["passed"], false);
    assert_eq!(report["counts"]["errors"], 2);
    assert_eq!(report["counts"]["warnings"], 1);
    let violations = report["violations"].as_array().unwrap();
    let modules: Vec<&str> = violations
        .iter()
        .filter(|v| v["rule"] == "no-module-cycles")
        .map(|v| v["bindings"]["Module"].as_str().unwrap())
        .collect();
    assert_eq!(modules, ["demo::a", "demo::b"]);
    let env = violations
        .iter()
        .find(|v| v["rule"] == "env-chokepoint")
        .unwrap();
    assert_eq!(env["severity"], "warning");
    assert_eq!(env["file"], "src/lib.rs");
    assert_eq!(env["line"], 6);
    assert_eq!(env["bindings"]["From"], "demo::port");
    let names: Vec<&String> = env["bindings"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["From", "To", "File", "Line"], "in the rule's order");
    let rules: Vec<&str> = report["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rule| rule["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        rules,
        [
            ".semguard/rules/env-chokepoint.dl",
            ".semguard/rules/no-module-cycles.dl"
        ]
    );
}

#[test]
fn a_second_check_reuses_every_file() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let first = json(&semguard(
        tmp.path(),
        home.path(),
        &["check", "--format", "json"],
    ));
    assert_eq!(first["files"]["computed"], 4);
    let second = json(&semguard(
        tmp.path(),
        home.path(),
        &["check", "--format", "json"],
    ));
    assert_eq!(second["files"]["computed"], 0);
    assert_eq!(second["files"]["total"], 4);
    assert_eq!(second["violations"], first["violations"]);
}

#[test]
fn on_github_each_violation_is_an_annotation_and_the_job_has_a_summary() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let summary = home.path().join("summary.md");
    let output = Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args(["--root", tmp.path().to_str().unwrap()])
        .args(["check", "--format", "github"])
        .env("SEMGUARD_HOME", home.path())
        .env("SEMGUARD_SERVER", "off")
        .env("GITHUB_STEP_SUMMARY", &summary)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains(
            "::error file=src/a.rs,line=1,title=no-module-cycles::Modules must not depend on each other in a cycle.%0A"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "::warning file=src/lib.rs,line=6,title=env-chokepoint::Only `config` reads the environment.%0AFrom: demo::port, To: std::env::var\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("\n3 violations (2 errors, 1 warning) from 2 rules, in "),
        "{text}"
    );
    assert!(!text.contains("  --> "), "no compiler-style report: {text}");
    let summary = std::fs::read_to_string(summary).unwrap();
    assert!(
        summary.starts_with("### semguard\n\n3 violations"),
        "{summary}"
    );
    assert!(
        summary.contains("| ⚠️ | `env-chokepoint` | `src/lib.rs:6` | Only `config` reads the environment.<br>From: demo::port, To: std::env::var |"),
        "{summary}"
    );
}

#[test]
fn the_human_report_reads_like_a_compiler() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let output = semguard(tmp.path(), home.path(), &["check"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains('\x1b'), "{text}");
    assert!(text.contains("src/a.rs:1  error[no-module-cycles]: Modules must not depend on each other in a cycle.\n"), "{text}");
    assert!(
        text.contains(
            "src/lib.rs\n  warning[env-chokepoint]\n  Only `config` reads the environment.\n\n    6\n"
        ),
        "{text}"
    );
    assert!(
        !text.contains("From:") && !text.contains("Module:"),
        "{text}"
    );
    assert!(
        text.contains("\n3 violations (2 errors, 1 warning) from 2 rules, in "),
        "{text}"
    );
}

#[test]
fn a_broken_rule_is_an_error_that_says_where() {
    let tmp = project();
    write(
        tmp.path(),
        ".semguard/rules/typo.dl",
        "% Typo.\nrefs(A, B, _, _, _)\n",
    );
    let home = tempfile::tempdir().unwrap();
    let output = semguard(tmp.path(), home.path(), &["check"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr
            .contains(".semguard/rules/typo.dl: there is no relation `refs` (did you mean `ref`?)"),
        "{stderr}"
    );
}

#[test]
fn a_query_answers_with_bindings() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let output = semguard(
        tmp.path(),
        home.path(),
        &[
            "query",
            "--format",
            "json",
            "dep(\"demo\", A, B), symbol(A, module, _)",
        ],
    );
    assert!(output.status.success());
    let answers = json(&output);
    assert_eq!(
        answers,
        serde_json::json!([{"A": "demo::a", "B": "demo::b"}, {"A": "demo::b", "B": "demo::a"}])
    );
}

#[test]
fn facts_has_every_core_relation_though_a_check_derives_only_those_its_rules_read() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    // The rules read `ref` and `scc`, not `dep` or `fan_in`.
    let check = semguard(tmp.path(), home.path(), &["check", "--format", "json"]);
    assert_eq!(
        json(&check)["violations"].as_array().unwrap().len(),
        3,
        "{check:?}"
    );
    let output = semguard(tmp.path(), home.path(), &["facts", "dep", "fan_in"]);
    assert!(output.status.success(), "{output:?}");
    let facts = String::from_utf8_lossy(&output.stdout);
    assert!(
        facts.contains("dep(\"demo\", \"demo::a\", \"demo::b\")."),
        "{facts}"
    );
    assert!(facts.contains("fan_in(\"demo::b::g\", 1)."), "{facts}");
}

/// The violations of `rule` a check of `root` finds, as `file:line`, with the cache and
/// checked to be what a check without it finds.
fn found(root: &Path, home: &Path, rule: &str) -> Vec<String> {
    let of = |output: &Output| {
        let mut found: Vec<String> = json(output)["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["rule"] == rule)
            .map(|v| format!("{}:{}", v["file"].as_str().unwrap(), v["line"]))
            .collect();
        found.sort();
        found
    };
    let cached = of(&semguard(root, home, &["check", "--format", "json"]));
    let fresh = of(&semguard(
        root,
        home,
        &["check", "--no-cache", "--format", "json"],
    ));
    assert_eq!(cached, fresh);
    cached
}

#[test]
fn a_rule_that_reads_rusts_comments_checks_each_file_and_keeps_what_it_finds() {
    let tmp = project();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(
        root,
        ".semguard/rules/no-todo.dl",
        "% No TODOs.\nrust:comment(_, _, Text, File, Line), startsWith(Text, \"TODO\")\n",
    );
    write(
        root,
        "src/a.rs",
        "// TODO: split\npub fn f() {\n    crate::b::g();\n}\n",
    );
    assert_eq!(found(root, home.path(), "no-todo"), ["src/a.rs:1"]);
    assert_eq!(found(root, home.path(), "no-todo"), ["src/a.rs:1"]);

    write(
        root,
        "src/b.rs",
        "pub fn g() {\n    // TODO: b\n    crate::a::f();\n}\n",
    );
    assert_eq!(
        found(root, home.path(), "no-todo"),
        ["src/a.rs:1", "src/b.rs:2"]
    );
    write(root, "src/a.rs", "pub fn f() {\n    crate::b::g();\n}\n");
    assert_eq!(found(root, home.path(), "no-todo"), ["src/b.rs:2"]);

    let query = semguard(
        root,
        home.path(),
        &[
            "query",
            "--format",
            "json",
            "rust:comment(_, _, T, F, _), startsWith(T, \"TODO\")",
        ],
    );
    assert!(query.status.success(), "{query:?}");
    assert_eq!(
        json(&query),
        serde_json::json!([{"T": "TODO: b", "F": "src/b.rs"}])
    );

    let facts = semguard(
        root,
        home.path(),
        &["facts", "--file", "src/b.rs", "rust:comment"],
    );
    let facts = String::from_utf8_lossy(&facts.stdout);
    assert!(
        facts.contains("rust:comment(\"src/b.rs~c0\", \"line\", \"TODO: b\", \"src/b.rs\", 2)."),
        "{facts}"
    );
    let asked = semguard(root, home.path(), &["facts", "rust:comment"]);
    assert!(!asked.status.success());
    assert!(
        String::from_utf8_lossy(&asked.stderr).contains("--file"),
        "{asked:?}"
    );
}

#[test]
fn inline_suppressions_honor_rule_reason_policy() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write(root, "semguard.toml", "[rules]\npacks = [\"rust\"]\n");
    write(
        root,
        ".semguard/rules/env-chokepoint.dl",
        "% Only config reads env.\n%\n% semguard-ignore: reason\nref(From, To, _, File, Line), startsWith(To, \"std::env::\")\n",
    );
    // Bare ignore works for rust/no-unwrap, but is rejected for env-chokepoint (needs reason).
    write(
        root,
        "src/lib.rs",
        "pub fn run(x: Option<i64>) -> i64 {\n    // semguard: -env-chokepoint\n    let _k = std::env::var(\"K\");\n    // semguard: -rust/no-unwrap\n    x.unwrap()\n}\n",
    );

    let out = semguard(root, home.path(), &["check"]);
    assert!(!out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("error[env-chokepoint]"), "{stdout}");
    assert!(
        stdout.contains("`env-chokepoint` requires a reason to be ignored"),
        "{stdout}"
    );
    assert!(!stdout.contains("rust/no-unwrap"), "{stdout}");

    // Adding a reason suppresses env-chokepoint cleanly.
    write(
        root,
        "src/lib.rs",
        "pub fn run(x: Option<i64>) -> i64 {\n    // semguard: -env-chokepoint -- cli bootstrap\n    let _k = std::env::var(\"K\");\n    // semguard: -rust/no-unwrap\n    x.unwrap()\n}\n",
    );
    let out = semguard(root, home.path(), &["check"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("No violations"), "{stdout}");

    // File-level suppression hides every occurrence of that rule in the file.
    write(
        root,
        "src/lib.rs",
        "// semguard-file: -rust/no-unwrap -- generated test helper\npub fn a(x: Option<i64>) -> i64 { x.unwrap() }\npub fn b(x: Option<i64>) -> i64 { x.unwrap() }\n",
    );
    let out = semguard(root, home.path(), &["check"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("rust/no-unwrap"), "{stdout}");
}

#[test]
fn check_without_config_runs_all_packs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();

    // Loose scripts with no semguard.toml, no .semguard/, and no language manifests.
    write(
        root,
        "script.py",
        "def bad(x=[]):\n    try:\n        eval(x)\n    except:\n        pass\n",
    );
    write(
        root,
        "app.ts",
        "export function f(x: any) {\n  console.log(x);\n}\n",
    );
    write(root, "query.sql", "DELETE FROM users;\n");

    let out = semguard(root, home.path(), &["check"]);
    assert!(!out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("python/no-eval"), "{stdout}");
    assert!(stdout.contains("python/no-bare-except"), "{stdout}");
    assert!(stdout.contains("typescript/no-explicit-any"), "{stdout}");
    assert!(stdout.contains("sql/no-delete-without-where"), "{stdout}");
}

#[test]
fn init_detects_nested_manifests_and_warns_when_none_found() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();

    write(root, ".gitignore", "ignored/\n");
    write(root, "app/web/package.json", "{}\n");
    write(
        root,
        "app/backend/pyproject.toml",
        "[project]\nname = \"api\"\n",
    );
    write(root, "supabase/migrations/001.sql", "SELECT 1;\n");
    write(root, "specs/check.spock", "spec s {}\n");
    write(root, "ignored/Cargo.toml", "[package]\nname = \"skip\"\n");

    let out = semguard(root, home.path(), &["init"]);
    assert!(out.status.success(), "{out:?}");
    let toml = std::fs::read_to_string(root.join("semguard.toml")).unwrap();
    for pack in ["typescript", "python", "sql", "spock", "structure"] {
        assert!(
            toml.contains(&format!("\"{pack}\"")),
            "missing {pack}: {toml}"
        );
    }
    assert!(
        !toml.contains("\"rust\""),
        "gitignored dir should not be detected: {toml}"
    );

    // An empty directory writes `structure` only and warns loudly on init and 0-file check.
    let empty = tempfile::tempdir().unwrap();
    let init = semguard(empty.path(), home.path(), &["init"]);
    assert!(init.status.success(), "{init:?}");
    let stderr = String::from_utf8_lossy(&init.stderr);
    assert!(stderr.contains("no language manifests found"), "{stderr}");

    let check = semguard(empty.path(), home.path(), &["check"]);
    assert!(check.status.success(), "{check:?}");
    let stdout = String::from_utf8_lossy(&check.stdout);
    assert!(stdout.contains("0 files were indexed"), "{stdout}");
}

#[test]
fn files_include_shebang_scripts_and_rust_build_rs_are_discovered() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();

    write(
        root,
        "semguard.toml",
        "[files]\ninclude = [\".config/**\", \".agents/hooks/*.sh\"]\n[rules]\npacks = [\"rust\", \"bash\", \"toml\"]\n",
    );
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write(root, "src/lib.rs", "pub fn ok() {}\n");
    write(
        root,
        "build.rs",
        "fn main() { println!(\"cargo:rerun-if-changed=build.rs\"); }\n",
    );
    write(root, ".config/tool.toml", "[tool]\nname = \"demo\"\n");
    write(root, ".hidden/secret.toml", "[secret]\nkey = \"nope\"\n");
    write(
        root,
        ".agents/hooks/check.sh",
        "#!/usr/bin/env bash\necho ok\n",
    );
    write(
        root,
        "scripts/hooks/pre-commit",
        "#!/usr/bin/env bash\necho pre-commit\n",
    );

    let bash_q = semguard(
        root,
        home.path(),
        &["query", "--format", "json", "bash:file(F)"],
    );
    assert!(bash_q.status.success(), "{bash_q:?}");
    let bash_files: Vec<String> = json(&bash_q)
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["F"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        bash_files.contains(&"scripts/hooks/pre-commit".to_owned()),
        "{bash_files:?}"
    );
    assert!(
        bash_files.contains(&".agents/hooks/check.sh".to_owned()),
        "{bash_files:?}"
    );

    let toml_q = semguard(
        root,
        home.path(),
        &["query", "--format", "json", "toml:file(F)"],
    );
    assert!(toml_q.status.success(), "{toml_q:?}");
    let toml_files: Vec<String> = json(&toml_q)
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["F"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        toml_files.contains(&".config/tool.toml".to_owned()),
        "{toml_files:?}"
    );
    assert!(
        !toml_files.contains(&".hidden/secret.toml".to_owned()),
        "{toml_files:?}"
    );

    let rust_q = semguard(
        root,
        home.path(),
        &["query", "--format", "json", "rust:crate(C, P, K)"],
    );
    assert!(rust_q.status.success(), "{rust_q:?}");
    let crates = json(&rust_q);
    assert!(
        crates
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["C"] == "build:app" && row["P"] == "app" && row["K"] == "build"),
        "{crates}"
    );
}

#[test]
fn inline_ignore_default_and_per_rule_overrides_apply_to_pack_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", "{}\n");
    write(
        root,
        "src/app.ts",
        "// semguard: -typescript/no-debugger\n\
         export function a() { debugger; }\n\
         // semguard: -typescript/no-explicit-any -- external sdk\n\
         export function b(x: any) { return x; }\n",
    );

    // 1. Project-wide `inline_ignore = "reason"` rejects bare suppression on pack rules
    //    while allowing suppressions with a reason.
    write(
        root,
        "semguard.toml",
        "[rules]\npacks = [\"typescript\"]\ninline_ignore = \"reason\"\n\
         deny = [\"typescript/no-debugger\", \"typescript/no-explicit-any\"]\n",
    );
    let reason = semguard(root, home.path(), &["check", "--format", "json"]);
    assert_eq!(reason.status.code(), Some(1));
    let report = json(&reason);
    let violations = report["violations"].as_array().unwrap();
    assert_eq!(violations.len(), 1, "{report}");
    assert_eq!(violations[0]["rule"], "typescript/no-debugger");
    assert!(
        violations[0]["note"]
            .as_str()
            .unwrap()
            .contains("requires a reason"),
        "{report}"
    );

    // 2. Project-wide `inline_ignore = "forbid"` (alias for `never`) blocks even reasoned
    //    suppressions, unless `[rules.ignore]` overrides a specific rule.
    write(
        root,
        "semguard.toml",
        "[rules]\npacks = [\"typescript\"]\ninline_ignore = \"forbid\"\n\
         deny = [\"typescript/no-debugger\", \"typescript/no-explicit-any\"]\n\
         [rules.ignore]\n\"typescript/no-explicit-any\" = \"reason\"\n",
    );
    let forbid = semguard(root, home.path(), &["check", "--format", "json"]);
    assert_eq!(forbid.status.code(), Some(1));
    let report = json(&forbid);
    let violations = report["violations"].as_array().unwrap();
    assert_eq!(violations.len(), 1, "{report}");
    assert_eq!(violations[0]["rule"], "typescript/no-debugger");
    assert!(
        violations[0]["note"]
            .as_str()
            .unwrap()
            .contains("cannot be ignored"),
        "{report}"
    );
}

#[test]
fn check_format_sarif_emits_sarif_2_1_0_and_honors_baseline() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", "{}\n");
    write(
        root,
        "semguard.toml",
        "[rules]\npacks = [\"typescript\"]\ndeny = [\"typescript/no-debugger\"]\n",
    );
    write(
        root,
        "src/app.ts",
        "export function run() {\n  debugger;\n}\n",
    );

    let out = semguard(root, home.path(), &["check", "--format", "sarif"]);
    assert_eq!(out.status.code(), Some(1));
    let log = json(&out);
    assert_eq!(log["version"], "2.1.0");
    assert_eq!(
        log["$schema"],
        "https://json.schemastore.org/sarif-2.1.0.json"
    );
    let run = &log["runs"][0];
    assert_eq!(run["tool"]["driver"]["name"], "semguard");
    let rules = run["tool"]["driver"]["rules"].as_array().unwrap();
    assert!(
        rules.iter().any(|r| r["id"] == "typescript/no-debugger"),
        "{log}"
    );
    let results = run["results"].as_array().unwrap();
    let dbg = results
        .iter()
        .find(|r| r["ruleId"] == "typescript/no-debugger")
        .expect("expected typescript/no-debugger SARIF result");
    assert_eq!(dbg["level"], "error");
    assert_eq!(
        dbg["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "src/app.ts"
    );
    assert_eq!(
        dbg["locations"][0]["physicalLocation"]["region"]["startLine"],
        2
    );
    assert_eq!(
        dbg["locations"][0]["physicalLocation"]["region"]["startColumn"],
        3
    );
    assert_eq!(
        dbg["locations"][0]["physicalLocation"]["region"]["snippet"]["text"],
        "debugger;"
    );
    assert!(
        dbg["partialFingerprints"]["semguard/v1"]
            .as_str()
            .is_some_and(|fp| !fp.is_empty()),
        "{dbg}"
    );

    // Baselining silences existing violations from SARIF results and returns exit 0.
    let base = semguard(root, home.path(), &["baseline"]);
    assert_eq!(base.status.code(), Some(0));
    let clean = semguard(root, home.path(), &["check", "--format", "sarif"]);
    assert_eq!(clean.status.code(), Some(0));
    let clean_log = json(&clean);
    assert_eq!(
        clean_log["runs"][0]["results"].as_array().unwrap().len(),
        0,
        "{clean_log}"
    );
}
