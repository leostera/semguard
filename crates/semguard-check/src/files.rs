//! Rules that read a file's syntax (RFD0005 for TypeScript, RFD0008 for Rust), checked
//! one file at a time: such a rule sees that file's facts alone, and what it finds is
//! kept, never the syntax. A file's syntax means nothing outside it; what files share is
//! the project's other facts, which rules of the project join.

mod prereq;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use datafox::{DatafoxEnvironment, NumberedFacts, PlanningCache};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use semguard_cache::Digest;
use semguard_graph::FactSet;
use semguard_lang_ts::{CoreGroups, Extraction, Syntax, SyntaxGroups};
use serde::{Deserialize, Serialize};

use crate::evaluate::stream::Stream;
use crate::evaluate::{Binding, EvalError, Site, Status, Store, Violation};
use crate::rules::{Language, Library, Rule, Scope};
use prereq::RulePrereq;

/// One answer to a rule, and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The answer's variables, in the order the rule names them.
    pub bindings: Vec<(String, Binding)>,
    pub site: Option<Site>,
}

impl Answer {
    fn violation(&self, rule: &Rule) -> Violation {
        Violation {
            rule: rule.name.clone(),
            severity: rule.severity,
            summary: rule.summary.clone(),
            site: self.site.clone(),
            bindings: self.bindings.clone(),
            file_scoped: true,
            status: Status::New,
            note: None,
        }
    }
}

/// The rules of a check that read one file at a time, and the library they read.
pub struct FileChecks<'a> {
    library: &'a Library,
    stream: Option<&'a Stream<'a>>,
    rules: Vec<&'a Rule>,
    prereqs: Vec<RulePrereq>,
    /// What every file is evaluated in: its planning cache plans each body once.
    environment: DatafoxEnvironment,
    /// Each rule's key: what it finds in a file is kept under it.
    keys: Vec<String>,
    /// How long the library took, then each rule, over every file, in nanoseconds.
    took: Vec<AtomicU64>,
}

impl<'a> FileChecks<'a> {
    /// The checks of those of `rules` that read one `language` file at a time, in files
    /// extracted by this version of its extractor.
    #[must_use]
    pub fn new(library: &'a Library, rules: &[&'a Rule], language: Language) -> Self {
        let extractor = match language {
            Language::TypeScript => semguard_lang_ts::extractor_key(),
            Language::Rust => semguard_lang_rust::extractor_key(),
            Language::Swift => semguard_lang::extractor_key::<semguard_lang_swift::Swift>(),
            Language::CSharp => semguard_lang::extractor_key::<semguard_lang_csharp::CSharp>(),
            Language::Python => semguard_lang::extractor_key::<semguard_lang_python::Python>(),
            Language::Grammar(grammar) => grammar.extractor_key(),
        };
        let rules: Vec<&Rule> = rules
            .iter()
            .copied()
            .filter(|rule| rule.scope == Scope::File(language))
            .collect();
        let keys = rules
            .iter()
            .map(|rule| {
                Digest::of_parts([
                    b"file-answer/3".as_slice(),
                    rule.digest.as_ref(),
                    extractor.as_bytes(),
                ])
                .to_string()
            })
            .collect();
        let prereqs = rules
            .iter()
            .map(|rule| RulePrereq::for_rule(rule, library))
            .collect();
        let took = (0..=rules.len()).map(|_| AtomicU64::new(0)).collect();
        let environment = DatafoxEnvironment::builder()
            .with_planning_cache(PlanningCache::unbounded())
            .build();
        Self {
            library,
            stream: None,
            rules,
            prereqs,
            environment,
            keys,
            took,
        }
    }

    pub(crate) fn streaming(mut self, stream: Option<&'a Stream<'a>>) -> Self {
        self.stream = stream;
        self
    }

    pub(crate) const fn is_streaming(&self) -> bool {
        self.stream.is_some()
    }

    pub(crate) fn report_file(&self, found: &[Vec<Answer>]) {
        if let Some(stream) = self.stream {
            stream.found(
                self.rules.iter().zip(found).flat_map(|(rule, answers)| {
                    answers.iter().map(|answer| answer.violation(rule))
                }),
            );
        }
    }

    pub(crate) fn report_rule(&self, rule: &Rule, found: &[Answer]) {
        if let Some(stream) = self.stream {
            stream.found(found.iter().map(|answer| answer.violation(rule)));
        }
    }

    pub(crate) fn rules(&self) -> &[&'a Rule] {
        &self.rules
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether files are extracted with their syntax: only the syntax groups read by
    /// the active rules, plus source spans when any rule has a focus.
    #[must_use]
    pub fn syntax(&self) -> Syntax {
        if self.is_empty() {
            Syntax::Unwanted
        } else {
            let source_spans = self
                .rules
                .iter()
                .any(|rule| rule.focuses.iter().any(Option::is_some));
            let relations = self
                .rules
                .iter()
                .flat_map(|rule| rule.relations.iter().map(String::as_str));
            Syntax::Only(SyntaxGroups::for_relations(relations, source_spans))
        }
    }

    /// How files are extracted for these checks: with only the syntax groups their rules read.
    #[must_use]
    pub fn extraction(&self) -> Extraction {
        Extraction {
            syntax: self.syntax(),
        }
    }

    /// The minimal non-syntax TypeScript phases needed by these file checks alone.
    #[must_use]
    pub fn core_groups(&self) -> CoreGroups {
        let relations = self
            .rules
            .iter()
            .flat_map(|rule| rule.relations.iter().map(String::as_str));
        CoreGroups::for_relations(relations, self.syntax().groups())
    }

    /// Each rule's key, in the order [`Self::check`] answers them.
    #[must_use]
    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    /// The rule whose key `key` is.
    #[must_use]
    pub fn rule_of(&self, key: &str) -> Option<&'a Rule> {
        let at = self.keys.iter().position(|known| known == key)?;
        Some(self.rules[at])
    }

    /// What each rule finds in `facts`, one file's, in the order of [`Self::keys`].
    ///
    /// # Errors
    /// If the library or a rule can't be evaluated.
    pub fn check(&self, facts: &FactSet) -> Result<Vec<Vec<Answer>>, EvalError> {
        let store = Store::new(facts, &self.rules).with_environment(self.environment.clone());
        self.check_store(store, None, true)
    }

    /// Like [`Self::check`], evaluating rules sequentially on the caller's thread.
    ///
    /// # Errors
    /// If the library or a rule can't be evaluated.
    pub fn check_serial(&self, facts: &FactSet) -> Result<Vec<Vec<Answer>>, EvalError> {
        let store = Store::new(facts, &self.rules).with_environment(self.environment.clone());
        self.check_store(store, None, false)
    }

    pub(crate) fn check_indexed(
        &self,
        facts: &FactSet,
    ) -> Result<Vec<Vec<(usize, Answer)>>, EvalError> {
        let store = Store::new(facts, &self.rules).with_environment(self.environment.clone());
        self.check_store_indexed(store, None, true)
    }

    /// What each rule finds in pre-numbered `facts` of one file (e.g., full-AST small
    /// facts), in the order of [`Self::keys`].
    ///
    /// # Errors
    /// If the library or a rule can't be evaluated.
    pub fn check_numbered(
        &self,
        facts: NumberedFacts,
        file: &str,
        definitions: Vec<(Arc<str>, u32)>,
    ) -> Result<Vec<Vec<Answer>>, EvalError> {
        self.check_numbered_with_strings(facts, file, definitions, None, true)
    }

    /// Like [`Self::check_numbered`], accepting optional emitted string hashes for sound
    /// prerequisite pre-filtering and choosing between parallel or serial rule evaluation.
    ///
    /// # Errors
    /// If the library or a rule can't be evaluated.
    pub fn check_numbered_with_strings(
        &self,
        facts: NumberedFacts,
        file: &str,
        definitions: Vec<(Arc<str>, u32)>,
        string_hashes: Option<&FxHashSet<u64>>,
        parallel_rules: bool,
    ) -> Result<Vec<Vec<Answer>>, EvalError> {
        let defs: FxHashMap<Arc<str>, Site> = definitions
            .into_iter()
            .map(|(symbol, line)| (symbol, Site::at_line(file.to_owned(), line)))
            .collect();
        let store = Store::from_numbered(facts, defs).with_environment(self.environment.clone());
        self.check_store(store, string_hashes, parallel_rules)
    }

    fn check_store(
        &self,
        store: Store,
        string_hashes: Option<&FxHashSet<u64>>,
        parallel_rules: bool,
    ) -> Result<Vec<Vec<Answer>>, EvalError> {
        Ok(self
            .check_store_indexed(store, string_hashes, parallel_rules)?
            .into_iter()
            .map(|answers| answers.into_iter().map(|(_, answer)| answer).collect())
            .collect())
    }

    fn check_store_indexed(
        &self,
        mut store: Store,
        string_hashes: Option<&FxHashSet<u64>>,
        parallel_rules: bool,
    ) -> Result<Vec<Vec<(usize, Answer)>>, EvalError> {
        // Pre-filter rules whose required base-store string constants are absent from the
        // file before evaluating the library, so library predicates only needed by skipped
        // rules are never computed on this file.
        let string_ok: Vec<bool> = self
            .prereqs
            .iter()
            .map(|prereq| prereq.strings_satisfied(string_hashes))
            .collect();
        let active_rules: Vec<&Rule> = self
            .rules
            .iter()
            .zip(&string_ok)
            .filter_map(|(&rule, &ok)| ok.then_some(rule))
            .collect();
        let started = Instant::now();
        if !active_rules.is_empty() {
            store.evaluate_library(self.library, &active_rules)?;
        }
        self.add(0, started);
        // A rule only reads the store, so a single-file check fans its rules across cores;
        // multi-file batches already saturate cores across files and run rules serially per
        // file so each worker holds only one Store in memory at a time.
        let store = &store;
        let run_rule = |(at, rule): (usize, &&Rule)| {
            if !string_ok[at] || !store.has_all_predicates(&self.prereqs[at].must_predicates) {
                return Ok(Vec::new());
            }
            let started = Instant::now();
            let answers = store
                .answers_by_query(rule)?
                .into_iter()
                .map(|(query_index, bindings)| {
                    (
                        query_index,
                        Answer {
                            site: store.site(&bindings),
                            bindings,
                        },
                    )
                })
                .collect();
            self.add(at + 1, started);
            Ok(answers)
        };
        if parallel_rules {
            self.rules.par_iter().enumerate().map(run_rule).collect()
        } else {
            self.rules.iter().enumerate().map(run_rule).collect()
        }
    }

    fn add(&self, at: usize, started: Instant) {
        let nanos = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.took[at].fetch_add(nanos, Ordering::Relaxed);
    }

    /// How long the library and each rule took, over every file checked: `files.library`,
    /// then `files.<rule>`. Files are checked at once, so these are the time of all of
    /// them, not how long a check waited.
    #[must_use]
    pub fn took(&self) -> Vec<(String, Duration)> {
        let names = std::iter::once("library").chain(self.rules.iter().map(|r| r.name.as_str()));
        names
            .zip(&self.took)
            .map(|(name, took)| {
                let nanos = took.load(Ordering::Relaxed);
                (format!("files.{name}"), Duration::from_nanos(nanos))
            })
            .collect()
    }
}

/// What the rules that read one file at a time found, by rule's name.
#[derive(Debug, Clone, Default)]
pub struct Checked {
    pub found: Vec<(String, Answer)>,
    /// As [`FileChecks::took`].
    pub took: Vec<(String, Duration)>,
}

impl Checked {
    /// Adds what `other` found, and how long it took.
    pub fn extend(&mut self, other: Self) {
        self.found.extend(other.found);
        self.took.extend(other.took);
    }

    /// What those of `rules` found, as violations.
    #[must_use]
    pub fn violations(&self, rules: &[&Rule]) -> Vec<Violation> {
        let by_name: rustc_hash::FxHashMap<&str, &Rule> = rules
            .iter()
            .map(|rule| (rule.name.as_str(), *rule))
            .collect();
        self.found
            .iter()
            .filter_map(|(name, answer)| {
                let rule = by_name.get(name.as_str())?;
                Some(answer.violation(rule))
            })
            .collect()
    }

    /// Adds what each of `checks`' rules found in one file, in the order of its keys.
    pub fn add(&mut self, checks: &FileChecks<'_>, found: Vec<Vec<Answer>>) {
        for (rule, answers) in checks.rules.iter().zip(found) {
            for answer in answers {
                self.found.push((rule.name.clone(), answer));
            }
        }
    }
}

/// An answer as it's kept: postcard can't read [`Binding`]'s untagged form back.
#[derive(Serialize, Deserialize)]
struct Kept {
    bindings: Vec<(String, KeptBinding)>,
    site: Option<Site>,
}

#[derive(Serialize, Deserialize)]
enum KeptBinding {
    Str(String),
    Int(i64),
}

/// `answers` as they're kept: nothing for none.
#[must_use]
pub fn encode(answers: &[Answer]) -> Vec<u8> {
    if answers.is_empty() {
        return Vec::new();
    }
    let kept: Vec<Kept> = answers
        .iter()
        .map(|answer| Kept {
            bindings: answer
                .bindings
                .iter()
                .map(|(name, value)| {
                    let value = match value {
                        Binding::Str(text) => KeptBinding::Str(text.clone()),
                        Binding::Int(number) => KeptBinding::Int(*number),
                    };
                    (name.clone(), value)
                })
                .collect(),
            site: answer.site.clone(),
        })
        .collect();
    postcard::to_stdvec(&kept).unwrap_or_default()
}

/// The answers [`encode`] kept as `bytes`; none if they can't be read.
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<Vec<Answer>> {
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    let kept: Vec<Kept> = postcard::from_bytes(bytes).ok()?;
    let answers = kept
        .into_iter()
        .map(|kept| Answer {
            bindings: kept
                .bindings
                .into_iter()
                .map(|(name, value)| {
                    let value = match value {
                        KeptBinding::Str(text) => Binding::Str(text),
                        KeptBinding::Int(number) => Binding::Int(number),
                    };
                    (name, value)
                })
                .collect(),
            site: kept.site,
        })
        .collect();
    Some(answers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_kept_and_read_back() {
        let answers = vec![Answer {
            bindings: vec![
                ("File".to_owned(), Binding::Str("src/a.ts".to_owned())),
                ("Line".to_owned(), Binding::Int(3)),
            ],
            site: Some(Site::at_line("src/a.ts".to_owned(), 3)),
        }];
        assert_eq!(decode(&encode(&answers)), Some(answers));
        assert_eq!(encode(&[]).len(), 0, "nothing found is kept as nothing");
        assert_eq!(decode(&[]), Some(Vec::new()));
        assert_eq!(decode(b"\xff\xff"), None);
    }
}
