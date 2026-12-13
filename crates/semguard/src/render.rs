//! A report, answers and facts, for people and for programs.

mod human;
mod sarif;

pub use human::{Detail, Human, violation};
pub use sarif::write as write_sarif;

use std::fmt::Write as _;
use std::time::Duration;

use semguard_check::json::millis;
use semguard_check::{Binding, Report, Severity, Status, Violation};
use semguard_graph::FactValue;
use semguard_server::Answer;
use serde_json::Value;

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// How the server answered a check.
pub struct Served {
    pub answer: Answer,
    pub waited: Duration,
    pub took: Duration,
}

impl Served {
    /// As a report's JSON says it.
    pub fn json(&self) -> semguard_check::json::Served<'static> {
        semguard_check::json::Served {
            answer: self.answer.as_str(),
            waited: self.waited,
            took: self.took,
        }
    }
}

/// What a check found, in a line, and what it didn't hold against the change.
fn footer(out: &mut String, report: &Report, served: Option<&Served>) {
    let new = report.count_status(Status::New);
    let errors = report.count(Severity::Deny);
    let warnings = report.count(Severity::Warn);
    let rules = plural(report.rules.len(), "rule", "rules");
    let took = served.map_or_else(|| report.total(), |served| served.took);
    let took = format!("{:.0}ms", millis(took));
    // Against a baseline, what's shown is what's new.
    let (one, many) = if report.count_status(Status::Baselined) > 0 {
        ("new violation", "new violations")
    } else {
        ("violation", "violations")
    };
    if new == 0 {
        let _ = writeln!(
            out,
            "No {many} from {rules}, in {took} ({}).",
            plural(report.files.total(), "file", "files")
        );
        if report.files.total() == 0 {
            let _ = writeln!(
                out,
                "warning: 0 files were indexed; check `[rules].packs` or `[project].languages` in semguard.toml."
            );
        }
    } else {
        let _ = writeln!(
            out,
            "{} ({}, {}) from {rules}, in {took}.",
            plural(new, one, many),
            plural(errors, "error", "errors"),
            plural(warnings, "warning", "warnings"),
        );
    }
    human_accepted(out, report);
}

/// A report as GitHub Actions workflow commands: an annotation for each new violation, on
/// its file and line, then the footer `human` ends with.
pub fn github(report: &Report, served: Option<&Served>) -> String {
    let mut out = String::new();
    for violation in new_violations(report) {
        let level = match violation.severity {
            Severity::Deny => "error",
            Severity::Warn | Severity::Off => "warning",
        };
        let mut properties = Vec::new();
        if let Some(site) = &violation.site {
            properties.push(format!("file={}", escape_property(&site.file)));
            properties.push(format!("line={}", site.line));
            if let Some(span) = &site.span {
                properties.push(format!("endLine={}", span.end.line));
                // Actions accepts columns only on a single line.
                if span.start.line == span.end.line {
                    properties.push(format!("col={}", span.start.column));
                    properties.push(format!("endColumn={}", span.end.column));
                }
            }
        }
        properties.push(format!("title={}", escape_property(&violation.rule)));
        let mut message = violation.summary.clone();
        let shown = shown_bindings(violation);
        if !shown.is_empty() {
            let _ = write!(message, "\n{}", shown.join(", "));
        }
        let _ = writeln!(
            out,
            "::{level} {}::{}",
            properties.join(","),
            escape_data(&message)
        );
    }
    footer(&mut out, report, served);
    out
}

/// A report as a GitHub Actions job summary, in Markdown: what it found, and a row for
/// each new violation, up to [`SUMMARY_ROWS`].
pub fn github_summary(report: &Report) -> String {
    let new: Vec<&Violation> = new_violations(report).collect();
    let mut out = String::from("### semguard\n\n");
    let mut footer_text = String::new();
    footer(&mut footer_text, report, None);
    let _ = writeln!(out, "{}", footer_text.trim_end().replace('\n', "  \n"));
    if new.is_empty() {
        return out;
    }
    out.push_str("\n| | rule | where | what |\n| --- | --- | --- | --- |\n");
    for violation in new.iter().take(SUMMARY_ROWS) {
        let mark = if violation.severity == Severity::Deny {
            "❌"
        } else {
            "⚠️"
        };
        let place = violation
            .site
            .as_ref()
            .map_or_else(String::new, |site| format!("`{site}`"));
        let mut what = violation.summary.clone();
        let shown = shown_bindings(violation);
        if !shown.is_empty() {
            let _ = write!(what, "<br>{}", shown.join(", "));
        }
        let _ = writeln!(
            out,
            "| {mark} | `{}` | {place} | {} |",
            violation.rule,
            escape_cell(&what)
        );
    }
    if new.len() > SUMMARY_ROWS {
        let _ = writeln!(out, "\n{} more not shown.", new.len() - SUMMARY_ROWS);
    }
    out
}

/// The most violations a job summary lists: GitHub keeps a summary to 1 MiB.
const SUMMARY_ROWS: usize = 200;

fn new_violations(report: &Report) -> impl Iterator<Item = &Violation> {
    report
        .violations
        .iter()
        .filter(|violation| violation.status == Status::New)
}

/// What a violation bound, but where it is: `F: app::f, N: 87`.
fn shown_bindings(violation: &Violation) -> Vec<String> {
    if violation.file_scoped {
        return Vec::new();
    }
    violation
        .bindings
        .iter()
        .filter(|(name, _)| name != "File" && name != "Line")
        .map(|(name, value)| format!("{name}: {value}"))
        .collect()
}

/// A workflow command's message, as GitHub reads it back.
fn escape_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// A workflow command's property, which can't hold `:` or `,` either.
fn escape_property(text: &str) -> String {
    escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

/// A Markdown table cell, on one line.
fn escape_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

/// What a check didn't hold against the change: violations the baseline accepts, and
/// those it accepts that are gone.
fn human_accepted(out: &mut String, report: &Report) {
    let baselined = report.count_status(Status::Baselined);
    if baselined > 0 {
        let _ = writeln!(out, "Not shown: {baselined} baselined.");
    }
    let gone: usize = report.gone.iter().map(|gone| gone.count).sum();
    if gone > 0 {
        let _ = writeln!(
            out,
            "{} the baseline accepts {} gone: `semguard baseline` drops them.",
            plural(gone, "violation", "violations"),
            if gone == 1 { "is" } else { "are" }
        );
    }
}

/// Answers to a query, one per line.
pub fn answers(answers: &[Vec<(String, Binding)>]) -> String {
    let mut out = String::new();
    for answer in answers {
        let shown: Vec<String> = answer
            .iter()
            .map(|(name, value)| format!("{name} = {value}"))
            .collect();
        let _ = writeln!(out, "{}", shown.join(", "));
    }
    let _ = writeln!(out, "{}.", plural(answers.len(), "answer", "answers"));
    out
}

pub fn answers_json(answers: &[Vec<(String, Binding)>]) -> Value {
    Value::Array(
        answers
            .iter()
            .map(|answer| {
                serde_json::to_value(semguard_check::json::Bindings(answer)).unwrap_or(Value::Null)
            })
            .collect(),
    )
}

/// A fact as Datalog: `ref("a", "b", "call", "src/lib.rs", 3).`
pub fn fact(relation: &str, tuple: &[FactValue]) -> String {
    let args: Vec<String> = tuple
        .iter()
        .map(|value| match value {
            FactValue::Str(text) => format!("{:?}", text.as_ref()),
            FactValue::Int(number) => number.to_string(),
        })
        .collect();
    format!("{relation}({}).", args.join(", "))
}
