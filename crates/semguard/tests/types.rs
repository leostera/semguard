#![cfg(unix)]
//! Type facts: a rule naming `rust:method_target` runs rust-analyzer, and tells apart calls
//! of methods with the same name. Here rust-analyzer is a script that serves an index
//! written for the project, and counts its runs.

mod common;

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use common::{json, project, write};
use protobuf::Message;
use scip::types::{Document, Index, Occurrence, SymbolRole};

const LIB: &str = "\
pub struct Store;

impl Store {
    pub fn execute(&self) {}
}

pub struct Log;

impl Log {
    pub fn execute(&self) {}
}

pub fn run(store: &Store, log: &Log) {
    store.execute();
    log.execute();
}
";

/// A project where `run` calls two methods named `execute`, and a rule that only one of
/// them may be called outside `demo::store`.
fn typed() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    );
    write(root, "src/lib.rs", LIB);
    write(
        root,
        ".semguard/rules/store.dl",
        "% Only `store` executes.\nrust:method_target(From, \"demo::Store::execute\", File, Line), !within(From, \"demo::store\")\n",
    );
    tmp
}

/// What `rust-analyzer scip` writes for [`LIB`].
fn index() -> Vec<u8> {
    let occurrence = |line: i32, column: i32, symbol: &str, definition: bool| {
        let mut occurrence = Occurrence::new();
        occurrence.range = vec![line - 1, column, column + 7];
        occurrence.symbol = format!("rust-analyzer cargo demo 0.1.0 {symbol}");
        if definition {
            occurrence.symbol_roles = SymbolRole::Definition as i32;
        }
        occurrence
    };
    let mut document = Document::new();
    "src/lib.rs".clone_into(&mut document.relative_path);
    document.occurrences = vec![
        occurrence(4, 11, "impl#[Store]execute().", true),
        occurrence(10, 11, "impl#[Log]execute().", true),
        occurrence(14, 10, "impl#[Store]execute().", false),
        occurrence(15, 8, "impl#[Log]execute().", false),
        // `again`'s, once the project has it.
        occurrence(19, 10, "impl#[Store]execute().", false),
    ];
    let mut index = Index::new();
    index.documents.push(document);
    index.write_to_bytes().unwrap()
}

/// A rust-analyzer that writes `index` where it's asked to (`scip ROOT --output PATH`),
/// writes `stderr` and exits with `status`, and counts its runs in `runs`.
struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new(status: u8, stderr: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.scip"), index()).unwrap();
        let script = format!(
            "#!/bin/sh\necho run >> '{dir}/runs'\ncp '{dir}/index.scip' \"$4\"\necho '{stderr}' >&2\nexit {status}\n",
            dir = dir.path().display()
        );
        let path = dir.path().join("rust-analyzer");
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("rust-analyzer")
    }

    fn runs(&self) -> usize {
        fs::read_to_string(self.dir.path().join("runs")).map_or(0, |runs| runs.lines().count())
    }
}

fn check(root: &Path, home: &Path, rust_analyzer: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "check",
            "--format",
            "json",
        ])
        .env("SEMGUARD_HOME", home)
        .env("SEMGUARD_SERVER", "off")
        .env("SEMGUARD_RUST_ANALYZER", rust_analyzer)
        .output()
        .unwrap()
}

fn lines(report: &serde_json::Value) -> Vec<u64> {
    report["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|violation| violation["line"].as_u64().unwrap())
        .collect()
}

#[test]
fn a_method_call_is_told_apart_by_its_receiver_s_type() {
    let project = typed();
    let home = tempfile::tempdir().unwrap();
    let fake = Fake::new(0, "");
    let output = check(project.path(), home.path(), &fake.path());
    assert!(!output.status.success());
    assert_eq!(
        lines(&json(&output)),
        [14],
        "`store.execute()` breaks the rule, `log.execute()` doesn't"
    );
    assert_eq!(fake.runs(), 1);
}

#[test]
fn type_facts_are_kept_until_the_project_changes() {
    let project = typed();
    let home = tempfile::tempdir().unwrap();
    let fake = Fake::new(0, "");
    check(project.path(), home.path(), &fake.path());
    check(project.path(), home.path(), &fake.path());
    assert_eq!(fake.runs(), 1, "the second check kept the first's facts");
    write(
        project.path(),
        "src/lib.rs",
        &format!("{LIB}\npub fn more() {{}}\n"),
    );
    let output = check(project.path(), home.path(), &fake.path());
    assert_eq!(fake.runs(), 2, "a changed file runs rust-analyzer again");
    assert_eq!(lines(&json(&output)), [14]);
}

#[test]
fn editing_rules_or_semguard_toml_keeps_type_facts() {
    let project = typed();
    let home = tempfile::tempdir().unwrap();
    let fake = Fake::new(0, "");
    check(project.path(), home.path(), &fake.path());
    write(
        project.path(),
        ".semguard/rules/store.dl",
        "% Only `store` executes, still.\nrust:method_target(From, \"demo::Store::execute\", File, Line), !within(From, \"demo::store\")\n",
    );
    // Its id would move the project's cache: anything else.
    write(project.path(), "semguard.toml", "# The demo's rules.\n");
    let output = check(project.path(), home.path(), &fake.path());
    assert_eq!(
        fake.runs(),
        1,
        "rust-analyzer doesn't read semguard's files"
    );
    assert_eq!(lines(&json(&output)), [14]);
}

#[test]
fn without_rust_analyzer_a_rule_needing_types_is_an_error() {
    let project = typed();
    let home = tempfile::tempdir().unwrap();
    let output = check(
        project.path(),
        home.path(),
        Path::new("/nonexistent/rust-analyzer"),
    );
    assert_eq!(output.status.code(), Some(2), "an error, not a pass");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("type facts"), "{stderr}");

    let failing = Fake::new(1, "no Cargo.toml here");
    let output = check(project.path(), home.path(), &failing.path());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no Cargo.toml here"), "{stderr}");
}

#[test]
fn rules_without_types_never_run_rust_analyzer() {
    let project = project();
    let home = tempfile::tempdir().unwrap();
    let fake = Fake::new(0, "");
    let output = check(project.path(), home.path(), &fake.path());
    json(&output);
    assert_eq!(fake.runs(), 0);
}

#[test]
fn human_diagnostics_stream_in_process() {
    streams_during_a_check("off");
}

#[test]
fn human_diagnostics_stream_through_the_server() {
    streams_during_a_check("on");
}

fn streams_during_a_check(server: &str) {
    let project = typed();
    let root = project.path();
    let home = tempfile::tempdir().unwrap();
    let fake = Fake::new(0, "");
    let gate = fake.dir.path().join("continue");
    fs::write(
        fake.path(),
        format!(
            "#!/bin/sh\nfor i in $(seq 1 400); do\n  if [ -f '{gate}' ]; then exec cp '{dir}/index.scip' \"$4\"; fi\n  sleep 0.05\ndone\nexit 1\n",
            gate = gate.display(),
            dir = fake.dir.path().display(),
        ),
    )
    .unwrap();
    write(
        root,
        ".semguard/rules/no-todo.dl",
        "% No TODOs.\nrust:comment(_, _, Text, File, Line), startsWith(Text, \"TODO\")\n",
    );
    let source = format!(
        "{LIB}\n// TODO: show now\n// semguard: -no-todo\n// TODO: suppressed\n// TODO: accepted once\n// TODO: accepted once\n"
    );
    write(root, "src/lib.rs", &source);
    write(
        root,
        ".semguard/baseline.json",
        r#"{"version":1,"violations":[{"rule":"no-todo","bindings":{"Text":"TODO: accepted once"}}]}"#,
    );
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_semguard"));
        cmd.current_dir(root)
            .env("SEMGUARD_HOME", home.path())
            .env("SEMGUARD_SERVER", server)
            .env("SEMGUARD_RUST_ANALYZER", fake.path());
        cmd
    };
    let mut child = command()
        .arg("check")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut first = String::new();
        stdout.read_line(&mut first).unwrap();
        tx.send(first).unwrap();
        let mut rest = String::new();
        stdout.read_to_string(&mut rest).unwrap();
        rest
    });

    let first = rx.recv_timeout(Duration::from_secs(10));
    // Always release the later phase and stop the server before reporting a failure.
    fs::write(&gate, "").unwrap();
    let output = child.wait_with_output().unwrap();
    let rest = reader.join().unwrap();
    let reused = (server == "on").then(|| {
        let report = command().arg("check").output().unwrap();
        command().args(["server", "stop"]).output().unwrap();
        report
    });

    let first = first.expect("a diagnostic reached the pipe while type extraction was blocked");
    assert!(first.contains("error[no-todo]:"), "{first}");
    let shown_now = source
        .lines()
        .position(|l| l == "// TODO: show now")
        .unwrap()
        + 1;
    assert!(
        first.starts_with(&format!("src/lib.rs:{shown_now}  ")),
        "{first}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{first}{rest}\n{stderr}");
    assert_eq!(stderr, "", "{stderr}");
    let accepted = format!("src/lib.rs:{}", source.lines().count() - 1);
    let new = format!("src/lib.rs:{}", source.lines().count());
    for text in std::iter::once(first + &rest)
        .chain(reused.map(|out| String::from_utf8(out.stdout).unwrap()))
    {
        assert_eq!(text.matches("error[no-todo]").count(), 2, "{text}");
        assert_eq!(text.matches("error[store]").count(), 1, "{text}");
        assert!(
            !text.contains(&format!("src/lib.rs:{}  ", shown_now + 2)),
            "{text}"
        );
        assert!(!text.contains(&accepted), "{text}");
        assert!(text.contains(&new), "{text}");
        assert!(text.ends_with("Not shown: 1 baselined.\n"), "{text}");
    }
}

#[test]
#[ignore = "runs rust-analyzer: `cargo test --test types -- --ignored`"]
fn rust_analyzer_tells_them_apart_too() {
    let project = typed();
    let home = tempfile::tempdir().unwrap();
    let output = Command::new("rustup")
        .args(["which", "rust-analyzer"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "rustup component add rust-analyzer"
    );
    let rust_analyzer = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    let output = check(project.path(), home.path(), &rust_analyzer);
    assert_eq!(lines(&json(&output)), [14]);
}

// ---------------------------------------------------------------------------
// TypeScript `ts:method_target` (RFD0026)
// ---------------------------------------------------------------------------

const TS_APP: &str = "\
export class Store {
  execute() {}
}

export class Log {
  execute() {}
}

export function run(store: Store, log: Log, items: number[]) {
  store.execute();
  log.execute();
  return items.map((x) => x + 1);
}
";

fn ts_typed() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", "{ \"name\": \"ts-demo\" }\n");
    write(
        root,
        "tsconfig.json",
        "{ \"compilerOptions\": { \"strict\": true } }\n",
    );
    write(root, "src/app.ts", TS_APP);
    write(
        root,
        ".semguard/rules/store.dl",
        "% Only `store` executes.\n\
         ts:method_target(From, \"src/app.ts#Store.execute\", File, Line), !within(From, \"src/store.ts\")\n",
    );
    tmp
}

/// What `scip-typescript index` writes for [`TS_APP`].
fn ts_index() -> Vec<u8> {
    let occ = |line: i32, column: i32, len: i32, symbol: &str, definition: bool| {
        let mut o = Occurrence::new();
        o.range = vec![line - 1, column, column + len];
        symbol.clone_into(&mut o.symbol);
        if definition {
            o.symbol_roles = SymbolRole::Definition as i32;
        }
        o
    };
    let mut doc = Document::new();
    "src/app.ts".clone_into(&mut doc.relative_path);
    doc.occurrences = vec![
        occ(
            2,
            2,
            7,
            "scip-typescript npm ts-demo 1.0.0 src/`app.ts`/Store#execute().",
            true,
        ),
        occ(
            6,
            2,
            7,
            "scip-typescript npm ts-demo 1.0.0 src/`app.ts`/Log#execute().",
            true,
        ),
        occ(
            10,
            8,
            7,
            "scip-typescript npm ts-demo 1.0.0 src/`app.ts`/Store#execute().",
            false,
        ),
        occ(
            11,
            6,
            7,
            "scip-typescript npm ts-demo 1.0.0 src/`app.ts`/Log#execute().",
            false,
        ),
        occ(
            12,
            15,
            3,
            "scip-typescript npm typescript 5.7.3 lib/`lib.es5.d.ts`/Array#map().",
            false,
        ),
    ];
    let mut index = Index::new();
    index.documents.push(doc);
    index.write_to_bytes().unwrap()
}

struct FakeScipTs {
    dir: tempfile::TempDir,
}

impl FakeScipTs {
    fn new(status: u8, stderr: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.scip"), ts_index()).unwrap();
        // `scip-typescript index --output <path> [--pnpm-workspaces | --yarn-workspaces]`
        let script = format!(
            "#!/bin/sh\n\
             echo run >> '{dir}/runs'\n\
             out=''\n\
             while [ $# -gt 0 ]; do\n\
               if [ \"$1\" = '--output' ]; then out=\"$2\"; shift 2; continue; fi\n\
               shift\n\
             done\n\
             if [ -n \"$out\" ]; then cp '{dir}/index.scip' \"$out\"; fi\n\
             echo '{stderr}' >&2\n\
             exit {status}\n",
            dir = dir.path().display()
        );
        let path = dir.path().join("scip-typescript");
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("scip-typescript")
    }

    fn runs(&self) -> usize {
        fs::read_to_string(self.dir.path().join("runs")).map_or(0, |runs| runs.lines().count())
    }
}

fn check_ts(root: &Path, home: &Path, scip_ts: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "check",
            "--format",
            "json",
        ])
        .env("SEMGUARD_HOME", home)
        .env("SEMGUARD_SERVER", "off")
        .env("SEMGUARD_SCIP_TYPESCRIPT", scip_ts)
        .output()
        .unwrap()
}

#[test]
fn ts_method_call_is_told_apart_by_its_receiver_s_type() {
    let project = ts_typed();
    let home = tempfile::tempdir().unwrap();
    let fake = FakeScipTs::new(0, "");
    let output = check_ts(project.path(), home.path(), &fake.path());
    assert!(!output.status.success());
    assert_eq!(
        lines(&json(&output)),
        [10],
        "`store.execute()` breaks the rule, `log.execute()` doesn't"
    );
    assert_eq!(fake.runs(), 1);

    // Stdlib targets are formatted as `Type#member` (e.g. `Array#map`).
    let q = Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args([
            "--root",
            project.path().to_str().unwrap(),
            "query",
            "--format",
            "json",
            "ts:method_target(From, Target, File, Line)",
        ])
        .env("SEMGUARD_HOME", home.path())
        .env("SEMGUARD_SERVER", "off")
        .env("SEMGUARD_SCIP_TYPESCRIPT", fake.path())
        .output()
        .unwrap();
    assert!(q.status.success(), "{q:?}");
    let rows = json(&q);
    let arr = rows.as_array().unwrap();
    assert!(
        arr.iter()
            .any(|r| r["Target"] == "Array#map" && r["Line"] == 12),
        "expected Array#map target: {rows}"
    );
    assert_eq!(fake.runs(), 1, "query reused cached ts:method_target");
}

#[test]
fn ts_type_facts_are_cached_and_invalidated_by_source_or_tsconfig() {
    let project = ts_typed();
    let home = tempfile::tempdir().unwrap();
    let fake = FakeScipTs::new(0, "");
    check_ts(project.path(), home.path(), &fake.path());
    check_ts(project.path(), home.path(), &fake.path());
    assert_eq!(fake.runs(), 1, "second check reuses cached ts type facts");

    // Editing rules or semguard.toml keeps ts type facts.
    write(project.path(), "semguard.toml", "# ts demo\n");
    check_ts(project.path(), home.path(), &fake.path());
    assert_eq!(fake.runs(), 1, "semguard.toml does not invalidate ts types");

    // Editing tsconfig.json invalidates ts type facts.
    write(
        project.path(),
        "tsconfig.json",
        "{ \"compilerOptions\": { \"strict\": false } }\n",
    );
    check_ts(project.path(), home.path(), &fake.path());
    assert_eq!(fake.runs(), 2, "tsconfig.json edit re-runs scip-typescript");

    // Editing source invalidates ts type facts.
    write(
        project.path(),
        "src/app.ts",
        &format!("{TS_APP}\nexport function extra() {{}}\n"),
    );
    let output = check_ts(project.path(), home.path(), &fake.path());
    assert_eq!(fake.runs(), 3, "source edit re-runs scip-typescript");
    assert_eq!(lines(&json(&output)), [10]);
}

#[test]
fn without_scip_typescript_a_ts_method_target_rule_is_an_error() {
    let project = ts_typed();
    let home = tempfile::tempdir().unwrap();
    let output = check_ts(
        project.path(),
        home.path(),
        Path::new("/nonexistent/scip-typescript"),
    );
    assert_eq!(output.status.code(), Some(2), "an error, not a pass");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("type facts"), "{stderr}");

    let failing = FakeScipTs::new(1, "no tsconfig.json found");
    let output = check_ts(project.path(), home.path(), &failing.path());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no tsconfig.json found"), "{stderr}");
}

#[test]
fn ts_rules_without_types_never_run_scip_typescript() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(root, "package.json", "{ \"name\": \"plain-ts\" }\n");
    write(root, "src/index.ts", "export const x = 1;\n");
    let fake = FakeScipTs::new(0, "");
    let output = check_ts(root, home.path(), &fake.path());
    json(&output);
    assert_eq!(fake.runs(), 0);
}

#[test]
fn ts_type_facts_work_through_the_server() {
    let project = ts_typed();
    let home = tempfile::tempdir().unwrap();
    let fake = FakeScipTs::new(0, "");
    let cmd = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_semguard"));
        c.args([
            "--root",
            project.path().to_str().unwrap(),
            "check",
            "--format",
            "json",
        ])
        .env("SEMGUARD_HOME", home.path())
        .env("SEMGUARD_SERVER", "on")
        .env("SEMGUARD_SCIP_TYPESCRIPT", fake.path());
        c
    };
    let output = cmd().output().unwrap();
    let stop = Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args(["server", "stop"])
        .env("SEMGUARD_HOME", home.path())
        .output()
        .unwrap();
    assert!(stop.status.success(), "{stop:?}");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(lines(&json(&output)), [10]);
    assert_eq!(fake.runs(), 1);
}
