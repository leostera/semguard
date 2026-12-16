//! What a client asks the server, and what it answers (RFD0002, "Protocol").

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use semguard_check::Report;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::build::Build;

/// A JSON-RPC method and its params: `{"method": "check", "params": {"root": "…"}}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Call {
    /// Answers [`About`].
    About,
    /// Answers [`Checked`] or [`CheckedJson`], as [`CheckParams::form`] asks, or an error
    /// with [`CHECK_FAILED`] and [`CheckFailed`].
    Check(CheckParams),
    /// Answers [`Status`].
    Status,
    /// Answers `null`, then the server exits.
    Stop,
}

/// The project to check: its root, an absolute path; the rust-analyzer its client would
/// run (`SEMGUARD_RUST_ANALYZER`, or one on its `PATH`), as the server's environment is
/// whichever client started it; and the form its client wants the report in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckParams {
    pub root: PathBuf,
    #[serde(default)]
    pub rust_analyzer: Option<PathBuf>,
    #[serde(default)]
    pub scip_typescript: Option<PathBuf>,
    #[serde(default)]
    pub form: Form,
    /// Send diagnostic batches before the final response, if running this check now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream: bool,
}

pub(crate) const CHECK_DIAGNOSTICS: &str = "check/diagnostics";

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Diagnostics<T> {
    pub request: u64,
    pub violations: T,
}

/// The form a client wants a report in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    /// As [`Report`] reads it, for a client that renders it.
    #[default]
    Report,
    /// As `semguard check --format json` prints it but for its `server`, for a client that
    /// prints it ([`semguard_check::json::body`]).
    Json,
}

/// Which server answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    pub version: String,
    pub build: Build,
    pub pid: u32,
    /// How long it has run.
    pub up: Duration,
}

/// How the server came by a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// It had it, and nothing it was computed from had changed.
    Reused,
    /// It checked the project for this request.
    Checked,
}

impl Answer {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reused => "reused",
            Self::Checked => "checked",
        }
    }
}

/// A check's report, and how the server answered.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checked {
    pub report: Report,
    pub answer: Answer,
    /// How long the request waited for a check of the same project in progress.
    pub waited: Duration,
    /// How long the server took to answer, from the request to the report.
    pub took: Duration,
}

/// A check's report as `semguard check --format json` prints it but for its `server`, and how
/// the server answered.
#[derive(Debug, Clone, Deserialize)]
pub struct CheckedJson {
    pub report: Box<RawValue>,
    /// Whether the report has no errors.
    pub passed: bool,
    pub answer: Answer,
    /// How long the request waited for a check of the same project in progress.
    pub waited: Duration,
    /// How long the server took to answer, from the request to the report.
    pub took: Duration,
}

/// What a client reads of a check, by the form it wants the report in.
pub trait Reply: DeserializeOwned {
    const FORM: Form;
}

impl Reply for Checked {
    const FORM: Form = Form::Report;
}

impl Reply for CheckedJson {
    const FORM: Form = Form::Json;
}

/// [`Checked`] or [`CheckedJson`] as the server writes them: with the report it keeps, in
/// the form asked for, serialized once rather than again for each client that asks (a
/// large project's report is a few MiB).
#[derive(Debug, Clone, Serialize)]
pub struct Answered {
    pub report: Serialized,
    /// Whether the report has no errors.
    pub passed: bool,
    pub answer: Answer,
    pub waited: Duration,
    pub took: Duration,
}

/// A report, serialized.
#[derive(Debug, Clone)]
pub struct Serialized(Arc<RawValue>);

impl Serialized {
    /// # Errors
    /// If it can't be serialized.
    pub fn of(report: &Report) -> serde_json::Result<Self> {
        serde_json::value::to_raw_value(report).map(|raw| Self(Arc::from(raw)))
    }

    /// `report` in [`Form::Json`].
    ///
    /// # Errors
    /// If it can't be serialized.
    pub fn json(report: &Report) -> serde_json::Result<Self> {
        semguard_check::json::body(report).map(|raw| Self(Arc::from(raw)))
    }

    /// `report` in `form`.
    ///
    /// # Errors
    /// If it can't be serialized.
    pub fn in_form(report: &Report, form: Form) -> serde_json::Result<Self> {
        match form {
            Form::Report => Self::of(report),
            Form::Json => Self::json(report),
        }
    }
}

impl Serialize for Serialized {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Serialize::serialize(&*self.0, serializer)
    }
}

/// The error code of a check that failed as it would have without the server: a broken
/// rule, an unreadable manifest. The client reports it, and doesn't check again.
pub const CHECK_FAILED: i64 = 1;

/// Why a check failed: the error's message is the response's, and these its causes, in
/// order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFailed {
    pub causes: Vec<String>,
}

/// What the server keeps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub about: About,
    pub projects: Vec<ProjectStatus>,
}

/// One project the server keeps, by root.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectStatus {
    pub root: PathBuf,
    /// How many files, paths and directories its report was computed from; `None` if it
    /// has no report.
    pub inputs: Option<usize>,
    /// How long ago its report was computed.
    pub checked_ago: Option<Duration>,
    /// How many times it was checked, and how many requests were answered by reusing a
    /// report.
    pub checks: u64,
    pub reused: u64,
    /// Whether changes under its root start a check before one is asked for.
    pub watching: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_served_as_it_was_kept_reads_as_checked() {
        let report: Report = serde_json::from_str(
            r#"{"violations": [{"rule": "rust/no-unwrap", "severity": "error", "summary": "No unwrap.",
                "site": {"file": "src/lib.rs", "line": 3}, "bindings": [["File", "src/lib.rs"], ["Line", 3]],
                "status": "new"}],
              "rules": [], "files": {"by_stat": 1, "by_content": 0, "computed": 0},
              "symbols": 2, "facts": 5, "stages": []}"#,
        )
        .expect("a report");
        let answered = Answered {
            report: Serialized::of(&report).expect("serializes"),
            passed: report.passed(),
            answer: Answer::Reused,
            waited: Duration::from_millis(1),
            took: Duration::from_millis(2),
        };
        let line = serde_json::to_string(&answered).expect("serializes");
        let checked: Checked = serde_json::from_str(&line).expect("reads as checked");
        assert_eq!(
            serde_json::to_value(&checked.report).expect("serializes"),
            serde_json::to_value(&report).expect("serializes")
        );
        assert_eq!(checked.answer, Answer::Reused);
        assert_eq!(
            (checked.waited, checked.took),
            (answered.waited, answered.took)
        );
    }

    #[test]
    fn a_report_served_as_json_prints_as_the_report_would() {
        let report: Report = serde_json::from_str(
            r#"{"violations": [{"rule": "rust/no-unwrap", "severity": "error", "summary": "No unwrap.",
                "site": {"file": "src/lib.rs", "line": 3}, "bindings": [["File", "src/lib.rs"], ["Line", 3]],
                "status": "new"}],
              "rules": [], "files": {"by_stat": 1, "by_content": 0, "computed": 0},
              "symbols": 2, "facts": 5, "stages": []}"#,
        )
        .expect("a report");
        let answered = Answered {
            report: Serialized::json(&report).expect("serializes"),
            passed: report.passed(),
            answer: Answer::Checked,
            waited: Duration::from_millis(1),
            took: Duration::from_millis(2),
        };
        let line = serde_json::to_string(&answered).expect("serializes");
        let checked: CheckedJson = serde_json::from_str(&line).expect("reads as JSON");
        assert!(!checked.passed);
        let served = semguard_check::json::Served {
            answer: checked.answer.as_str(),
            waited: checked.waited,
            took: checked.took,
        };
        let mut printed = Vec::new();
        semguard_check::json::write_served(&mut printed, &checked.report, &served).expect("writes");
        let mut written = Vec::new();
        semguard_check::json::write(&mut written, &report, Some(&served)).expect("writes");
        assert_eq!(
            String::from_utf8(printed).expect("UTF-8"),
            String::from_utf8(written).expect("UTF-8")
        );
    }
}
