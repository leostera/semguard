//! Running rules against a project's facts: every answer is a violation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use datafox::{
    DatafoxClient, DatafoxConfig, DatafoxEnvironment, Derived, FactStore, Layered, NumberedFacts,
    Value,
};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use semguard_graph::{FactSet, FactValue};
use serde::{Deserialize, Serialize};

use crate::rules::{Library, Rule};
use crate::severity::Severity;
use crate::store::StoreStorage;

pub(crate) mod stream;
pub(crate) mod suppress;

#[derive(Debug, thiserror::Error)]
#[error("rule `{rule}`: {source}")]
pub struct EvalError {
    pub rule: String,
    pub source: datafox::Error,
}

/// A value a violation binds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Binding {
    Str(String),
    Int(i64),
}

impl std::fmt::Display for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Str(text) => f.write_str(text),
            Self::Int(number) => write!(f, "{number}"),
        }
    }
}

/// Where a violation is in the project, as precisely as its answer identifies it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Site {
    pub file: String,
    pub line: u32,
    #[serde(default)]
    pub span: Option<crate::SourceSpan>,
}

impl Site {
    #[must_use]
    pub const fn at_line(file: String, line: u32) -> Self {
        Self {
            file,
            line,
            span: None,
        }
    }
}

impl std::fmt::Display for Site {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.span {
            Some(span) => write!(f, "{}:{}-{}", self.file, span.start, span.end),
            None => write!(f, "{}:{}", self.file, self.line),
        }
    }
}

/// Whether a violation fails a check.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The baseline doesn't have it: it fails the check if its rule denies.
    #[default]
    New,
    /// The baseline accepts it.
    Baselined,
}

impl Status {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Baselined => "baselined",
        }
    }
}

/// One answer to a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    pub rule: String,
    pub severity: Severity,
    pub summary: String,
    /// The `File` and `Line` the answer binds, else where the first symbol it binds is
    /// defined.
    pub site: Option<Site>,
    /// The answer's variables, in the order the rule names them.
    pub bindings: Vec<(String, Binding)>,
    /// File-rule bindings describe parser internals, not context to print for a fix.
    #[serde(default)]
    pub file_scoped: bool,
    /// Whether it fails the check: new, or accepted by the baseline.
    #[serde(default)]
    pub status: Status,
    /// Optional note explaining e.g. why a bare inline suppression was not applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The facts some rules read, as a datafox store, the library's relations over them, and
/// where each symbol is defined.
pub struct Store {
    storage: StoreStorage,
    /// The library's relations the rules read. For numbered stores, merged into `storage`
    /// once after [`Self::evaluate_library`] so rules don't rebuild a `Layered` wrapper per
    /// rule.
    derived: Derived,
    has_derived: bool,
    definitions: FxHashMap<Arc<str>, Site>,
    /// datafox's builtins, and the plans it may reuse.
    environment: DatafoxEnvironment,
}

impl Store {
    /// The store for `rules`: [`Store::answers`] finds nothing in any relation of semguard's
    /// they don't read, nor in the library's until [`Store::evaluate_library`].
    #[must_use]
    pub fn new(facts: &FactSet, rules: &[&Rule]) -> Self {
        let relations: Vec<&str> = rules
            .iter()
            .flat_map(|rule| rule.relations.iter().map(String::as_str))
            .collect();
        let storage = StoreStorage::from_facts(facts, relations);
        let mut definitions = FxHashMap::default();
        for row in facts.get("defined_at") {
            if let [
                FactValue::Str(symbol),
                FactValue::Str(file),
                FactValue::Int(line),
            ] = row.as_slice()
            {
                let line = u32::try_from(*line).unwrap_or(0);
                definitions.insert(Arc::clone(symbol), Site::at_line(file.to_string(), line));
            }
        }
        Self {
            storage,
            derived: Derived::default(),
            has_derived: false,
            definitions,
            environment: DatafoxEnvironment::new(),
        }
    }

    /// A store built directly from pre-numbered facts (e.g., per-file full-AST facts) and
    /// optional symbol definition sites.
    #[must_use]
    pub fn from_numbered(numbered: NumberedFacts, definitions: FxHashMap<Arc<str>, Site>) -> Self {
        Self {
            storage: StoreStorage::from_numbered(numbered),
            derived: Derived::default(),
            has_derived: false,
            definitions,
            environment: DatafoxEnvironment::new(),
        }
    }

    /// The store, evaluating in `environment`: one whose planning cache many stores share
    /// plans each rule's body once for them all.
    #[must_use]
    pub fn with_environment(mut self, environment: DatafoxEnvironment) -> Self {
        self.environment = environment;
        self
    }

    /// Evaluates the library's relations `rules` read, so their answers see them.
    ///
    /// # Errors
    /// If one can't be evaluated.
    pub fn evaluate_library(
        &mut self,
        library: &Library,
        rules: &[&Rule],
    ) -> Result<(), EvalError> {
        let wanted: Vec<&str> = rules
            .iter()
            .flat_map(|rule| {
                let own = rule.program.rules.iter().flat_map(|r| r.body.iter());
                let read = own.filter_map(|clause| match clause {
                    datafox::Clause::Atom(atom) | datafox::Clause::Negated(atom) => {
                        Some(atom.predicate.as_str())
                    }
                    datafox::Clause::Builtin { .. } => None,
                });
                read.chain(rule.reads.iter().map(String::as_str))
            })
            .filter(|relation| library.arity(relation).is_some())
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let derived = datafox::evaluate_in(
            &self.environment,
            &library.program,
            &self.storage,
            Some(&wanted),
        )
        .map_err(|source| EvalError {
            rule: "the library".to_owned(),
            source,
        })?;
        // For pre-numbered stores, layer the derived library relations onto the base
        // NumberedFacts once so subsequent rules read a single flat NumberedFacts without
        // re-layering on every rule evaluation.
        if matches!(self.storage, StoreStorage::Numbered(_)) {
            let layered = Layered::new(&self.storage, &derived);
            if let Some(merged) = layered.numbered().cloned() {
                self.storage = StoreStorage::from_numbered(merged);
                self.derived = Derived::default();
                self.has_derived = false;
                return Ok(());
            }
        }
        self.derived = derived;
        self.has_derived = true;
        Ok(())
    }

    /// Returns `true` if every `(predicate, arity)` pair has at least one row in this store.
    /// Uses all-`None` patterns with [`FactStore::estimate`] so `NumberedFacts` is never
    /// decoded.
    pub(crate) fn has_all_predicates(&self, predicates: &[(String, usize)]) -> bool {
        let mut pattern: Vec<Option<Value>> = Vec::new();
        for (predicate, arity) in predicates {
            pattern.clear();
            pattern.resize(*arity, None);
            let rows = if self.has_derived {
                Layered::new(&self.storage, &self.derived)
                    .estimate(predicate, &pattern)
                    .rows
            } else {
                self.storage.estimate(predicate, &pattern).rows
            };
            if rows == 0 {
                return false;
            }
        }
        true
    }

    /// Every answer to `rule`'s queries, as variable bindings, each once.
    ///
    /// # Errors
    /// If datafox can't evaluate the rule's program or a query.
    pub fn answers(&self, rule: &Rule) -> Result<Vec<Vec<(String, Binding)>>, EvalError> {
        self.answers_by_query(rule)
            .map(|found| found.into_iter().map(|(_, bindings)| bindings).collect())
    }

    pub(crate) fn answers_by_query(&self, rule: &Rule) -> Result<QueryBindings, EvalError> {
        let failed = |source| EvalError {
            rule: rule.name.clone(),
            source,
        };
        let environment = &self.environment;
        if !self.has_derived {
            if rule.program.facts.is_empty() && rule.program.rules.is_empty() {
                return answers(environment, &self.storage, rule).map_err(failed);
            }
            let own = datafox::evaluate_in(environment, &rule.program, &self.storage, None)
                .map_err(failed)?;
            return answers(environment, &Layered::new(&self.storage, &own), rule).map_err(failed);
        }
        let below = Layered::new(&self.storage, &self.derived);
        if rule.program.facts.is_empty() && rule.program.rules.is_empty() {
            return answers(environment, &below, rule).map_err(failed);
        }
        let own = datafox::evaluate_in(environment, &rule.program, &below, None).map_err(failed)?;
        answers(environment, &Layered::new(&below, &own), rule).map_err(failed)
    }

    pub(crate) fn site(&self, bindings: &[(String, Binding)]) -> Option<Site> {
        let named = |name: &str| {
            bindings
                .iter()
                .find(|(variable, _)| variable == name)
                .map(|(_, value)| value)
        };
        if let (Some(Binding::Str(file)), Some(Binding::Int(line))) = (named("File"), named("Line"))
        {
            return Some(Site::at_line(
                file.clone(),
                u32::try_from(*line).unwrap_or(0),
            ));
        }
        bindings.iter().find_map(|(_, value)| match value {
            Binding::Str(symbol) => self.definitions.get(symbol.as_str()).cloned(),
            Binding::Int(_) => None,
        })
    }
}

pub(crate) type QueryBindings = Vec<(usize, Vec<(String, Binding)>)>;

fn answers<S: FactStore + Sync>(
    environment: &DatafoxEnvironment,
    store: &S,
    rule: &Rule,
) -> Result<QueryBindings, datafox::Error> {
    let config = DatafoxConfig::new(store).with_environment(environment.clone());
    let client = DatafoxClient::new(config)?;
    let mut seen = FxHashSet::default();
    let mut found = Vec::new();
    for (query_index, query) in rule.queries.iter().enumerate() {
        for answer in client.eval(query)? {
            let bindings: Vec<(String, Binding)> = rule
                .variables
                .iter()
                .filter_map(|variable| Some((variable.clone(), binding(answer.lookup(variable)?))))
                .collect();
            if seen.insert(bindings.clone()) {
                found.push((query_index, bindings));
            }
        }
    }
    Ok(found)
}

fn binding(value: &Value) -> Binding {
    match value {
        Value::String(text) => Binding::Str(text.to_string()),
        Value::Integer(number) => Binding::Int(*number),
    }
}

/// What running the rules found, and how long each took.
#[derive(Debug)]
pub struct Evaluated {
    /// Errors first, then by rule, file and line.
    pub violations: Vec<Violation>,
    /// Each rule that ran, in order, and how long it took.
    pub took: Vec<(String, Duration)>,
}

/// Runs every rule that isn't off, and returns its violations. An answer a rule gives
/// twice (from two of its queries) is one violation.
///
/// # Errors
/// If a rule can't be evaluated.
pub fn evaluate(rules: &[&Rule], store: &Store) -> Result<Evaluated, EvalError> {
    evaluate_with(rules, store, None)
}

pub(crate) fn evaluate_with(
    rules: &[&Rule],
    store: &Store,
    stream: Option<&stream::Stream<'_>>,
) -> Result<Evaluated, EvalError> {
    let running: Vec<&Rule> = rules
        .iter()
        .copied()
        .filter(|rule| rule.severity != Severity::Off)
        .collect();
    let answer = |rule: &&Rule| {
        let started = Instant::now();
        let answers = store.answers(rule)?;
        let elapsed = started.elapsed();
        let violations: Vec<_> = answers
            .into_iter()
            .map(|bindings| Violation {
                rule: rule.name.clone(),
                severity: rule.severity,
                summary: rule.summary.clone(),
                site: store.site(&bindings),
                bindings,
                file_scoped: matches!(rule.scope, crate::rules::Scope::File(_)),
                status: Status::New,
                note: None,
            })
            .collect();
        if let Some(stream) = stream {
            stream.found(violations.iter().cloned());
        }
        Ok::<_, EvalError>((violations, elapsed))
    };
    let answered: Vec<_> = running.par_iter().map(answer).collect();
    let mut violations = Vec::new();
    let mut took = Vec::new();
    for (rule, answered) in running.iter().zip(answered) {
        let (found, elapsed) = answered?;
        took.push((rule.name.clone(), elapsed));
        violations.extend(found);
    }
    sort(&mut violations);
    Ok(Evaluated { violations, took })
}

/// Sorts violations as a report has them: errors first, then by rule, file and line.
pub fn sort(violations: &mut [Violation]) {
    violations.sort_by(|a, b| {
        (a.severity, &a.rule, &a.site, &a.bindings).cmp(&(
            b.severity,
            &b.rule,
            &b.site,
            &b.bindings,
        ))
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use semguard_graph::FactSet;

    use super::*;
    use crate::rules::{Library, Relations, parse};

    fn facts() -> FactSet {
        let mut facts = FactSet::new();
        let s = |text: &str| FactValue::from(text);
        facts.insert(
            "ref",
            vec![
                s("app::server::start"),
                s("std::env::var"),
                s("call"),
                s("src/server.rs"),
                31u32.into(),
            ],
        );
        facts.insert(
            "ref",
            vec![
                s("app::config::load"),
                s("std::env::var"),
                s("call"),
                s("src/config.rs"),
                4u32.into(),
            ],
        );
        facts.insert("within", vec![s("app::config::load"), s("app::config")]);
        facts.insert("within", vec![s("app::server::start"), s("app::server")]);
        facts.insert(
            "defined_at",
            vec![s("app::server::start"), s("src/server.rs"), 30u32.into()],
        );
        facts
    }

    fn store(rule: &Rule) -> Store {
        Store::new(&facts(), &[rule])
    }

    fn rule(source: &str, severity: Severity) -> Rule {
        parse(
            "env-chokepoint",
            Path::new("r.dl"),
            source,
            severity,
            &Relations::known(),
            &Library::default(),
        )
        .unwrap()
    }

    #[test]
    fn every_answer_is_a_violation_at_the_file_and_line_it_binds() {
        let rule = rule(
            "% Only `config` reads the environment.\nref(From, To, _, File, Line), startsWith(To, \"std::env::\"), !within(From, \"app::config\")",
            Severity::Deny,
        );
        let store = store(&rule);
        let violations = evaluate(&[&rule], &store).unwrap().violations;
        assert_eq!(violations.len(), 1);
        let violation = &violations[0];
        assert_eq!(violation.summary, "Only `config` reads the environment.");
        assert_eq!(
            violation.site,
            Some(Site::at_line("src/server.rs".into(), 31))
        );
        assert_eq!(
            violation.bindings[0],
            ("From".into(), Binding::Str("app::server::start".into()))
        );
    }

    #[test]
    fn without_file_and_line_the_first_symbol_says_where() {
        let rule = rule(
            "ref(From, \"std::env::var\", _, _, _), !within(From, \"app::config\")",
            Severity::Warn,
        );
        let store = store(&rule);
        let violations = evaluate(&[&rule], &store).unwrap().violations;
        assert_eq!(
            violations[0].site,
            Some(Site::at_line("src/server.rs".into(), 30))
        );
    }

    #[test]
    fn rules_that_are_off_are_not_run() {
        let rule = rule("ref(From, _, _, _, _)", Severity::Off);
        let store = store(&rule);
        assert_eq!(evaluate(&[&rule], &store).unwrap().violations, []);
    }
}

#[cfg(test)]
mod program_tests {
    use std::path::Path;

    use semguard_graph::FactSet;

    use super::*;
    use crate::rules::{Library, Relations, parse};

    fn facts() -> FactSet {
        let mut facts = FactSet::new();
        let s = |text: &str| FactValue::from(text);
        let call = |from: &str, to: &str, line: u32| {
            vec![s(from), s(to), s("call"), s("src/lib.rs"), line.into()]
        };
        facts.insert("ref", call("app::http::get", "app::domain::load", 3));
        facts.insert("ref", call("app::domain::load", "app::store::read", 7));
        facts.insert("ref", call("app::store::read", "std::fs::read", 11));
        facts.insert("ref", call("app::cli::main", "std::fs::write", 15));
        for (symbol, module) in [
            ("app::http::get", "app::http"),
            ("app::domain::load", "app::domain"),
            ("app::store::read", "app::store"),
            ("app::cli::main", "app::cli"),
        ] {
            facts.insert("within", vec![s(symbol), s(module)]);
            facts.insert("parent", vec![s(symbol), s(module)]);
        }
        facts
    }

    fn violations(library: &str, source: &str) -> Vec<Violation> {
        let relations = Relations::known();
        let mut lib = Library::default();
        lib.add(Path::new(".semguard/lib/l.dl"), library, &relations)
            .unwrap();
        let rule = parse(
            "r",
            Path::new("r.dl"),
            source,
            Severity::Deny,
            &relations,
            &lib,
        )
        .unwrap();
        let mut store = Store::new(&facts(), &[&rule]);
        store.evaluate_library(&lib, &[&rule]).unwrap();
        evaluate(&[&rule], &store).unwrap().violations
    }

    fn bound(violation: &Violation, name: &str) -> String {
        violation
            .bindings
            .iter()
            .find(|(variable, _)| variable == name)
            .map(|(_, value)| value.to_string())
            .unwrap()
    }

    #[test]
    fn a_rule_reaches_through_the_librarys_relations() {
        let violations = violations(
            "calls(F, G) :- ref(F, G, call, _, _).",
            "reaches(F, G) :- calls(F, G), within(F, \"app::http\").\n\
             reaches(F, H) :- reaches(F, G), calls(G, H).\n\
             reaches(F, To), startsWith(To, \"std::fs::\")",
        );
        assert_eq!(violations.len(), 1);
        assert_eq!(bound(&violations[0], "F"), "app::http::get");
        assert_eq!(bound(&violations[0], "To"), "std::fs::read");
    }

    #[test]
    fn layers_are_facts_and_counts_are_rules() {
        let violations = violations(
            "layer(\"app::http\", 3).\nlayer(\"app::domain\", 2).\nlayer(\"app::store\", 1).\n\
             in_layer(S, L) :- layer(M, L), within(S, M).",
            "items(M, count(S)) :- parent(S, M).\n\
             ref(From, To, _, File, Line), in_layer(From, A), in_layer(To, B), A < B;\n\
             items(M, N), N > 5",
        );
        assert!(violations.is_empty(), "{violations:?}");
        let violations = violations_upward();
        assert_eq!(violations.len(), 1);
        assert_eq!(bound(&violations[0], "From"), "app::store::read");
    }

    fn violations_upward() -> Vec<Violation> {
        let mut facts = facts();
        let s = |text: &str| FactValue::from(text);
        facts.insert(
            "ref",
            vec![
                s("app::store::read"),
                s("app::http::get"),
                s("call"),
                s("src/lib.rs"),
                20u32.into(),
            ],
        );
        let relations = Relations::known();
        let mut lib = Library::default();
        lib.add(
            Path::new(".semguard/lib/l.dl"),
            "layer(\"app::http\", 3).\nlayer(\"app::store\", 1).\nin_layer(S, L) :- layer(M, L), within(S, M).",
            &relations,
        )
        .unwrap();
        let rule = parse(
            "r",
            Path::new("r.dl"),
            "ref(From, To, _, File, Line), in_layer(From, A), in_layer(To, B), A < B",
            Severity::Deny,
            &relations,
            &lib,
        )
        .unwrap();
        let mut store = Store::new(&facts, &[&rule]);
        store.evaluate_library(&lib, &[&rule]).unwrap();
        evaluate(&[&rule], &store).unwrap().violations
    }
}
