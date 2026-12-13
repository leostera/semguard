//! SARIF 2.1.0 output for GitHub Code Scanning, GitLab SAST, and IDE SARIF viewers.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io;

use semguard_cache::Digest;
use semguard_check::{Report, RuleInfo, Severity, Site, Violation};
use serde::Serialize;

use super::{new_violations, shown_bindings};

const SARIF_SCHEMA: &str = "https://json.schemastore.org/sarif-2.1.0.json";
const SARIF_VERSION: &str = "2.1.0";
const INFORMATION_URI: &str = "https://semguard.leostera.dev";

/// Writes `report` as a SARIF 2.1.0 log JSON object followed by a newline.
///
/// # Errors
/// If writing to `out` fails.
pub fn write(out: &mut impl io::Write, report: &Report) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &SarifLog::of(report))?;
    writeln!(out)
}

#[derive(Serialize)]
struct SarifLog<'a> {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: [SarifRun<'a>; 1],
}

impl<'a> SarifLog<'a> {
    fn of(report: &'a Report) -> Self {
        let rule_index: HashMap<&str, usize> = report
            .rules
            .iter()
            .enumerate()
            .map(|(index, rule)| (rule.name.as_str(), index))
            .collect();
        let rules = report.rules.iter().map(SarifRule::of).collect();
        let results = new_violations(report)
            .map(|violation| {
                SarifResult::of(violation, rule_index.get(violation.rule.as_str()).copied())
            })
            .collect();
        Self {
            schema: SARIF_SCHEMA,
            version: SARIF_VERSION,
            runs: [SarifRun {
                tool: SarifTool {
                    driver: SarifDriver {
                        name: "semguard",
                        version: env!("CARGO_PKG_VERSION"),
                        information_uri: INFORMATION_URI,
                        rules,
                    },
                },
                results,
            }],
        }
    }
}

#[derive(Serialize)]
struct SarifRun<'a> {
    tool: SarifTool<'a>,
    results: Vec<SarifResult<'a>>,
}

#[derive(Serialize)]
struct SarifTool<'a> {
    driver: SarifDriver<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifDriver<'a> {
    name: &'static str,
    version: &'static str,
    information_uri: &'static str,
    rules: Vec<SarifRule<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRule<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    short_description: Option<SarifMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_description: Option<SarifMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    help: Option<SarifMessage<'a>>,
    default_configuration: SarifConfig,
}

impl<'a> SarifRule<'a> {
    fn of(rule: &'a RuleInfo) -> Self {
        let summary = (!rule.summary.is_empty()).then_some(rule.summary.as_str());
        let help = (!rule.help.is_empty()).then_some(rule.help.as_str());
        Self {
            id: &rule.name,
            short_description: summary.map(SarifMessage::borrowed),
            full_description: help.map(SarifMessage::borrowed),
            help: help.or(summary).map(SarifMessage::borrowed),
            default_configuration: SarifConfig {
                level: config_level(rule.severity),
            },
        }
    }
}

#[derive(Serialize)]
struct SarifConfig {
    level: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifResult<'a> {
    rule_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    rule_index: Option<usize>,
    level: &'static str,
    message: SarifMessage<'a>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locations: Vec<SarifLocation>,
    partial_fingerprints: BTreeMap<&'static str, String>,
}

impl<'a> SarifResult<'a> {
    fn of(violation: &'a Violation, rule_index: Option<usize>) -> Self {
        let mut message = if violation.summary.is_empty() {
            violation.rule.clone()
        } else {
            violation.summary.clone()
        };
        let shown = shown_bindings(violation);
        if !shown.is_empty() {
            let _ = write!(message, " ({})", shown.join(", "));
        }
        if let Some(note) = &violation.note
            && !note.is_empty()
        {
            let _ = write!(message, "\n{note}");
        }
        let locations = violation
            .site
            .as_ref()
            .map(SarifLocation::of)
            .into_iter()
            .collect();
        let mut partial_fingerprints = BTreeMap::new();
        partial_fingerprints.insert("semguard/v1", fingerprint(violation));
        Self {
            rule_id: &violation.rule,
            rule_index,
            level: result_level(violation.severity),
            message: SarifMessage::owned(message),
            locations,
            partial_fingerprints,
        }
    }
}

#[derive(Serialize)]
struct SarifMessage<'a> {
    text: Cow<'a, str>,
}

impl<'a> SarifMessage<'a> {
    const fn borrowed(text: &'a str) -> Self {
        Self {
            text: Cow::Borrowed(text),
        }
    }

    const fn owned(text: String) -> Self {
        Self {
            text: Cow::Owned(text),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifLocation {
    physical_location: SarifPhysicalLocation,
}

impl SarifLocation {
    fn of(site: &Site) -> Self {
        Self {
            physical_location: SarifPhysicalLocation {
                artifact_location: SarifArtifactLocation {
                    uri: normalize_uri(&site.file),
                },
                region: SarifRegion::of(site),
            },
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifPhysicalLocation {
    artifact_location: SarifArtifactLocation,
    #[serde(skip_serializing_if = "Option::is_none")]
    region: Option<SarifRegion>,
}

#[derive(Serialize)]
struct SarifArtifactLocation {
    uri: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SarifRegion {
    start_line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_column: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_column: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    snippet: Option<SarifArtifactContent>,
}

impl SarifRegion {
    fn of(site: &Site) -> Option<Self> {
        if let Some(span) = &site.span {
            let start_line = span.start.line.max(1);
            let start_column = span.start.column.max(1);
            let end_line = span.end.line.max(start_line);
            let end_column = (end_line > start_line || span.end.column > start_column)
                .then(|| span.end.column.max(1));
            let snippet = (!span.snippet.is_empty()).then(|| SarifArtifactContent {
                text: span.snippet.clone(),
            });
            return Some(Self {
                start_line,
                start_column: Some(start_column),
                end_line: Some(end_line),
                end_column,
                snippet,
            });
        }
        (site.line > 0).then_some(Self {
            start_line: site.line,
            start_column: None,
            end_line: None,
            end_column: None,
            snippet: None,
        })
    }
}

#[derive(Serialize)]
struct SarifArtifactContent {
    text: String,
}

const fn config_level(severity: Severity) -> &'static str {
    match severity {
        Severity::Deny => "error",
        Severity::Warn => "warning",
        Severity::Off => "none",
    }
}

const fn result_level(severity: Severity) -> &'static str {
    match severity {
        Severity::Deny => "error",
        Severity::Warn | Severity::Off => "warning",
    }
}

/// Normalizes a project-relative file path into a SARIF relative URI reference.
fn normalize_uri(path: &str) -> String {
    let mut normalized = path.replace('\\', "/");
    while let Some(stripped) = normalized.strip_prefix("./") {
        normalized = stripped.to_owned();
    }
    let mut uri = String::with_capacity(normalized.len());
    for ch in normalized.chars() {
        match ch {
            '%' => uri.push_str("%25"),
            ' ' => uri.push_str("%20"),
            '#' => uri.push_str("%23"),
            '?' => uri.push_str("%3F"),
            _ => uri.push(ch),
        }
    }
    uri
}

/// Stable line-number-independent fingerprint when a snippet or symbol binding exists,
/// falling back to the line number only when nothing else identifies the finding.
fn fingerprint(violation: &Violation) -> String {
    let mut parts: Vec<String> = vec![violation.rule.clone()];
    if let Some(site) = &violation.site {
        parts.push(normalize_uri(&site.file));
    }
    if let Some(snippet) = violation
        .site
        .as_ref()
        .and_then(|site| site.span.as_ref())
        .map(|span| span.snippet.as_str())
        .filter(|snippet| !snippet.is_empty())
    {
        parts.push(format!("snippet:{snippet}"));
    } else {
        let mut has_non_line = false;
        for (name, value) in &violation.bindings {
            if name != "File" && name != "Line" {
                parts.push(format!("{name}={value}"));
                has_non_line = true;
            }
        }
        if !has_non_line && let Some(site) = &violation.site {
            parts.push(format!("line:{}", site.line));
        }
    }
    let refs: Vec<&[u8]> = parts.iter().map(String::as_bytes).collect();
    Digest::of_parts(refs).short(32)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use semguard_check::rules::IgnorePolicy;
    use semguard_check::{Binding, Position, SourceSpan, Stages, Status};
    use serde_json::Value;

    use super::*;

    fn sample_report() -> Report {
        Report {
            violations: vec![
                Violation {
                    rule: "typescript/no-debugger".to_owned(),
                    severity: Severity::Deny,
                    summary: "No `debugger` statements left in code.".to_owned(),
                    site: Some(Site {
                        file: "./src/my file.ts".to_owned(),
                        line: 4,
                        span: Some(SourceSpan {
                            start: Position { line: 4, column: 3 },
                            end: Position {
                                line: 4,
                                column: 12,
                            },
                            snippet: "debugger;".to_owned(),
                        }),
                    }),
                    bindings: vec![
                        (
                            "File".to_owned(),
                            Binding::Str("./src/my file.ts".to_owned()),
                        ),
                        ("Line".to_owned(), Binding::Int(4)),
                    ],
                    file_scoped: true,
                    status: Status::New,
                    note: None,
                },
                Violation {
                    rule: "env-chokepoint".to_owned(),
                    severity: Severity::Warn,
                    summary: "Only config reads env.".to_owned(),
                    site: Some(Site::at_line("src\\app.rs".to_owned(), 12)),
                    bindings: vec![
                        ("From".to_owned(), Binding::Str("app::main".to_owned())),
                        ("File".to_owned(), Binding::Str("src\\app.rs".to_owned())),
                        ("Line".to_owned(), Binding::Int(12)),
                    ],
                    file_scoped: false,
                    status: Status::New,
                    note: Some("inline ignore requires a reason".to_owned()),
                },
                Violation {
                    rule: "typescript/no-debugger".to_owned(),
                    severity: Severity::Deny,
                    summary: "No `debugger` statements left in code.".to_owned(),
                    site: Some(Site::at_line("src/old.ts".to_owned(), 2)),
                    bindings: Vec::new(),
                    file_scoped: true,
                    status: Status::Baselined,
                    note: None,
                },
            ],
            rules: vec![
                RuleInfo {
                    name: "typescript/no-debugger".to_owned(),
                    severity: Severity::Deny,
                    summary: "No `debugger` statements left in code.".to_owned(),
                    help: "Remove vestigial debug statements.".to_owned(),
                    path: PathBuf::from("packs/typescript/rules/no-debugger.dl"),
                    ignore: IgnorePolicy::default(),
                },
                RuleInfo {
                    name: "env-chokepoint".to_owned(),
                    severity: Severity::Warn,
                    summary: "Only config reads env.".to_owned(),
                    help: String::new(),
                    path: PathBuf::from(".semguard/rules/env-chokepoint.dl"),
                    ignore: IgnorePolicy::default(),
                },
            ],
            gone: Vec::new(),
            #[expect(
                clippy::default_trait_access,
                reason = "FileStats is not re-exported by semguard-check"
            )]
            files: Default::default(),
            symbols: 0,
            facts: 0,
            stages: Stages::default(),
            by_rule: Stages::default(),
        }
    }

    #[test]
    fn renders_sarif_2_1_0_with_rules_regions_fingerprints_and_omits_baselined() {
        let report = sample_report();
        let mut buf = Vec::new();
        write(&mut buf, &report).unwrap();
        let parsed: Value = serde_json::from_slice(&buf).unwrap();

        assert_eq!(parsed["$schema"], SARIF_SCHEMA);
        assert_eq!(parsed["version"], "2.1.0");
        let run = &parsed["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], "semguard");
        assert_eq!(run["tool"]["driver"]["rules"].as_array().unwrap().len(), 2);
        assert_eq!(
            run["tool"]["driver"]["rules"][0]["id"],
            "typescript/no-debugger"
        );
        assert_eq!(
            run["tool"]["driver"]["rules"][0]["defaultConfiguration"]["level"],
            "error"
        );
        assert_eq!(
            run["tool"]["driver"]["rules"][1]["help"]["text"],
            "Only config reads env."
        );

        let results = run["results"].as_array().unwrap();
        assert_eq!(results.len(), 2, "baselined findings must be omitted");

        let first = &results[0];
        assert_eq!(first["ruleId"], "typescript/no-debugger");
        assert_eq!(first["ruleIndex"], 0);
        assert_eq!(first["level"], "error");
        assert_eq!(
            first["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "src/my%20file.ts"
        );
        assert_eq!(
            first["locations"][0]["physicalLocation"]["region"]["startLine"],
            4
        );
        assert_eq!(
            first["locations"][0]["physicalLocation"]["region"]["startColumn"],
            3
        );
        assert_eq!(
            first["locations"][0]["physicalLocation"]["region"]["endLine"],
            4
        );
        assert_eq!(
            first["locations"][0]["physicalLocation"]["region"]["endColumn"],
            12
        );
        assert_eq!(
            first["locations"][0]["physicalLocation"]["region"]["snippet"]["text"],
            "debugger;"
        );
        assert_eq!(
            first["partialFingerprints"]["semguard/v1"]
                .as_str()
                .unwrap()
                .len(),
            32
        );

        let second = &results[1];
        assert_eq!(second["ruleId"], "env-chokepoint");
        assert_eq!(second["ruleIndex"], 1);
        assert_eq!(second["level"], "warning");
        assert_eq!(
            second["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "src/app.rs"
        );
        assert_eq!(
            second["locations"][0]["physicalLocation"]["region"]["startLine"],
            12
        );
        assert!(second["locations"][0]["physicalLocation"]["region"]["startColumn"].is_null());
        assert!(
            second["message"]["text"]
                .as_str()
                .unwrap()
                .contains("From: app::main")
        );
        assert!(
            second["message"]["text"]
                .as_str()
                .unwrap()
                .contains("inline ignore requires a reason")
        );
    }

    #[test]
    fn fingerprint_stays_stable_when_line_moves() {
        let mut a = sample_report().violations.remove(0);
        let mut b = a.clone();
        b.site.as_mut().unwrap().line = 42;
        b.site.as_mut().unwrap().span.as_mut().unwrap().start.line = 42;
        b.site.as_mut().unwrap().span.as_mut().unwrap().end.line = 42;
        assert_eq!(fingerprint(&a), fingerprint(&b));

        a.site.as_mut().unwrap().span.as_mut().unwrap().snippet = "debugger".to_owned();
        assert_ne!(fingerprint(&a), fingerprint(&b));
    }
}
