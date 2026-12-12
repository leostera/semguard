//! `semguard hook`: an agent's turn is recorded when it starts, and the agent is sent back to
//! fix what the turn broke before it ends, as Claude Code and Codex hooks ask.

#[allow(dead_code)]
mod common;

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::{project, write};
use serde_json::{Value, json};

/// `semguard hook claude` given `input`, checking in its own process.
fn hook(home: &Path, input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args(["hook", "claude"])
        .env("SEMGUARD_HOME", home)
        .env("SEMGUARD_SERVER", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn event(name: &str, cwd: &Path) -> String {
    json!({
        "hook_event_name": name,
        "session_id": "a-session",
        "cwd": cwd,
        "transcript_path": null,
        "stop_hook_active": false,
    })
    .to_string()
}

/// What the hook printed: its answer, or nothing.
fn answer(output: &Output) -> Option<Value> {
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    (!stdout.trim().is_empty()).then(|| serde_json::from_str(&stdout).unwrap())
}

/// Adds a second module cycle, `c` and `d`.
fn break_a_rule(root: &Path) {
    write(
        root,
        "src/lib.rs",
        "mod a;\nmod b;\nmod c;\nmod d;\nmod config;\n\npub fn port() -> String {\n    std::env::var(\"PORT\").unwrap_or_default()\n}\n",
    );
    write(root, "src/c.rs", "pub fn f() {\n    crate::d::g();\n}\n");
    write(root, "src/d.rs", "pub fn g() {\n    crate::c::f();\n}\n");
}

#[test]
fn a_baseline_does_not_hide_a_second_swallowed_exception() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(
        root,
        "semguard.toml",
        "[rules]\npacks = [\"python\"]\ndeny = [\"python/no-swallowed-exceptions\"]\n",
    );
    let original = "def old(c):\n    try:\n        return c.get(\"/x\")\n    except Exception:\n        pass\n";
    write(root, "app.py", original);
    let accepted = Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args(["--root", root.to_str().unwrap(), "baseline"])
        .env("SEMGUARD_HOME", home.path())
        .env("SEMGUARD_SERVER", "off")
        .output()
        .unwrap();
    assert!(accepted.status.success(), "{accepted:?}");
    let baseline_path = root.join(".semguard/baseline.json");
    let baseline = std::fs::read(&baseline_path).unwrap();
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", root))),
        None
    );

    let changed = format!(
        "{original}\n\ndef added(c):\n    try:\n        return c.get(\"/x\")\n    except Exception:\n        pass\n"
    );
    write(root, "app.py", &changed);
    let checked = Command::new(env!("CARGO_BIN_EXE_semguard"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "check",
            "--no-server",
            "--format",
            "json",
        ])
        .env("SEMGUARD_HOME", home.path())
        .env("SEMGUARD_SERVER", "off")
        .output()
        .unwrap();
    assert_eq!(checked.status.code(), Some(1));
    let stopped = answer(&hook(home.path(), &event("Stop", root))).unwrap();
    assert_eq!(stopped["decision"], "block");
    let reason = stopped["reason"].as_str().unwrap();
    assert!(
        reason.contains("python/no-swallowed-exceptions"),
        "{reason}"
    );
    assert!(reason.contains("app.py:11"), "{reason}");
    assert!(!reason.contains("app.py:4"), "{reason}");
    assert_eq!(answer(&hook(home.path(), &event("Stop", root))), None);
    assert_eq!(std::fs::read(&baseline_path).unwrap(), baseline);
}

#[test]
fn a_turn_that_breaks_a_rule_hears_about_it_once() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    // From a directory inside the project: the hook finds its root.
    let cwd = tmp.path().join("src");

    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", &cwd))),
        None
    );
    break_a_rule(tmp.path());
    let sent_back = answer(&hook(home.path(), &event("Stop", &cwd))).unwrap();
    assert_eq!(sent_back["decision"], "block");
    let reason = sent_back["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("semguard check: this turn introduced 2 violations"),
        "{reason}"
    );
    assert!(reason.contains("error[no-module-cycles]"), "{reason}");
    assert!(reason.contains("Module: demo::c"), "{reason}");
    assert!(!reason.contains("demo::a"), "{reason}");
    assert!(reason.contains("Why these rules exist"), "{reason}");
    assert_eq!(answer(&hook(home.path(), &event("Stop", &cwd))), None);

    // The next turn starts with the cycle: it isn't that turn's.
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", &cwd))),
        None
    );
    assert_eq!(answer(&hook(home.path(), &event("Stop", &cwd))), None);
}

#[test]
fn a_correction_points_at_the_matched_call_not_its_internal_id() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "package.json", "{}");
    write(
        root,
        ".semguard/rules/order.dl",
        "% Provide an ordering.\nts:expr(Call, _, call, sort, File, Line), !ts:argument(Call, 0, _)",
    );
    write(root, "a.ts", "export const a = () => left.sort();\n");
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", root))),
        None
    );
    write(
        root,
        "a.ts",
        "export const a = () => left.sort();\nexport const b = () => right.sort();\n",
    );
    let reply = answer(&hook(home.path(), &event("Stop", root))).unwrap();
    let reason = reply["reason"].as_str().unwrap();
    assert!(
        reason.contains("a.ts:2:24-2:36  error[order]\n  right.sort()\n  Provide an ordering."),
        "{reason}"
    );
    assert!(
        !reason.contains("~e") && !reason.contains("left.sort()"),
        "{reason}"
    );
    assert_eq!(answer(&hook(home.path(), &event("Stop", root))), None);
}

#[test]
fn a_checker_failure_at_stop_is_for_the_person_and_does_not_restart_the_turn() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", tmp.path()))),
        None
    );
    write(tmp.path(), "semguard.toml", "[rules\n");
    let notice = answer(&hook(home.path(), &event("Stop", tmp.path()))).unwrap();
    assert!(notice.get("decision").is_none());
    assert!(
        notice["systemMessage"]
            .as_str()
            .unwrap()
            .contains("skipped")
    );
    assert_eq!(answer(&hook(home.path(), &event("Stop", tmp.path()))), None);
}

#[test]
fn a_failed_prompt_check_cannot_reuse_an_earlier_turns_baseline() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let start = event("UserPromptSubmit", tmp.path());
    assert_eq!(answer(&hook(home.path(), &start)), None);
    write(tmp.path(), "semguard.toml", "[rules\n");
    let notice = answer(&hook(home.path(), &start)).unwrap();
    assert!(notice.get("decision").is_none());
    write(tmp.path(), "semguard.toml", "");
    break_a_rule(tmp.path());
    assert_eq!(answer(&hook(home.path(), &event("Stop", tmp.path()))), None);
}

#[test]
fn outside_a_project_or_before_a_turn_started_there_is_nothing_to_say() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    assert_eq!(
        answer(&hook(
            home.path(),
            &event("UserPromptSubmit", elsewhere.path())
        )),
        None
    );
    assert_eq!(
        answer(&hook(home.path(), &event("Stop", elsewhere.path()))),
        None
    );

    let tmp = project();
    break_a_rule(tmp.path());
    assert_eq!(
        answer(&hook(home.path(), &event("Stop", tmp.path()))),
        None,
        "a session that started before the hook was installed"
    );
    let other = json!({"hook_event_name": "PreToolUse", "session_id": "s", "cwd": tmp.path()});
    assert_eq!(answer(&hook(home.path(), &other.to_string())), None);
}

#[test]
fn a_nested_repository_or_baseline_alone_does_not_opt_in() {
    let parent = project();
    let nested = parent.path().join("nested");
    let home = tempfile::tempdir().unwrap();
    write(&nested, ".git", "gitdir: elsewhere\n");
    write(&nested, ".semguard/baseline.json", "not a baseline");
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", &nested))),
        None
    );
    assert!(!home.path().join("hooks").exists());
}

#[test]
fn a_turn_that_leaves_its_enabled_project_is_not_checked_at_stop() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", tmp.path()))),
        None
    );
    break_a_rule(tmp.path());
    assert_eq!(
        answer(&hook(home.path(), &event("Stop", elsewhere.path()))),
        None
    );
    assert_eq!(answer(&hook(home.path(), &event("Stop", tmp.path()))), None);
}

#[test]
fn a_rules_only_project_opts_in() {
    let tmp = project();
    let home = tempfile::tempdir().unwrap();
    std::fs::remove_file(tmp.path().join("semguard.toml")).unwrap();
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", tmp.path()))),
        None
    );
    break_a_rule(tmp.path());
    let stopped = answer(&hook(home.path(), &event("Stop", tmp.path()))).unwrap();
    assert_eq!(stopped["decision"], "block");
}

#[test]
fn what_isn_t_a_hook_s_input_is_the_person_s_to_see_and_never_blocks() {
    let home = tempfile::tempdir().unwrap();
    let output = hook(home.path(), "not json");
    assert_eq!(output.status.code(), Some(1), "1, not 2, which blocks");
    assert!(String::from_utf8_lossy(&output.stderr).contains("isn't JSON"));
}

#[test]
fn subagent_start_and_stop_check_isolated_worktree_without_clobbering_main_session() {
    let main = tempfile::tempdir().unwrap();
    let worktree = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for root in [main.path(), worktree.path()] {
        write(root, "package.json", "{}\n");
        write(
            root,
            "semguard.toml",
            "[rules]\npacks = [\"typescript\"]\ndeny = [\"typescript/no-debugger\"]\n",
        );
        write(
            root,
            "src/a.ts",
            "export const add = (a: number, b: number) => a + b;\n",
        );
    }

    // Main turn starts on main checkout; subagent starts in worktree.
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", main.path()))),
        None
    );
    let sub_start = json!({
        "hook_event_name": "SubagentStart",
        "session_id": "a-session",
        "agent_id": "sub-1",
        "cwd": worktree.path(),
    })
    .to_string();
    assert_eq!(answer(&hook(home.path(), &sub_start)), None);

    // Subagent introduces `debugger;` in the worktree.
    write(
        worktree.path(),
        "src/a.ts",
        "export const add = (a: number, b: number) => { debugger; return a + b; };\n",
    );
    let sub_stop = json!({
        "hook_event_name": "SubagentStop",
        "session_id": "a-session",
        "agent_id": "sub-1",
        "cwd": worktree.path(),
    })
    .to_string();
    let blocked = answer(&hook(home.path(), &sub_stop)).unwrap();
    assert_eq!(blocked["decision"], "block");
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("typescript/no-debugger")
    );
    // Second SubagentStop after the corrective turn terminates cleanly.
    assert_eq!(answer(&hook(home.path(), &sub_stop)), None);

    // Main session's baseline stayed intact and catches a main-checkout edit.
    write(
        main.path(),
        "src/a.ts",
        "export const add = (a: number, b: number) => { debugger; return a + b; };\n",
    );
    let main_blocked = answer(&hook(home.path(), &event("Stop", main.path()))).unwrap();
    assert_eq!(main_blocked["decision"], "block");
}

#[test]
fn background_tasks_keep_turn_baseline_across_task_notification() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = tempfile::tempdir().unwrap();
    write(root, "package.json", "{}\n");
    write(
        root,
        "semguard.toml",
        "[rules]\npacks = [\"typescript\"]\ndeny = [\"typescript/no-debugger\"]\n",
    );
    write(
        root,
        "src/a.ts",
        "export const add = (a: number, b: number) => a + b;\n",
    );

    // 1. UserPromptSubmit records clean baseline.
    assert_eq!(
        answer(&hook(home.path(), &event("UserPromptSubmit", root))),
        None
    );

    // 2. Main agent stops while a background subagent is still running: baseline is preserved.
    let stop_running = json!({
        "hook_event_name": "Stop",
        "session_id": "a-session",
        "cwd": root,
        "background_tasks": [{"id": "bg-1", "status": "running"}],
    })
    .to_string();
    assert_eq!(answer(&hook(home.path(), &stop_running)), None);

    // 3. Background subagent writes a violation, then Claude Code sends <task-notification>.
    write(
        root,
        "src/a.ts",
        "export const add = (a: number, b: number) => { debugger; return a + b; };\n",
    );
    let task_notif = json!({
        "hook_event_name": "UserPromptSubmit",
        "session_id": "a-session",
        "cwd": root,
        "prompt": "<task-notification>subagent done</task-notification>",
    })
    .to_string();
    assert_eq!(answer(&hook(home.path(), &task_notif)), None);

    // 4. Final Stop catches the violation introduced by the background subagent.
    let blocked = answer(&hook(home.path(), &event("Stop", root))).unwrap();
    assert_eq!(blocked["decision"], "block");
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("typescript/no-debugger")
    );
}
