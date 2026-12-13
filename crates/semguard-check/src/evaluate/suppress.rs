//! Inline violation suppressions (`semguard: -<rule>` and `semguard-file: -<rule>`).
//!
//! Recognizes suppression comments across every supported language's comment syntax
//! (`//`, `#`, `--`, `%`, `/* ... */`, `(* ... *)`, `{- ... -}`, `/- ... -/`).
//! Rules allow suppressions by default. `% semguard-ignore: reason` requires a non-empty
//! reason; `% semguard-ignore: never` rejects line and file suppression comments.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use semguard_cache::{Digest, FileCache, Inputs, Inspected};
use serde::{Deserialize, Serialize};

use crate::evaluate::Violation;
use crate::rules::{IgnorePolicy, Rule};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Target {
    File,
    Line(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Suppression {
    rule: String,
    reason: String,
    target: Target,
}

const KEPT_KEY: &str = "suppressions-v1";

/// Cached parsed suppression directives by file path and content digest.
/// Separates files with no directives (`clean`) from those with directives (`entries`)
/// so large repositories avoid storing empty vectors for tens of thousands of files.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct KeptSuppressions {
    clean: FxHashMap<String, Digest>,
    entries: FxHashMap<String, (Digest, Vec<Suppression>)>,
}

impl KeptSuppressions {
    fn get(&self, file: &str, digest: Digest) -> Option<Vec<Suppression>> {
        if self.clean.get(file) == Some(&digest) {
            return Some(Vec::new());
        }
        let (kept_digest, list) = self.entries.get(file)?;
        (*kept_digest == digest).then(|| list.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Line,
    File,
}

struct ParsedComment<'a> {
    standalone: bool,
    scope: ScopeKind,
    rest: &'a str,
}

struct Pending {
    rule: String,
    reason: String,
}

/// Reads each file with findings at most once, for both the live output and the report.
pub(crate) struct Filter<'a> {
    policies: FxHashMap<&'a str, IgnorePolicy>,
    by_file: Mutex<FxHashMap<String, Vec<Suppression>>>,
    root: &'a Path,
    inputs: &'a Inputs,
    cache: Option<&'a FileCache>,
}

impl<'a> Filter<'a> {
    pub(crate) fn new(rules: &[&'a Rule], root: &'a Path, inputs: &'a Inputs) -> Self {
        Self {
            policies: rules
                .iter()
                .map(|rule| (rule.name.as_str(), rule.ignore))
                .collect(),
            by_file: Mutex::default(),
            root,
            inputs,
            cache: None,
        }
    }

    pub(crate) fn with_cache(mut self, cache: Option<&'a FileCache>) -> Self {
        self.cache = cache;
        self
    }

    /// A suppression forbidden by the rule leaves the violation with an explanatory note.
    pub(crate) fn apply(&self, violations: &mut Vec<Violation>) {
        if violations.is_empty() {
            return;
        }
        let missing: Vec<String> = {
            let by_file = self.by_file.lock().unwrap_or_else(PoisonError::into_inner);
            let mut seen = FxHashSet::default();
            violations
                .iter()
                .filter_map(|violation| violation.site.as_ref().map(|site| &site.file))
                .filter(|file| !by_file.contains_key(file.as_str()) && seen.insert(file.as_str()))
                .cloned()
                .collect()
        };
        if !missing.is_empty() {
            let parsed = self.load_missing(missing);
            let mut by_file = self.by_file.lock().unwrap_or_else(PoisonError::into_inner);
            for (file, suppressions) in parsed {
                by_file.entry(file).or_insert(suppressions);
            }
        }
        let by_file = self.by_file.lock().unwrap_or_else(PoisonError::into_inner);
        violations.retain_mut(|violation| {
            let Some(site) = &violation.site else {
                return true;
            };
            let suppressions = by_file
                .get(site.file.as_str())
                .map_or(&[][..], Vec::as_slice);
            let policy = self
                .policies
                .get(violation.rule.as_str())
                .copied()
                .unwrap_or_default();
            keep_violation(violation, site.line, suppressions, policy)
        });
    }

    fn load_missing(&self, missing: Vec<String>) -> Vec<(String, Vec<Suppression>)> {
        let Some(cache) = self.cache else {
            return missing
                .into_par_iter()
                .map(|file| {
                    let suppressions = self
                        .inputs
                        .read_to_string(&self.root.join(&file))
                        .ok()
                        .map_or_default(|text| parse_file(&text));
                    (file, suppressions)
                })
                .collect();
        };
        let prev: Arc<KeptSuppressions> = cache.kept(KEPT_KEY).unwrap_or_default();
        let loaded: Vec<(String, Vec<Suppression>, Option<Digest>)> = missing
            .into_par_iter()
            .map(|file| {
                let full = self.root.join(&file);
                let Ok(inspected) = cache.inspect(&file, &full, self.inputs) else {
                    return (file, Vec::new(), None);
                };
                let (digest, bytes_opt) = match inspected {
                    Inspected::StatHit { digest } => (digest, None),
                    Inspected::Read { digest, bytes } => (digest, Some(bytes)),
                };
                if let Some(suppressions) = prev.get(&file, digest) {
                    return (file, suppressions, None);
                }
                let bytes = match bytes_opt {
                    Some(bytes) => bytes,
                    None => match self.inputs.read(&full) {
                        Ok(bytes) => bytes,
                        Err(_) => return (file, Vec::new(), None),
                    },
                };
                let text = String::from_utf8_lossy(&bytes);
                (file, parse_file(&text), Some(digest))
            })
            .collect();
        if loaded.iter().any(|(_, _, digest)| digest.is_some()) {
            let mut next = (*prev).clone();
            for (file, suppressions, digest) in &loaded {
                if let Some(digest) = *digest {
                    if suppressions.is_empty() {
                        next.entries.remove(file);
                        next.clean.insert(file.clone(), digest);
                    } else {
                        next.clean.remove(file);
                        next.entries
                            .insert(file.clone(), (digest, suppressions.clone()));
                    }
                }
            }
            cache.keep(KEPT_KEY, next);
            cache.save();
        }
        loaded
            .into_iter()
            .map(|(file, suppressions, _)| (file, suppressions))
            .collect()
    }
}

fn keep_violation(
    violation: &mut Violation,
    line: u32,
    suppressions: &[Suppression],
    policy: IgnorePolicy,
) -> bool {
    let mut matched_bare = false;
    for suppression in suppressions {
        if !matches_violation(suppression, &violation.rule, line) {
            continue;
        }
        match policy {
            IgnorePolicy::Allow => return false,
            IgnorePolicy::RequireReason if !suppression.reason.is_empty() => return false,
            IgnorePolicy::RequireReason => matched_bare = true,
            IgnorePolicy::Never => {
                violation.note = Some(format!(
                    "`{}` cannot be ignored by suppression comments (`semguard-ignore: never`).",
                    violation.rule
                ));
                return true;
            }
        }
    }
    if matched_bare {
        violation.note = Some(format!(
            "`{rule}` requires a reason to be ignored (e.g. `semguard: -{rule} -- <reason>`).",
            rule = violation.rule
        ));
    }
    true
}

fn matches_violation(suppression: &Suppression, rule: &str, line: u32) -> bool {
    if suppression.rule != rule {
        return false;
    }
    match suppression.target {
        Target::File => true,
        Target::Line(target) => target == line,
    }
}

/// Parses every `semguard:` and `semguard-file:` suppression comment in `source`.
fn parse_file(source: &str) -> Vec<Suppression> {
    if !source.contains("semguard") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut pending: Vec<Pending> = Vec::new();

    for (index, raw_line) in source.lines().enumerate() {
        let line_no = u32::try_from(index + 1).unwrap_or(u32::MAX);
        if raw_line.trim().is_empty() {
            pending.clear();
            continue;
        }
        if let Some(comment) = find_directive(raw_line) {
            let parsed = parse_payload(comment.rest);
            if parsed.is_empty() {
                continue;
            }
            if comment.scope == ScopeKind::File {
                for item in parsed {
                    out.push(Suppression {
                        rule: item.rule,
                        reason: item.reason,
                        target: Target::File,
                    });
                }
                continue;
            }
            if comment.standalone {
                pending.extend(parsed);
                continue;
            }
            // Trailing comment on a code line: flush any pending directives onto this line too.
            flush_pending(&mut pending, line_no, &mut out);
            for item in parsed {
                out.push(Suppression {
                    rule: item.rule,
                    reason: item.reason,
                    target: Target::Line(line_no),
                });
            }
            continue;
        }
        flush_pending(&mut pending, line_no, &mut out);
    }

    out
}

fn flush_pending(pending: &mut Vec<Pending>, line_no: u32, out: &mut Vec<Suppression>) {
    for item in pending.drain(..) {
        out.push(Suppression {
            rule: item.rule,
            reason: item.reason,
            target: Target::Line(line_no),
        });
    }
}

/// Finds a `semguard:` or `semguard-file:` directive inside a comment on `line`,
/// ignoring any occurrences inside string literals.
fn find_directive(line: &str) -> Option<ParsedComment<'_>> {
    if !line.contains("semguard") {
        return None;
    }
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'`' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if let Some(body) = comment_body_at(line, i)
            && let Some(parsed) = directive_after_marker(line, i, body)
        {
            return Some(parsed);
        }
        i += 1;
    }
    None
}

fn comment_body_at(line: &str, start: usize) -> Option<&str> {
    let rest = line.get(start..)?;
    if let Some(body) = rest.strip_prefix("//") {
        return Some(body);
    }
    if let Some(body) = rest.strip_prefix("--") {
        return Some(body);
    }
    if let Some(body) = rest.strip_prefix("/*") {
        return Some(body.split("*/").next().unwrap_or(body));
    }
    if let Some(body) = rest.strip_prefix("(*") {
        return Some(body.split("*)").next().unwrap_or(body));
    }
    if let Some(body) = rest.strip_prefix("{-") {
        return Some(body.split("-}").next().unwrap_or(body));
    }
    if let Some(body) = rest.strip_prefix("/-") {
        return Some(body.split("-/").next().unwrap_or(body));
    }
    if let Some(body) = rest.strip_prefix("<#") {
        return Some(body.split("#>").next().unwrap_or(body));
    }
    if let Some(body) = rest.strip_prefix("/+") {
        return Some(body.split("+/").next().unwrap_or(body));
    }
    if let Some(body) = rest.strip_prefix("(;") {
        return Some(body.split(";)").next().unwrap_or(body));
    }
    if let Some(body) = rest.strip_prefix('#') {
        return Some(body);
    }
    if let Some(body) = rest.strip_prefix(';') {
        return Some(body.trim_start_matches(';'));
    }
    if let Some(body) = rest.strip_prefix('!') {
        return Some(body);
    }
    rest.strip_prefix('%')
}

fn directive_after_marker<'a>(
    line: &'a str,
    marker_start: usize,
    body: &'a str,
) -> Option<ParsedComment<'a>> {
    let trimmed = body.trim_start();
    let (scope, rest) = if let Some(rest) = trimmed.strip_prefix("semguard-file:") {
        (ScopeKind::File, rest)
    } else {
        let rest = trimmed.strip_prefix("semguard:")?;
        (ScopeKind::Line, rest)
    };
    let standalone = line[..marker_start].trim().is_empty();
    Some(ParsedComment {
        standalone,
        scope,
        rest,
    })
}

/// Parses `-<rule> [-<rule>...] [-- | : | —] [<reason>]`.
fn parse_payload(rest: &str) -> Vec<Pending> {
    let mut rules: Vec<String> = Vec::new();
    let mut cursor = rest.trim_start();

    while let Some(after_dash) = cursor.strip_prefix('-') {
        if after_dash.starts_with('-') || after_dash.is_empty() {
            break;
        }
        let end = after_dash
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '/'))
            .unwrap_or(after_dash.len());
        if end == 0 {
            break;
        }
        rules.push(after_dash[..end].to_owned());
        cursor = after_dash[end..].trim_start_matches([',', ' ', '\t']);
    }

    if rules.is_empty() {
        return Vec::new();
    }

    let reason = clean_reason(cursor);
    rules
        .into_iter()
        .map(|rule| Pending {
            rule,
            reason: reason.clone(),
        })
        .collect()
}

fn clean_reason(text: &str) -> String {
    let trimmed = text.trim();
    let stripped = trimmed
        .strip_prefix("--")
        .or_else(|| trimmed.strip_prefix('—'))
        .or_else(|| trimmed.strip_prefix(':'))
        .unwrap_or(trimmed);
    stripped.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_next_line_and_trailing_across_comment_styles() {
        let src = "\
// semguard: -rust/no-unwrap
let a = x.unwrap();
let b = y.unwrap(); // semguard: -rust/no-unwrap -- validated earlier
# semguard: -python/no-print: cli output
print(1)
-- semguard: -sql/no-select-star -- small lookup table
SELECT * FROM t;
% semguard: -prolog/no-cut -- deterministic base case
p(X) :- !.
(* semguard: -ocaml/no-ignore -- side effect *)
ignore 1
";
        let got = parse_file(src);
        assert_eq!(
            got,
            vec![
                Suppression {
                    rule: "rust/no-unwrap".to_owned(),
                    reason: String::new(),
                    target: Target::Line(2),
                },
                Suppression {
                    rule: "rust/no-unwrap".to_owned(),
                    reason: "validated earlier".to_owned(),
                    target: Target::Line(3),
                },
                Suppression {
                    rule: "python/no-print".to_owned(),
                    reason: "cli output".to_owned(),
                    target: Target::Line(5),
                },
                Suppression {
                    rule: "sql/no-select-star".to_owned(),
                    reason: "small lookup table".to_owned(),
                    target: Target::Line(7),
                },
                Suppression {
                    rule: "prolog/no-cut".to_owned(),
                    reason: "deterministic base case".to_owned(),
                    target: Target::Line(9),
                },
                Suppression {
                    rule: "ocaml/no-ignore".to_owned(),
                    reason: "side effect".to_owned(),
                    target: Target::Line(11),
                },
            ]
        );
    }

    #[test]
    fn stacks_consecutive_directives_and_breaks_on_blank_line() {
        let src = "\
// semguard: -orphan-rule

// semguard: -rust/no-unwrap -- checked above
// semguard: -env-chokepoint -- bootstrap only
let key = std::env::var(\"K\").unwrap();
";
        let got = parse_file(src);
        assert_eq!(
            got,
            vec![
                Suppression {
                    rule: "rust/no-unwrap".to_owned(),
                    reason: "checked above".to_owned(),
                    target: Target::Line(5),
                },
                Suppression {
                    rule: "env-chokepoint".to_owned(),
                    reason: "bootstrap only".to_owned(),
                    target: Target::Line(5),
                },
            ]
        );
    }

    #[test]
    fn parses_multiple_rules_and_file_scope() {
        let src = "\
// semguard-file: -rust/no-unwrap -- generated file
// semguard: -rule-a -rule-b -- both needed here
foo();
";
        let got = parse_file(src);
        assert_eq!(
            got,
            vec![
                Suppression {
                    rule: "rust/no-unwrap".to_owned(),
                    reason: "generated file".to_owned(),
                    target: Target::File,
                },
                Suppression {
                    rule: "rule-a".to_owned(),
                    reason: "both needed here".to_owned(),
                    target: Target::Line(3),
                },
                Suppression {
                    rule: "rule-b".to_owned(),
                    reason: "both needed here".to_owned(),
                    target: Target::Line(3),
                },
            ]
        );
    }

    #[test]
    fn ignores_directive_inside_string_literal() {
        let src = "let msg = \"// semguard: -rust/no-unwrap\";\nfoo.unwrap();\n";
        assert_eq!(parse_file(src), []);
    }

    #[test]
    fn never_rejects_line_and_file_comments_even_with_a_reason() {
        for (marker, close) in [
            ("//", ""),
            ("#", ""),
            ("--", ""),
            ("%", ""),
            ("/*", "*/"),
            ("(*", "*)"),
            ("{-", "-}"),
            ("/-", "-/"),
        ] {
            for directive in ["semguard", "semguard-file"] {
                for reason in ["", " -- intentional exception"] {
                    let source = format!("{marker} {directive}: -guard{reason} {close}\nrun();\n");
                    let suppressions = parse_file(&source);
                    let mut violation = Violation {
                        rule: "guard".to_owned(),
                        severity: crate::Severity::Deny,
                        summary: "Keep the invariant.".to_owned(),
                        site: Some(crate::Site::at_line("source".to_owned(), 2)),
                        bindings: Vec::new(),
                        file_scoped: false,
                        status: crate::Status::New,
                        note: None,
                    };
                    assert!(
                        keep_violation(&mut violation, 2, &suppressions, IgnorePolicy::Never),
                        "{source}"
                    );
                    assert!(
                        violation
                            .note
                            .as_deref()
                            .is_some_and(|note| note.contains("cannot be ignored")),
                        "{source}"
                    );
                    // The same comment still works for an ordinary pack rule.
                    assert!(
                        !keep_violation(&mut violation, 2, &suppressions, IgnorePolicy::Allow),
                        "{source}"
                    );
                }
            }
        }
    }

    #[test]
    fn never_adds_a_note_only_for_an_attempt_to_suppress_this_finding() {
        let mut violation = Violation {
            rule: "guard".to_owned(),
            severity: crate::Severity::Deny,
            summary: "Keep the invariant.".to_owned(),
            site: Some(crate::Site::at_line("source".to_owned(), 2)),
            bindings: Vec::new(),
            file_scoped: false,
            status: crate::Status::New,
            note: None,
        };
        for source in [
            "// No suppression.\nrun();\n",
            "// semguard: -other\nrun();\n",
            "first();\nrun();\n// semguard: -guard\nnext();\n",
        ] {
            assert!(keep_violation(
                &mut violation,
                2,
                &parse_file(source),
                IgnorePolicy::Never
            ));
            assert_eq!(violation.note, None);
        }
        let source = "// semguard-file: -guard\n// semguard: -guard -- another reason\nrun();\n";
        assert!(keep_violation(
            &mut violation,
            3,
            &parse_file(source),
            IgnorePolicy::Never
        ));
    }

    #[test]
    fn require_reason_rejects_bare_suppression_with_note() {
        let mut violation = Violation {
            rule: "env-chokepoint".to_owned(),
            severity: crate::Severity::Deny,
            summary: "Only config reads env.".to_owned(),
            site: Some(crate::Site::at_line("src/lib.rs".to_owned(), 2)),
            bindings: Vec::new(),
            file_scoped: false,
            status: crate::Status::New,
            note: None,
        };
        let bare = vec![Suppression {
            rule: "env-chokepoint".to_owned(),
            reason: String::new(),
            target: Target::Line(2),
        }];
        assert!(keep_violation(
            &mut violation,
            2,
            &bare,
            IgnorePolicy::RequireReason
        ));
        assert!(
            violation
                .note
                .as_deref()
                .is_some_and(|n| n.contains("requires a reason"))
        );

        let with_reason = vec![Suppression {
            rule: "env-chokepoint".to_owned(),
            reason: "bootstrap".to_owned(),
            target: Target::Line(2),
        }];
        assert!(!keep_violation(
            &mut violation,
            2,
            &with_reason,
            IgnorePolicy::RequireReason
        ));
    }
}
