//! Rules: `.semguard/rules/<rule>.dl`, a leading comment and a datafox program: facts and
//! rules of its own, then the queries whose answers are violations. `.semguard/lib/*.dl` holds
//! facts and rules every rule may use.
//!
//! Rules are parsed and checked against the relations semguard produces before anything is
//! extracted, so a typo fails the check instead of silently matching nothing.

mod focus;

use crate::grammars::Grammar;
pub(crate) use focus::Focus;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use datafox::{Clause, Program, Query, Term};
use rustc_hash::FxHashMap;
use semguard_cache::{Digest, Inputs};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::severity::Severity;

#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    #[error("reading {path}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}:{line}:{column}: {message}")]
    Parse {
        path: PathBuf,
        line: usize,
        column: usize,
        message: String,
    },
    #[error("{path}: {message}")]
    Invalid { path: PathBuf, message: String },
    #[error("semguard.toml names rule `{rule}`, but there is no {dir}/{rule}.dl")]
    Unknown { rule: String, dir: String },
    #[error(
        "semguard.toml names rule `{rule}`, but pack `{pack}` has no rule `{name}`, or isn't in `rules.packs`"
    )]
    UnknownInPack {
        rule: String,
        pack: String,
        name: String,
    },
}

/// The facts and rules of `.semguard/lib/*.dl`, which every rule may use.
#[derive(Debug, Clone)]
pub struct Library {
    pub program: Program,
    /// The digest of its files' names and sources, in the order they're added.
    digest: Digest,
    /// The arity of each relation the library defines.
    arities: FxHashMap<String, usize>,
    /// Where each relation the library defines is defined, relative to the project root.
    origins: FxHashMap<String, PathBuf>,
    /// The relations packs read that the project writes, by their arities.
    expected: FxHashMap<String, usize>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            program: Program::default(),
            digest: Digest::of_bytes(b""),
            arities: FxHashMap::default(),
            origins: FxHashMap::default(),
            expected: FxHashMap::default(),
        }
    }
}

impl Library {
    /// Loads every `.dl` file in the project's library directory, in name order. A missing
    /// directory is an empty library.
    ///
    /// # Errors
    /// If a file can't be read or parsed, has a query, defines one of semguard's relations or
    /// one another file defines, or its rules can't be evaluated (as [`Program::strata`]).
    pub fn load(root: &Path, config: &Config, inputs: &Inputs) -> Result<Self, RuleError> {
        let dir = root.join(&config.lib_dir);
        let relations = Relations::known();
        let mut library = Self::default();
        for pack in config
            .packs
            .iter()
            .filter_map(|name| crate::packs::find(name))
        {
            for &(relation, arity) in pack.manifest.expects {
                library.expected.insert(relation.to_owned(), arity);
                library.arities.entry(relation.to_owned()).or_insert(arity);
            }
            for (name, source) in pack.lib {
                library.add(&pack.path("lib", name), source, &relations)?;
            }
        }
        for path in dl_files(inputs, &dir)? {
            let source = read(inputs, &path)?;
            let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            library.add(&relative, &source, &relations)?;
        }
        Ok(library)
    }

    /// Adds one file's facts and rules.
    ///
    /// # Errors
    /// As [`Self::load`].
    pub fn add(
        &mut self,
        path: &Path,
        source: &str,
        relations: &Relations,
    ) -> Result<(), RuleError> {
        let invalid = |message: String| RuleError::Invalid {
            path: path.to_path_buf(),
            message,
        };
        let program =
            datafox::parse_program(source).map_err(|err| parse_error(path, source, &err))?;
        if !program.queries.is_empty() {
            return Err(invalid(
                "has a query: a library defines relations, and rules ask about them".to_owned(),
            ));
        }
        relations.check_program(&program, self).map_err(invalid)?;
        let arities = program.arities().map_err(|err| invalid(err.to_string()))?;
        for defined in program.defined() {
            if let Some(&wanted) = self.expected.get(defined)
                && arities[defined] != wanted
            {
                return Err(invalid(format!(
                    "defines `{defined}` with {} arguments, but a pack reads it with {wanted}",
                    arities[defined]
                )));
            }
            self.arities.insert(defined.to_owned(), arities[defined]);
            self.origins.insert(defined.to_owned(), path.to_path_buf());
        }
        self.program.extend(program);
        self.program
            .strata()
            .map_err(|err| invalid(err.to_string()))?;
        let name = path.as_os_str().as_encoded_bytes();
        self.digest = Digest::of_parts([self.digest.as_ref(), name, source.as_bytes()]);
        Ok(())
    }

    /// The arity of a relation the library defines.
    #[must_use]
    pub fn arity(&self, relation: &str) -> Option<usize> {
        self.arities.get(relation).copied()
    }

    /// Whether the library defines no relations.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.arities.is_empty()
    }
}

/// Whether suppression comments may ignore a rule, and whether they need a reason.
///
/// A rule opts into `reason` or `never` via `% semguard-ignore:` in its leading comment.
/// Rules allow suppression unless their authors choose otherwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IgnorePolicy {
    /// Any inline `semguard: -<rule>` comment suppresses this rule.
    #[default]
    Allow,
    /// Inline `semguard: -<rule>` comments must include a non-empty reason.
    RequireReason,
    /// Inline and file-level suppression comments cannot suppress this rule.
    Never,
}

/// A rule, ready to run.
#[derive(Debug, Clone)]
pub struct Rule {
    /// Its file's name without `.dl`.
    pub name: String,
    /// The leading comment's first paragraph.
    pub summary: String,
    /// The rest of the leading comment.
    pub help: String,
    pub severity: Severity,
    /// Whether suppression comments may ignore this rule.
    pub ignore: IgnorePolicy,
    /// The rule's file, relative to the project root.
    pub path: PathBuf,
    /// The facts and rules of its own, without its queries.
    pub program: Program,
    pub queries: Vec<Query>,
    /// Every variable the queries name, in the order they first appear.
    pub variables: Vec<String>,
    /// Every relation of semguard's the rule reads, through its own rules and the library's.
    pub relations: Vec<String>,
    /// Every relation the queries read, semguard's or not.
    pub reads: Vec<String>,
    pub scope: Scope,
    pub(crate) focuses: Vec<Option<Focus>>,
    /// The digest of its name, its source and the library's: what it finds in a file is
    /// kept under it.
    pub digest: Digest,
}

/// What a rule reads at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The project's facts.
    Project,
    /// One file's, as extracting it finds them: a rule that reads a language's syntax,
    /// which means nothing outside its file (RFD0005, RFD0008).
    File(Language),
}

/// A language whose files have a syntax rules read one file at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Language {
    TypeScript,
    Rust,
    Swift,
    CSharp,
    Python,
    /// A language read with its tree-sitter grammar.
    Grammar(Grammar),
}

impl Language {
    /// Its name, as a person says it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TypeScript => "TypeScript",
            Self::Rust => "Rust",
            Self::Swift => "Swift",
            Self::CSharp => "C#",
            Self::Python => "Python",
            Self::Grammar(grammar) => grammar.name(),
        }
    }

    /// Its name, as a program says it: `typescript`, `rust`, `swift`, `csharp`,
    /// `python`.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::TypeScript => "typescript",
            Self::Rust => "rust",
            Self::Swift => "swift",
            Self::CSharp => "csharp",
            Self::Python => "python",
            Self::Grammar(grammar) => grammar.id(),
        }
    }

    /// Which language's syntax `relation` is, if it's a file's syntax.
    pub(crate) fn of_syntax(relation: &str) -> Option<Self> {
        if semguard_lang_ts::is_syntax(relation) {
            return Some(Self::TypeScript);
        }
        if semguard_lang_rust::is_syntax(relation) {
            return Some(Self::Rust);
        }
        if semguard_lang::is_syntax::<semguard_lang_swift::Swift>(relation) {
            return Some(Self::Swift);
        }
        if semguard_lang::is_syntax::<semguard_lang_csharp::CSharp>(relation) {
            return Some(Self::CSharp);
        }
        if semguard_lang::is_syntax::<semguard_lang_python::Python>(relation) {
            return Some(Self::Python);
        }
        Grammar::ALL
            .iter()
            .copied()
            .find(|grammar| grammar.is_syntax(relation))
            .map(Self::Grammar)
    }

    /// Whether a rule that reads this language's syntax one file at a time may read
    /// `relation`.
    fn of_a_file(self, relation: &str) -> bool {
        match self {
            Self::TypeScript => semguard_lang_ts::of_a_file(relation),
            Self::Rust => semguard_lang_rust::of_a_file(relation),
            Self::Swift => semguard_lang::of_a_file::<semguard_lang_swift::Swift>(relation),
            Self::CSharp => semguard_lang::of_a_file::<semguard_lang_csharp::CSharp>(relation),
            Self::Python => semguard_lang::of_a_file::<semguard_lang_python::Python>(relation),
            Self::Grammar(grammar) => grammar.of_a_file(relation),
        }
    }
}

/// The relations semguard produces: the core ones and every frontend's, documented
/// ([`crate::catalog`]).
pub fn produced() -> impl Iterator<Item = &'static semguard_graph::Relation> + Clone {
    semguard_graph::CORE_RELATIONS
        .iter()
        .chain(semguard_lang_rust::RELATIONS)
        .chain(semguard_scip::RELATIONS)
        .chain(semguard_lang_swift::SYNTAX)
        .chain(semguard_lang_csharp::SYNTAX)
        .chain(semguard_lang_python::SYNTAX)
        .chain(Grammar::ALL.iter().flat_map(|grammar| grammar.syntax()))
        .chain(semguard_lang_ts::RELATIONS)
}

/// The relations rules may name, with their arities.
#[derive(Debug, Clone)]
pub struct Relations(FxHashMap<String, usize>);

impl Relations {
    /// The core relations and every frontend's.
    #[must_use]
    pub fn known() -> Self {
        Self(
            produced()
                .map(|relation| (relation.name.to_owned(), relation.arity()))
                .collect(),
        )
    }

    /// Whether semguard produces `relation`.
    #[must_use]
    pub fn contains(&self, relation: &str) -> bool {
        self.0.contains_key(relation)
    }

    /// Checks that `program` defines none of semguard's relations nor the library's, reads
    /// only relations that are semguard's, the library's or its own, each with its arity, and
    /// can be evaluated.
    fn check_program(&self, program: &Program, library: &Library) -> Result<(), String> {
        let arities = program.arities().map_err(|err| match err {
            datafox::Error::ArityMismatch {
                predicate,
                expected,
                found,
            } => format!("`{predicate}` is used with {expected} arguments and with {found}"),
            other => other.to_string(),
        })?;
        let defined = program.defined();
        for relation in &defined {
            if self.contains(relation) {
                return Err(format!(
                    "defines `{relation}`, one of semguard's relations: name it otherwise"
                ));
            }
            if let Some(origin) = library.origins.get(*relation) {
                return Err(format!(
                    "defines `{relation}`, which {} defines: name it otherwise",
                    origin.display()
                ));
            }
        }
        for (relation, &arity) in &arities {
            if defined.contains(relation.as_str()) {
                continue;
            }
            let expected = self
                .0
                .get(relation)
                .copied()
                .or_else(|| library.arity(relation));
            match expected {
                Some(expected) if expected == arity => {}
                Some(expected) => {
                    return Err(format!(
                        "`{relation}` takes {expected} arguments, not {arity}"
                    ));
                }
                None => {
                    let mut message = format!("there is no relation `{relation}`");
                    let candidates = self
                        .0
                        .keys()
                        .map(String::as_str)
                        .chain(library.arities.keys().map(String::as_str))
                        .chain(defined.iter().copied());
                    if let Some(close) = closest(relation, candidates) {
                        let _ = write!(message, " (did you mean `{close}`?)");
                    }
                    return Err(message);
                }
            }
        }
        program.strata().map(drop).map_err(|err| err.to_string())
    }
}

fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    candidates
        .map(|known| (edit_distance(name, known), known))
        .filter(|(distance, _)| *distance <= 2)
        .min()
        .map(|(_, known)| known)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, &cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current.push(substitution.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b.len()]
}

/// Loads every rule in the project's rules directory, sorted by name. A missing directory
/// has no rules.
///
/// # Errors
/// If a rule can't be read or parsed, names a relation semguard doesn't produce, or
/// `semguard.toml` names a rule that doesn't exist.
pub fn load(
    root: &Path,
    config: &Config,
    library: &Library,
    inputs: &Inputs,
) -> Result<Vec<Rule>, RuleError> {
    let dir = root.join(&config.rules_dir);
    let relations = Relations::known();
    let mut rules = Vec::new();
    for path in dl_files(inputs, &dir)? {
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let source = read(inputs, &path)?;
        let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        let mut parsed = parse(
            &name,
            &relative,
            &source,
            config.severity(&name),
            &relations,
            library,
        )?;
        parsed.ignore = config.ignore_policy(&name, parsed.ignore);
        rules.push(parsed);
    }
    for pack in config
        .packs
        .iter()
        .filter_map(|name| crate::packs::find(name))
    {
        for (rule, source) in pack.rules {
            let name = format!("{}/{rule}", pack.name);
            let severity = config
                .given(&name)
                .unwrap_or_else(|| pack.manifest.severity(rule));
            let path = pack.path("rules", rule);
            let mut parsed = parse(&name, &path, source, severity, &relations, library)?;
            parsed.ignore = config.ignore_policy(&name, parsed.ignore);
            rules.push(parsed);
        }
    }
    unknown_names(config, &rules)?;
    Ok(rules)
}

/// The `.dl` files in `dir`, sorted; none if it doesn't exist.
fn dl_files(inputs: &Inputs, dir: &Path) -> Result<Vec<PathBuf>, RuleError> {
    match inputs.read_dir(dir) {
        Ok(entries) => Ok(entries
            .into_iter()
            .filter(|path| path.extension().is_some_and(|ext| ext == "dl"))
            .collect()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(source) => Err(RuleError::Read {
            path: dir.to_path_buf(),
            source,
        }),
    }
}

fn read(inputs: &Inputs, path: &Path) -> Result<String, RuleError> {
    inputs
        .read_to_string(path)
        .map_err(|source| RuleError::Read {
            path: path.to_path_buf(),
            source,
        })
}

fn unknown_names(config: &Config, rules: &[Rule]) -> Result<(), RuleError> {
    let mut named: Vec<&String> = config
        .severities
        .keys()
        .chain(config.ignore_overrides.keys())
        .collect();
    named.sort();
    named.dedup();
    for rule in named {
        if rules.iter().any(|known| &known.name == rule) {
            continue;
        }
        if let Some((pack, name)) = rule.split_once('/') {
            return Err(RuleError::UnknownInPack {
                rule: rule.clone(),
                pack: pack.to_owned(),
                name: name.to_owned(),
            });
        }
        return Err(RuleError::Unknown {
            rule: rule.clone(),
            dir: config.rules_dir.display().to_string(),
        });
    }
    Ok(())
}

/// Parses one rule's source.
///
/// # Errors
/// If it doesn't parse, has no query, names a relation that is neither in `relations`,
/// the library's nor its own, or its rules can't be evaluated.
pub fn parse(
    name: &str,
    path: &Path,
    source: &str,
    severity: Severity,
    relations: &Relations,
    library: &Library,
) -> Result<Rule, RuleError> {
    let header = header(path, source)?;
    if source
        .lines()
        .all(|line| line.trim().is_empty() || line.trim_start().starts_with('%'))
    {
        return Err(RuleError::Invalid {
            path: path.to_path_buf(),
            message: "has no query".to_owned(),
        });
    }
    let invalid = |message: String| RuleError::Invalid {
        path: path.to_path_buf(),
        message,
    };
    let mut program =
        datafox::parse_program(source).map_err(|err| parse_error(path, source, &err))?;
    if program.queries.is_empty() {
        return Err(invalid("has no query".to_owned()));
    }
    relations
        .check_program(&program, library)
        .map_err(invalid)?;
    let queries = std::mem::take(&mut program.queries);
    let variables = variables(&queries);
    let reads = read_relations(&queries);

    // What the queries need, through the rule's own rules and the library's.
    let mut whole = library.program.clone();
    whole.extend(program.clone());
    let needed: BTreeSet<String> = whole.needed(reads.iter().map(String::as_str));
    let semguards: Vec<String> = needed
        .into_iter()
        .filter(|relation| relations.contains(relation))
        .collect();
    let scope = scope(&semguards).map_err(invalid)?;
    let digest = Digest::of_parts([name.as_bytes(), source.as_bytes(), library.digest.as_ref()]);
    Ok(Rule {
        name: name.to_owned(),
        summary: header.summary,
        help: header.help,
        severity,
        ignore: header.ignore,
        path: path.to_path_buf(),
        program,
        focuses: if scope == Scope::File(Language::TypeScript) {
            Focus::for_queries(&queries)
        } else {
            Vec::new()
        },
        queries,
        variables,
        relations: semguards,
        reads,
        scope,
        digest,
    })
}

/// Whether `relation` is a file's syntax, in any language: never the project's.
#[must_use]
pub fn is_syntax(relation: &str) -> bool {
    Language::of_syntax(relation).is_some()
}

/// The scope of a rule that reads `relations` of semguard's: one file's if it reads a file's
/// syntax, which it can't read with the project's relations, nor with another language's.
fn scope(relations: &[String]) -> Result<Scope, String> {
    let mut syntax: Vec<(&String, Language)> = relations
        .iter()
        .filter_map(|r| Language::of_syntax(r).map(|language| (r, language)))
        .collect();
    syntax.sort_by_key(|(_, language)| *language);
    let Some(&(first, language)) = syntax.first() else {
        return Ok(Scope::Project);
    };
    if let Some(&(other, second)) = syntax.iter().find(|(_, other)| *other != language) {
        return Err(format!(
            "reads {}'s syntax (`{first}`) and {}'s (`{other}`): a rule checked one file \
             at a time reads one language's",
            language.as_str(),
            second.as_str()
        ));
    }
    let syntax = first;
    match relations.iter().find(|r| !language.of_a_file(r)) {
        None => Ok(Scope::File(language)),
        Some(project) => Err(format!(
            "reads a file's syntax (`{syntax}`), so it's checked one file at a time, and \
             `{project}`, which is the project's: a rule reads one file, or the project"
        )),
    }
}

fn parse_error(path: &Path, source: &str, err: &datafox::Error) -> RuleError {
    let (offset, message) = match err {
        datafox::Error::Parse { diagnostics } if !diagnostics.is_empty() => {
            let diagnostic = &diagnostics[0];
            let mut message = diagnostic.message.clone();
            if let Some(found) = &diagnostic.found {
                let _ = write!(message, ", found `{found}`");
            }
            (
                diagnostic.span.map_or(source.len(), |span| span.start),
                message,
            )
        }
        other => (0, other.to_string()),
    };
    let before = &source[..offset.min(source.len())];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |text| text.chars().count())
        + 1;
    RuleError::Parse {
        path: path.to_path_buf(),
        line,
        column,
        message,
    }
}

struct Header {
    summary: String,
    help: String,
    ignore: IgnorePolicy,
}

/// The leading `%` comment: its first paragraph, the rest, and any `semguard-ignore:` directive.
fn header(path: &Path, source: &str) -> Result<Header, RuleError> {
    let mut paragraphs: Vec<Vec<&str>> = vec![Vec::new()];
    let mut ignore = IgnorePolicy::Allow;
    for (index, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        let Some(text) = trimmed.strip_prefix('%') else {
            break;
        };
        let text = text.strip_prefix(' ').unwrap_or(text).trim_end();
        if let Some(value) = text.trim_start().strip_prefix("semguard-ignore:") {
            ignore = parse_ignore_policy(path, index + 1, value.trim())?;
            continue;
        }
        if text.is_empty() {
            if !paragraphs.last().is_some_and(Vec::is_empty) {
                paragraphs.push(Vec::new());
            }
        } else {
            paragraphs.last_mut().expect("never empty").push(text);
        }
    }
    let mut paragraphs = paragraphs
        .into_iter()
        .filter(|lines| !lines.is_empty())
        .map(|lines| lines.join(" "));
    let summary = paragraphs.next().unwrap_or_default();
    let help = paragraphs.collect::<Vec<_>>().join("\n\n");
    Ok(Header {
        summary,
        help,
        ignore,
    })
}

fn parse_ignore_policy(path: &Path, line: usize, value: &str) -> Result<IgnorePolicy, RuleError> {
    match value {
        "reason" => Ok(IgnorePolicy::RequireReason),
        "allow" => Ok(IgnorePolicy::Allow),
        "never" | "forbid" => Ok(IgnorePolicy::Never),
        other => Err(RuleError::Parse {
            path: path.to_path_buf(),
            line,
            column: 1,
            message: format!(
                "invalid `semguard-ignore:` value `{other}`: expected `reason`, `allow`, or `never`"
            ),
        }),
    }
}

/// The relations `queries` read, each once.
fn read_relations(queries: &[Query]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for query in queries {
        for clause in query.clauses() {
            if let Clause::Atom(atom) | Clause::Negated(atom) = &clause
                && !found.contains(&atom.predicate)
            {
                found.push(atom.predicate.clone());
            }
        }
    }
    found
}

fn variables(queries: &[Query]) -> Vec<String> {
    fn walk(term: &Term, found: &mut Vec<String>) {
        match term {
            Term::Var(name) if !found.contains(name) => found.push(name.clone()),
            Term::Call { args, .. } => args.iter().for_each(|arg| walk(arg, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for query in queries {
        for clause in query.clauses() {
            match &clause {
                Clause::Atom(atom) | Clause::Negated(atom) => {
                    atom.args.iter().for_each(|arg| walk(arg, &mut found));
                }
                Clause::Builtin { args, .. } => args.iter().for_each(|arg| walk(arg, &mut found)),
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(source: &str) -> Result<Rule, RuleError> {
        with_library(source, &Library::default())
    }

    fn with_library(source: &str, library: &Library) -> Result<Rule, RuleError> {
        parse(
            "r",
            Path::new(".semguard/rules/r.dl"),
            source,
            Severity::Deny,
            &Relations::known(),
            library,
        )
    }

    fn library(source: &str) -> Result<Library, RuleError> {
        let mut library = Library::default();
        library.add(Path::new(".semguard/lib/l.dl"), source, &Relations::known())?;
        Ok(library)
    }

    #[test]
    fn the_leading_comment_is_the_summary_and_help() {
        let rule = rule(
            "% Modules must not depend\n% on each other in a cycle.\n%\n% Move what they share.\n%\n% Or merge them.\nscc(P, Scc, _), scc_member(Scc, M)\n",
        )
        .unwrap();
        assert_eq!(
            rule.summary,
            "Modules must not depend on each other in a cycle."
        );
        assert_eq!(rule.help, "Move what they share.\n\nOr merge them.");
        assert_eq!(rule.variables, ["P", "Scc", "M"]);
    }

    #[test]
    fn an_unknown_relation_is_an_error_with_a_suggestion() {
        let err = rule("refs(A, B, _, _, _)").unwrap_err().to_string();
        assert!(
            err.contains("there is no relation `refs` (did you mean `ref`?)"),
            "{err}"
        );
        let err = rule("ref(A, B)").unwrap_err().to_string();
        assert!(err.contains("`ref` takes 5 arguments, not 2"), "{err}");
    }

    #[test]
    fn a_parse_error_says_where() {
        let err = rule("% Broken.\nsymbol(S, K,").unwrap_err().to_string();
        assert!(err.starts_with(".semguard/rules/r.dl:2:"), "{err}");
    }

    #[test]
    fn a_rule_reads_what_its_own_rules_and_the_library_read() {
        let library =
            library("% Calls between functions.\ncalls(F, G) :- ref(F, G, call, _, _).\n").unwrap();
        let rule = with_library(
            "% Handlers never reach the file system.\n\
             reaches(F, G) :- calls(F, G), within(F, \"app::http\").\n\
             reaches(F, H) :- reaches(F, G), calls(G, H).\n\
             reaches(F, To), startsWith(To, \"std::fs::\")\n",
            &library,
        )
        .unwrap();
        assert_eq!(rule.program.rules.len(), 2);
        assert_eq!(rule.queries.len(), 1);
        assert_eq!(rule.reads, ["reaches"]);
        assert_eq!(rule.relations, ["ref", "within"]);
    }

    #[test]
    fn a_rule_that_reads_rusts_comments_alone_reads_one_rust_file() {
        let library = library(
            "% A comment, in any language.\ncomment(C, T, File, Line) :- rust:comment(C, _, T, File, Line).\n",
        )
        .unwrap();
        let todo = with_library(
            "% No TODOs.\ncomment(_, Text, File, Line), startsWith(Text, \"TODO\")\n",
            &library,
        )
        .unwrap();
        assert_eq!(todo.scope, Scope::File(Language::Rust));

        let err = rule("% Mixed.\nrust:comment(C, _, _, File, Line), ref(A, B, _, File, Line)\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("and `ref`, which is the project's"), "{err}");
        let err = rule("% Both.\nrust:comment(_, _, T, F, L), ts:comment(_, _, T, F, L)\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("TypeScript's syntax (`ts:comment`) and Rust's"),
            "{err}"
        );
    }

    #[test]
    fn a_rule_may_not_define_semguards_relations_or_the_librarys() {
        let err = rule("ref(\"a\", \"b\", call, \"f\", 1).\nref(A, B, _, _, _)")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("defines `ref`, one of semguard's relations"),
            "{err}"
        );
        let library = library("calls(F, G) :- ref(F, G, call, _, _).").unwrap();
        let err = with_library(
            "calls(F, F) :- symbol(F, function, _).\ncalls(A, B)",
            &library,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("which .semguard/lib/l.dl defines"), "{err}");
    }

    #[test]
    fn a_relation_of_the_rule_is_checked_like_semguards() {
        let err = rule("reach(F, G) :- ref(F, G, _, _, _).\nreaches(F, G)")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("there is no relation `reaches` (did you mean `reach`?)"),
            "{err}"
        );
        let err = rule("reach(F, G) :- ref(F, G, _, _, _).\nreach(F)")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("`reach` is used with 2 arguments and with 1"),
            "{err}"
        );
    }

    #[test]
    fn a_rule_that_cannot_be_stratified_says_why() {
        let err = rule("p(X) :- symbol(X, _, _), !q(X).\nq(X) :- p(X).\np(X)")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("`p` depends on `q` through a negation"),
            "{err}"
        );
    }

    #[test]
    fn every_relation_of_semguards_is_read_as_a_relation_not_a_builtin() {
        // datafox reads some names (`contains`, `before`) as builtins wherever they appear.
        for (relation, arity) in &Relations::known().0 {
            let relation = relation.as_str();
            let args = vec!["_"; *arity].join(", ");
            let query = datafox::parse_query(&format!("{relation}({args})")).unwrap();
            assert!(
                matches!(query.clauses().as_slice(), [Clause::Atom(_)]),
                "`{relation}` is a datafox builtin"
            );
        }
    }

    #[test]
    fn a_library_has_no_queries() {
        let err = library("calls(F, G) :- ref(F, G, call, _, _).\ncalls(F, G)")
            .unwrap_err()
            .to_string();
        assert!(err.contains("has a query"), "{err}");
    }

    #[test]
    fn a_rule_without_a_query_is_an_error() {
        assert!(matches!(
            rule("% Only words.\n"),
            Err(RuleError::Invalid { .. })
        ));
    }

    #[test]
    fn shipped_packs_do_not_forbid_suppression_comments() {
        for pack in crate::packs::all() {
            for (name, source) in pack.rules {
                assert_ne!(
                    header(&pack.path("rules", name), source).unwrap().ignore,
                    IgnorePolicy::Never,
                    "{}/{}",
                    pack.name,
                    name
                );
            }
        }
    }

    #[test]
    fn semguard_ignore_header_is_parsed_and_stripped_from_help() {
        let r = rule(
            "% Only config reads env.\n%\n% semguard-ignore: reason\n% Keep config centralized.\nref(From, To, _, File, Line)\n",
        )
        .unwrap();
        assert_eq!(r.ignore, IgnorePolicy::RequireReason);
        assert_eq!(r.summary, "Only config reads env.");
        assert_eq!(r.help, "Keep config centralized.");

        let default_r = rule("% Default.\nref(From, To, _, File, Line)\n").unwrap();
        assert_eq!(default_r.ignore, IgnorePolicy::Allow);

        let never =
            rule("% Keep the invariant.\n% semguard-ignore: never\nref(From, To, _, File, Line)\n")
                .unwrap();
        assert_eq!(never.ignore, IgnorePolicy::Never);
        assert_eq!(never.summary, "Keep the invariant.");
        assert_eq!(never.help, "");
        assert_eq!(serde_json::to_string(&never.ignore).unwrap(), "\"never\"");
        assert_eq!(
            serde_json::from_str::<IgnorePolicy>("\"never\"").unwrap(),
            IgnorePolicy::Never
        );

        let err = rule("% Bad.\n% semguard-ignore: sometimes\nref(From, To, _, File, Line)\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("expected `reason`, `allow`, or `never`"),
            "{err}"
        );
    }
}
