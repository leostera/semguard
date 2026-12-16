//! A project: its root, configuration and rules, and checking it.

use crate::grammars::Grammar;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use semguard_cache::{FileCache, Home, Inputs, Memories};
use semguard_graph::{FactSet, Graph, ON_DEMAND_RELATIONS, core_facts_of};
use semguard_lang::Frontend;
use semguard_lang_csharp::CSharp;
use semguard_lang_python::Python;
use semguard_lang_rust::{FileStats, MethodCallSite};
use semguard_lang_swift::Swift;
use semguard_lang_ts::{Extraction, Syntax};

use crate::files::{Checked, FileChecks};
use crate::rules::{Language, Scope};
use serde::{Deserialize, Serialize};

use crate::compare::{Baseline, BaselineError, Gone, classify};
use crate::config::{Config, ConfigError};
use crate::evaluate::stream::{OnViolations, Stream};
use crate::evaluate::{EvalError, Status, Store, Violation, evaluate_with, suppress};
use crate::rules::{Library, Rule, RuleError};
use crate::severity::Severity;
use crate::summarized::{Summarizes, Visit};
use crate::{syntax_files, types, typescript};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Rules(#[from] RuleError),
    #[error(transparent)]
    Workspace(#[from] semguard_lang_rust::workspace::WorkspaceError),
    #[error(transparent)]
    Eval(#[from] EvalError),
    #[error(transparent)]
    Baseline(#[from] BaselineError),
    #[error("type facts: {0}")]
    Types(#[from] semguard_scip::ScipError),
    #[error("reading {path}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// The directory `start` is in that has an `semguard.toml`, or else an `.semguard` directory; else
/// `start` itself.
#[must_use]
pub fn find_root(start: &Path) -> PathBuf {
    project_root(start).unwrap_or_else(|| start.to_path_buf())
}

/// The nearest directory from `start` up with an `semguard.toml`, else with a project `.semguard`
/// directory (never semguard's global home `~/.semguard` / `$SEMGUARD_HOME`); `None` if `start` isn't
/// in an semguard project.
#[must_use]
pub fn project_root(start: &Path) -> Option<PathBuf> {
    project_root_with_home(start, Home::from_env().as_ref())
}

/// The project that opted into automatic checks. A baseline or cache directory on its
/// own is not an opt-in, and one repository cannot opt another in.
#[must_use]
pub fn configured_root(start: &Path, home: &Home) -> Option<PathBuf> {
    for dir in start.ancestors() {
        let marker = dir.join(".semguard");
        if dir.join(crate::config::FILE).is_file()
            || (dir.join(crate::config::DEFAULT_RULES_DIR).is_dir() && !home.is_global_dir(&marker))
        {
            return Some(dir.to_path_buf());
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    None
}

fn project_root_with_home(start: &Path, home: Option<&Home>) -> Option<PathBuf> {
    let by_config = start
        .ancestors()
        .find(|dir| dir.join(crate::config::FILE).exists())
        .map(Path::to_path_buf);
    by_config.or_else(|| {
        start
            .ancestors()
            .find(|dir| {
                let marker = dir.join(".semguard");
                marker.exists() && !home.is_some_and(|h| h.is_global_dir(&marker))
            })
            .map(Path::to_path_buf)
    })
}

/// Where per-file results are kept.
#[derive(Debug, Clone)]
pub enum CacheMode {
    /// In this home's cache, shared with every worktree of the project.
    Home(Home),
    /// Nowhere: everything is computed.
    Disabled,
}

/// A project, its configuration loaded and its rules parsed.
#[derive(Debug)]
pub struct Project {
    pub root: PathBuf,
    /// The rust-analyzer to run for type facts, if the person named one
    /// (`SEMGUARD_RUST_ANALYZER`, or one on their `PATH`): the server's is its client's.
    pub rust_analyzer: Option<PathBuf>,
    /// The `scip-typescript` to run for TypeScript type facts, if the person named one
    /// (`SEMGUARD_SCIP_TYPESCRIPT`, or one on their `PATH`): the server's is its client's.
    pub scip_typescript: Option<PathBuf>,
    pub config: Config,
    /// The facts and rules every rule may use.
    pub library: Library,
    pub rules: Vec<Rule>,
    /// The violations it accepts: its baseline.
    pub baseline: Baseline,
    /// What the process keeps of its caches between checks, if it keeps anything: the
    /// server's (RFD0019).
    pub memory: Option<Arc<Memories>>,
}

/// How long each stage of a check took, in the order they ran.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stages(Vec<(String, Duration)>);

impl Stages {
    /// Adds `took` to the stage `stage`: a stage run more than once in a check, as each
    /// language saves its cache, took as long as its runs together.
    fn push(&mut self, stage: impl Into<String>, took: Duration) {
        let stage = stage.into();
        if let Some((_, total)) = self.0.iter_mut().find(|(name, _)| *name == stage) {
            *total += took;
        } else {
            self.0.push((stage, took));
        }
    }

    /// Runs `f` as the stage `stage`.
    fn time<T>(&mut self, stage: impl Into<String>, f: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let value = f();
        self.push(stage, started.elapsed());
        value
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, Duration)> + '_ {
        self.0.iter().map(|(stage, took)| (stage.as_str(), *took))
    }

    fn sum(&self, prefix: &str) -> Duration {
        self.iter()
            .filter(|(stage, _)| stage.starts_with(prefix))
            .map(|(_, took)| took)
            .sum()
    }
}

/// A project's graph, and every fact rules see.
#[derive(Debug)]
pub struct Analysis {
    pub graph: Graph,
    /// The project's big facts in memory across all languages.
    pub facts: FactSet,
    /// What the rules that read one file at a time found in the project's files.
    pub checked: Checked,
    pub files: FileStats,
    /// `cache.*`, `rust.*`, `<lang>.*`, `ts.*`, then `derive`.
    pub stages: Stages,
}

impl Analysis {
    /// How many symbols and facts the analysis has.
    #[must_use]
    pub fn counts(&self) -> (usize, usize) {
        (self.facts.get("symbol").len(), self.facts.len())
    }
}

/// What a report says about a rule that ran.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleInfo {
    pub name: String,
    pub severity: Severity,
    pub summary: String,
    pub help: String,
    /// The rule's file, relative to the project root.
    pub path: PathBuf,
    #[serde(default)]
    pub ignore: crate::rules::IgnorePolicy,
}

impl RuleInfo {
    fn of(rule: &Rule) -> Self {
        Self {
            name: rule.name.clone(),
            severity: rule.severity,
            summary: rule.summary.clone(),
            help: rule.help.clone(),
            path: rule.path.clone(),
            ignore: rule.ignore,
        }
    }
}

/// Where a check's times go: its stages, and each rule's.
struct Timed {
    stages: Stages,
    by_rule: Stages,
}

/// What checking found.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub violations: Vec<Violation>,
    /// The rules that ran.
    pub rules: Vec<RuleInfo>,
    /// What the baseline accepts that the check no longer found.
    #[serde(default)]
    pub gone: Vec<Gone>,
    pub files: FileStats,
    pub symbols: usize,
    pub facts: usize,
    /// The analysis's stages, then `store` (the facts rules read), `library` (its relations
    /// they read), and `evaluate` (the rules).
    pub stages: Stages,
    /// How long each rule took. The rules run at once, so these overlap: they aren't
    /// stages.
    #[serde(default)]
    pub by_rule: Stages,
}

impl Report {
    /// How many new violations rules of `severity` have.
    #[must_use]
    pub fn count(&self, severity: Severity) -> usize {
        self.violations
            .iter()
            .filter(|violation| violation.severity == severity && violation.status == Status::New)
            .count()
    }

    /// How many violations have `status`.
    #[must_use]
    pub fn count_status(&self, status: Status) -> usize {
        self.violations
            .iter()
            .filter(|violation| violation.status == status)
            .count()
    }

    /// Whether the check passed: no rule that denies has a new violation.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.count(Severity::Deny) == 0
    }

    #[must_use]
    pub fn total(&self) -> Duration {
        self.stages.sum("")
    }

    /// Opening the cache, reading and resolving the project (its Rust and its TypeScript,
    /// with the fact database brought up to date), and saving the cache.
    #[must_use]
    pub fn extract(&self) -> Duration {
        self.stages.sum("cache.")
            + self.stages.sum("rust.")
            + self.stages.sum("swift.")
            + self.stages.sum("csharp.")
            + self.stages.sum("python.")
            + Grammar::ALL
                .iter()
                .map(|grammar| self.stages.sum(&format!("{}.", grammar.id())))
                .sum::<Duration>()
            + self.stages.sum("ts.")
    }

    /// Type facts: running rust-analyzer, or reading what it found last time.
    #[must_use]
    pub fn types(&self) -> Duration {
        self.stages.sum("types")
    }

    /// Lifting, cycles and the core relations.
    #[must_use]
    pub fn derive(&self) -> Duration {
        self.stages.sum("derive")
    }

    /// Loading the facts rules read, evaluating the library, and running the rules.
    #[must_use]
    pub fn evaluate(&self) -> Duration {
        self.stages.sum("store") + self.stages.sum("library") + self.stages.sum("evaluate")
    }
}

impl Project {
    /// Loads the project at `root`: its configuration, then its rules, so a broken rule
    /// fails before any work. What it reads, it reads through `inputs`.
    ///
    /// # Errors
    /// If the configuration or a rule is invalid.
    pub fn open(root: &Path, inputs: &Inputs) -> Result<Self, Error> {
        let config = Config::load(root, inputs)?;
        let library = Library::load(root, &config, inputs)?;
        let rules = crate::rules::load(root, &config, &library, inputs)?;
        let baseline = Baseline::load(root, &config, inputs)?;
        Ok(Self {
            root: root.to_path_buf(),
            rust_analyzer: semguard_cache::rust_analyzer_from_env(),
            scip_typescript: semguard_cache::scip_typescript_from_env(),
            config,
            library,
            rules,
            baseline,
            memory: None,
        })
    }

    /// Extracts the project's graph and every fact rules see, reading the project through
    /// `inputs`.
    ///
    /// # Errors
    /// If a manifest can't be read.
    pub fn analyze(&self, cache: &CacheMode, inputs: &Inputs) -> Result<Analysis, Error> {
        self.analyze_for(cache, inputs, &self.running())
    }

    /// Analyzes the project for the running rules, with every core and Rust relation: what
    /// `semguard facts` prints.
    ///
    /// # Errors
    /// As [`Self::analyze`].
    pub fn analyze_all(&self, cache: &CacheMode, inputs: &Inputs) -> Result<Analysis, Error> {
        let running = self.running();
        let mut wanted = self.wanted_for(&running);
        wanted.project_graph = true;
        wanted.core = ON_DEMAND_RELATIONS.to_vec();
        wanted.rust = semguard_lang_rust::Wanted::all();
        wanted.ts_project = None;
        self.analyze_tree(&self.root, cache, inputs, &wanted)
    }

    /// Analyzes the project for `rules`: with type facts if one of them reads them.
    ///
    /// # Errors
    /// As [`Self::analyze`].
    pub fn analyze_for(
        &self,
        cache: &CacheMode,
        inputs: &Inputs,
        rules: &[&Rule],
    ) -> Result<Analysis, Error> {
        let wanted = self.wanted_for(rules);
        self.analyze_tree(&self.root, cache, inputs, &wanted)
    }

    /// What analyzing the project for `rules` computes. Type facts are for `rules` alone;
    /// what the rules that read one file at a time find in each is kept for every running
    /// rule, so a check of some rules doesn't check every file again, nor does the next
    /// check of all of them. Only the project's rules check its files: `rules` may be a
    /// query, whose answers aren't kept.
    fn wanted_for(&self, rules: &[&Rule]) -> Wanted<'_> {
        Wanted {
            types: reads(rules, types::RELATION),
            ts_types: reads(rules, types::TS_RELATION),
            project_graph: rules.iter().any(|rule| rule.scope == Scope::Project),
            rust: semguard_lang_rust::Wanted::only(|relation| reads(rules, relation)),
            core: on_demand(|relation| reads(rules, relation)),
            ts_project: Some(ts_project_wanted(rules)),
            files: FileRules::of(&self.running()),
            stream: None,
        }
    }

    /// The rules that aren't off.
    #[must_use]
    pub fn running(&self) -> Vec<&Rule> {
        self.rules
            .iter()
            .filter(|rule| rule.severity != Severity::Off)
            .collect()
    }

    /// Analyzes the project's tree, at `tree`.
    fn analyze_tree(
        &self,
        tree: &Path,
        cache: &CacheMode,
        inputs: &Inputs,
        wanted: &Wanted,
    ) -> Result<Analysis, Error> {
        let mut stages = Stages::default();
        let key = semguard_cache::extractor_key(
            semguard_lang_rust::EXTRACTOR.0,
            semguard_lang_rust::EXTRACTOR.1,
        );
        let (files, project) = match cache {
            CacheMode::Home(home) => {
                let configured = self.config.project_id.as_deref();
                let id = stages.time("cache.project_id", || {
                    home.project_id(&self.root, configured)
                });
                let files = stages.time("cache.open", || {
                    FileCache::open(home, &id, tree, &key).remembering(self.memory.as_deref())
                });
                (files, Some((home, id)))
            }
            CacheMode::Disabled => (FileCache::disabled(), None),
        };
        let languages = self.config.languages;
        let RustAnalysis {
            mut graph,
            mut facts,
            files: mut file_stats,
            method_calls,
            mut checked,
        } = if languages.rust {
            self.analyze_rust(tree, &files, inputs, wanted, &mut stages)?
        } else {
            RustAnalysis::none()
        };
        stages.time("cache.save", || files.save());
        let walked = self.walk_repo(tree, inputs, &mut stages);
        let home = project.as_ref().map(|(home, id)| (*home, id));
        let place = Place {
            tree,
            home,
            walked: &walked,
            files: &[],
        };
        for summarized in
            self.analyze_all_summarized(&place, inputs, wanted, &mut stages, &mut graph)?
        {
            add_files(&mut file_stats, summarized.files);
            checked.extend(summarized.checked);
        }
        if wanted.project_graph {
            stages.time("derive", || {
                let wanted = |relation: &str| wanted.core.contains(&relation);
                facts.extend(core_facts_of(&graph, &wanted).facts);
            });
        }
        let mut ts_types_input = TypeScriptTypes::default();
        if languages.typescript {
            let place = Place {
                tree,
                home,
                walked: &walked,
                files: &wanted.files.typescript,
            };
            let ts = self.typescript(
                &place,
                inputs,
                &mut stages,
                &mut facts,
                wanted.ts_project.as_ref(),
                wanted.stream,
            )?;
            add_files(&mut file_stats, ts.files);
            checked.extend(ts.checked);
            ts_types_input = TypeScriptTypes {
                method_calls: ts.method_calls,
                configs: ts.configs,
            };
        }
        if wanted.types {
            let keep = project
                .as_ref()
                .map(|(home, project)| types::Keep { home, project });
            let started = Instant::now();
            self.type_facts(tree, keep, &method_calls, &mut facts, inputs)?;
            stages.push("types", started.elapsed());
        }
        if wanted.ts_types {
            let keep = project
                .as_ref()
                .map(|(home, project)| types::Keep { home, project });
            let started = Instant::now();
            self.ts_type_facts(tree, keep, &ts_types_input, &mut facts, inputs)?;
            stages.push("types.ts", started.elapsed());
        }
        Ok(Analysis {
            graph,
            facts,
            checked,
            files: file_stats,
            stages,
        })
    }

    /// The Rust tree at `tree`: its graph and facts, and what the rules that read one
    /// file at a time find in its files.
    fn analyze_rust(
        &self,
        tree: &Path,
        files: &FileCache,
        inputs: &Inputs,
        wanted: &Wanted,
        stages: &mut Stages,
    ) -> Result<RustAnalysis, Error> {
        let excluded = |path: &str| self.config.excludes(path);
        let rust = semguard_lang_rust::analyze(tree, files, &excluded, inputs, &wanted.rust)?;
        push_rust_stages(stages, &rust.stages);
        let checks = FileChecks::new(&self.library, &wanted.files.rust, Language::Rust)
            .streaming(wanted.stream);
        let started = Instant::now();
        let sources = rust.file_sources();
        let checked =
            syntax_files::check(&checks, &sources, tree, inputs, files, "rust-checked-v2")?;
        stages.push("rust.files", started.elapsed());
        Ok(RustAnalysis {
            graph: rust.graph,
            facts: rust.facts,
            files: rust.files,
            method_calls: rust.method_calls,
            checked,
        })
    }

    /// The files of each summarized language the project has in the tree at `place`:
    /// as [`Self::analyze_summarized`] has them.
    fn analyze_all_summarized(
        &self,
        place: &Place<'_>,
        inputs: &Inputs,
        wanted: &Wanted,
        stages: &mut Stages,
        graph: &mut Graph,
    ) -> Result<Vec<Summarized>, Error> {
        let mut all = vec![
            self.analyze_summarized::<Swift>(place, inputs, wanted, stages, graph)?,
            self.analyze_summarized::<CSharp>(place, inputs, wanted, stages, graph)?,
            self.analyze_summarized::<Python>(place, inputs, wanted, stages, graph)?,
        ];
        for grammar in self.config.languages.grammars.iter() {
            all.push(grammar.visit(Analyze {
                project: self,
                place,
                inputs,
                wanted,
                stages: &mut *stages,
                graph: &mut *graph,
            })?);
        }
        Ok(all.into_iter().flatten().collect())
    }

    /// The files of `F` in the tree at `place`, if the project has it: their symbols and
    /// what their names resolve to, into `graph`, and what the rules that read one file
    /// at a time find in them.
    fn analyze_summarized<F: Summarizes>(
        &self,
        place: &Place<'_>,
        inputs: &Inputs,
        wanted: &Wanted,
        stages: &mut Stages,
        graph: &mut Graph,
    ) -> Result<Option<Summarized>, Error> {
        if !F::is_read(self.config.languages) {
            return Ok(None);
        }
        let files = match place.home {
            Some((home, id)) => {
                FileCache::open(home, id, place.tree, &semguard_lang::extractor_key::<F>())
                    .remembering(self.memory.as_deref())
            }
            None => FileCache::disabled(),
        };
        let language = F::LANGUAGE;
        let checks = FileChecks::new(&self.library, wanted.files.of_language(language), language)
            .streaming(wanted.stream);
        let kept_as = format!("{}-checked-v2", F::PREFIX);
        if !wanted.project_graph {
            let started = Instant::now();
            let walked = semguard_lang::walked_files::<F>(place.tree, place.walked, inputs);
            let (checked, stats) = syntax_files::check_walked_files_only::<F>(
                &checks, walked, inputs, &files, &kept_as,
            )?;
            stages.push(format!("{}.files", F::NAME), started.elapsed());
            stages.time("cache.save", || files.save());
            return Ok(Some(Summarized {
                files: FileStats {
                    by_stat: stats.by_stat,
                    by_content: stats.by_content,
                    computed: stats.computed,
                },
                checked,
            }));
        }
        let mut stream =
            syntax_files::StreamChecker::new(&checks, place.tree, inputs, &files, &kept_as);
        let load_started = Instant::now();
        let mut file_check_took = Duration::ZERO;
        let project = semguard_lang::load_walked_streaming::<F, EvalError>(
            place.tree,
            place.walked,
            &files,
            inputs,
            |chunk| {
                let started = Instant::now();
                let res = stream.check_chunk(chunk);
                file_check_took += started.elapsed();
                res
            },
        )?;
        let load_total = load_started.elapsed();
        stages.push(
            format!("{}.load", F::NAME),
            load_total.saturating_sub(file_check_took),
        );
        // What the last check of this worktree resolved, in a process that checks it again.
        let last = files.left::<semguard_lang::resolve::Resolutions>("resolutions");
        let replay = if files.leaves() {
            semguard_lang::resolve::Replay::From(last.as_deref())
        } else {
            semguard_lang::resolve::Replay::Never
        };
        let resolutions = stages.time(format!("{}.resolve", F::NAME), || {
            project.resolve_into(graph, replay)
        });
        if let Some(resolutions) = resolutions {
            files.leave("resolutions", resolutions);
        }
        let finish_started = Instant::now();
        let checked = stream.finish(&files, &kept_as);
        stages.push(
            format!("{}.files", F::NAME),
            file_check_took + finish_started.elapsed(),
        );
        stages.time("cache.save", || files.save());
        let files = FileStats {
            by_stat: project.files.by_stat,
            by_content: project.files.by_content,
            computed: project.files.computed,
        };
        Ok(Some(Summarized { files, checked }))
    }

    /// Adds to `facts` the type facts of the Rust tree at `tree`: what its method calls
    /// call.
    fn type_facts(
        &self,
        tree: &Path,
        keep: Option<types::Keep<'_>>,
        method_calls: &[MethodCallSite],
        facts: &mut FactSet,
        inputs: &Inputs,
    ) -> Result<(), Error> {
        let tree = types::Tree {
            root: tree,
            rust_analyzer: self.rust_analyzer.clone(),
        };
        let targets = types::method_targets(&tree, facts, method_calls, keep, inputs)?;
        types::insert(facts, targets);
        Ok(())
    }

    /// Adds to `facts` the TypeScript type facts of `tree`: what its method calls call.
    fn ts_type_facts(
        &self,
        tree: &Path,
        keep: Option<types::Keep<'_>>,
        ts: &TypeScriptTypes,
        facts: &mut FactSet,
        inputs: &Inputs,
    ) -> Result<(), Error> {
        let tree = types::TsTree {
            root: tree,
            scip_typescript: self.scip_typescript.clone(),
            configs: &ts.configs,
        };
        let targets = types::ts_method_targets(&tree, facts, &ts.method_calls, keep, inputs)?;
        types::insert_ts(facts, targets);
        Ok(())
    }

    /// Step 0 (RFD0024): walks `tree` once for all active walked languages (TypeScript,
    /// Swift, C#, Python, and grammars). Skips directories skipped by every active walked
    /// language; each language still filters its own `SKIPPED` dirs from the shared list.
    fn walk_repo(
        &self,
        tree: &Path,
        inputs: &Inputs,
        stages: &mut Stages,
    ) -> Vec<semguard_cache::walk::Walked> {
        let langs = self.config.languages;
        let mut lists: Vec<&'static [&'static str]> = Vec::new();
        if langs.typescript {
            lists.push(semguard_lang_ts::SKIPPED);
        }
        if langs.swift {
            lists.push(<Swift as Frontend>::SKIPPED);
        }
        if langs.csharp {
            lists.push(<CSharp as Frontend>::SKIPPED);
        }
        if langs.python {
            lists.push(<Python as Frontend>::SKIPPED);
        }
        for grammar in langs.grammars.iter() {
            lists.push(grammar.skipped());
        }
        if lists.is_empty() {
            return Vec::new();
        }
        let excluded = |path: &str| self.config.excludes(path);
        let skipped = |name: &str| lists.iter().all(|list| list.contains(&name));
        let include_hidden = |path: &str, is_dir: bool| self.config.allows_hidden(path, is_dir);
        let wanted = semguard_cache::walk::Wanted {
            excluded: &excluded,
            skipped: &skipped,
            include_hidden: &include_hidden,
        };
        stages.time("walk", || semguard_cache::walk::walk(tree, inputs, &wanted))
    }

    /// The TypeScript facts of the tree at `tree`, cached via [`FileCache`] when enabled,
    /// else extracted from scratch; and what per-file rules found in its files.
    fn typescript(
        &self,
        place: &Place<'_>,
        inputs: &Inputs,
        stages: &mut Stages,
        facts: &mut FactSet,
        wanted_project: Option<&rustc_hash::FxHashSet<String>>,
        stream: Option<&Stream<'_>>,
    ) -> Result<TypeScript, Error> {
        let Place {
            tree,
            home,
            walked,
            files,
        } = *place;
        let checks = FileChecks::new(&self.library, files, Language::TypeScript).streaming(stream);
        let walk = semguard_lang_ts::Walk::from_walked(walked);
        let extracted = match home {
            None => stages.time("ts.extract", || {
                typescript::in_memory(tree, &walk, &checks, wanted_project, inputs)
            })?,
            Some((home, id)) => {
                let cache = FileCache::open(home, id, tree, &semguard_lang_ts::extractor_key())
                    .remembering(self.memory.as_deref());
                stages.time("ts.sync", || {
                    typescript::sync(&cache, tree, &walk, &checks, wanted_project, inputs)
                })?
            }
        };
        facts.extend(extracted.facts);
        Ok(TypeScript {
            files: extracted.files,
            checked: extracted.checked,
            method_calls: extracted.method_calls,
            configs: walk.configs,
        })
    }

    /// Runs the rules against an analysis: violations suppressed inline are removed, and
    /// violations the baseline accepts are baselined.
    ///
    /// # Errors
    /// If a rule can't be evaluated.
    pub fn evaluate(&self, analysis: &Analysis, inputs: &Inputs) -> Result<Report, Error> {
        self.evaluate_with(analysis, inputs, &self.running(), None, None)
    }

    fn evaluate_with(
        &self,
        analysis: &Analysis,
        inputs: &Inputs,
        running: &[&Rule],
        stream: Option<&Stream<'_>>,
        suppressions_cache: Option<&FileCache>,
    ) -> Result<Report, Error> {
        let mut timed = Timed {
            stages: analysis.stages.clone(),
            by_rule: Stages::default(),
        };
        let mut violations = self.violations(&analysis.facts, running, &mut timed, stream)?;
        violations.extend(analysis.checked.violations(running));
        timed
            .by_rule
            .0
            .extend(analysis.checked.took.iter().cloned());
        if let Some(stream) = stream {
            stream.suppress(&mut violations);
        } else if !violations.is_empty() {
            suppress::Filter::new(running, &self.root, inputs)
                .with_cache(suppressions_cache)
                .apply(&mut violations);
        }
        crate::evaluate::sort(&mut violations);
        let gone = classify(&mut violations, &self.baseline);
        if let Some(stream) = stream {
            stream.finish(&violations);
        }
        let (symbols, facts) = analysis.counts();
        Ok(Report {
            violations,
            rules: running.iter().map(|rule| RuleInfo::of(rule)).collect(),
            gone,
            files: analysis.files,
            symbols,
            facts,
            stages: timed.stages,
            by_rule: timed.by_rule,
        })
    }

    /// The violations of those of `rules` that read the project over `facts`, timed as
    /// stages. The rest checked each file as it was extracted.
    fn violations(
        &self,
        facts: &FactSet,
        rules: &[&Rule],
        timed: &mut Timed,
        stream: Option<&Stream<'_>>,
    ) -> Result<Vec<Violation>, Error> {
        let rules: Vec<&Rule> = rules
            .iter()
            .copied()
            .filter(|rule| rule.scope == Scope::Project)
            .collect();
        let rules = rules.as_slice();
        let started = Instant::now();
        let mut store = Store::new(facts, rules);
        timed.stages.push("store", started.elapsed());
        let started = Instant::now();
        store.evaluate_library(&self.library, rules)?;
        timed.stages.push("library", started.elapsed());
        let started = Instant::now();
        let evaluated = evaluate_with(rules, &store, stream)?;
        timed.stages.push("evaluate", started.elapsed());
        for (rule, took) in evaluated.took {
            timed.by_rule.push(rule, took);
        }
        // Nothing waits for the store to be freed.
        #[cfg(not(target_family = "wasm"))]
        std::thread::spawn(move || drop(store));
        #[cfg(target_family = "wasm")]
        drop(store);
        Ok(evaluated.violations)
    }

    /// The answers to `rule`, which reads one file at a time, in each of the project's
    /// TypeScript files: extracted now, and neither they nor the answers kept.
    ///
    /// # Errors
    /// If `rule` can't be evaluated.
    pub fn query_files(
        &self,
        rule: &Rule,
        cache: &CacheMode,
        inputs: &Inputs,
    ) -> Result<Vec<Vec<(String, crate::Binding)>>, Error> {
        let Scope::File(language) = rule.scope else {
            return Ok(Vec::new());
        };
        let checks = FileChecks::new(&self.library, &[rule], language);
        let excluded = |path: &str| self.config.excludes(path);
        let mut answers: Vec<_> = match language {
            Language::TypeScript if self.config.languages.typescript => {
                let walked = self.walk_repo(&self.root, inputs, &mut Stages::default());
                let walk = semguard_lang_ts::Walk::from_walked(&walked);
                let checked = typescript::check_files(&self.root, &walk, &checks, inputs)?;
                checked
                    .found
                    .into_iter()
                    .map(|(_, answer)| answer.bindings)
                    .collect()
            }
            Language::Rust if self.config.languages.rust => {
                let files = self.file_cache(cache);
                let rust = semguard_lang_rust::analyze(
                    &self.root,
                    &files,
                    &excluded,
                    inputs,
                    &semguard_lang_rust::Wanted::none(),
                )?;
                files.save();
                // Nothing is kept: a query's answers aren't the project's.
                let mut answers = Vec::new();
                for source in rust.file_sources() {
                    let Some((numbered, definitions)) = source.numbered(&self.root, inputs) else {
                        continue;
                    };
                    let found = checks.check_numbered(numbered, source.name(), definitions)?;
                    for rows in found {
                        answers.extend(rows.into_iter().map(|answer| answer.bindings));
                    }
                }
                answers
            }
            Language::Swift => self.query_summarized::<Swift>(&checks, inputs)?,
            Language::CSharp => self.query_summarized::<CSharp>(&checks, inputs)?,
            Language::Python => self.query_summarized::<Python>(&checks, inputs)?,
            Language::Grammar(grammar) => grammar.visit(Query {
                project: self,
                checks: &checks,
                inputs,
            })?,
            Language::TypeScript | Language::Rust => Vec::new(),
        };
        answers.sort();
        Ok(answers)
    }

    /// The answers to `checks` in each of `F`'s files: summarized now, nothing kept.
    fn query_summarized<F: Summarizes>(
        &self,
        checks: &FileChecks<'_>,
        inputs: &Inputs,
    ) -> Result<Vec<Vec<(String, crate::Binding)>>, Error> {
        if !F::is_read(self.config.languages) {
            return Ok(Vec::new());
        }
        let walked = self.walk_repo(&self.root, inputs, &mut Stages::default());
        let files = FileCache::disabled();
        let project = semguard_lang::load_walked::<F>(&self.root, &walked, &files, inputs);
        let mut answers = Vec::new();
        for source in &project.sources {
            let found = match source.numbered_facts(&self.root, inputs) {
                Some((numbered, definitions)) => {
                    checks.check_numbered(numbered, &source.name, definitions)?
                }
                None => checks.check(&source.facts())?,
            };
            for rows in found {
                answers.extend(rows.into_iter().map(|answer| answer.bindings));
            }
        }
        Ok(answers)
    }

    /// The cache of the project's Rust files, if `cache` keeps one.
    fn file_cache(&self, cache: &CacheMode) -> FileCache {
        let CacheMode::Home(home) = cache else {
            return FileCache::disabled();
        };
        let key = semguard_lang_rust::extractor_key();
        let id = home.project_id(&self.root, self.config.project_id.as_deref());
        FileCache::open(home, &id, &self.root, &key).remembering(self.memory.as_deref())
    }

    /// Every fact of the TypeScript file at `path` (relative to the root), its syntax too,
    /// as the project's rules see it: extracted now.
    ///
    /// # Errors
    /// If it can't be read.
    pub fn file_facts(&self, path: &str, inputs: &Inputs) -> Result<FactSet, Error> {
        let full = self.root.join(path);
        if Swift::reads(path) {
            return summarized_file_facts::<Swift>(path, &full, inputs);
        }
        if CSharp::reads(path) {
            return summarized_file_facts::<CSharp>(path, &full, inputs);
        }
        if Python::reads(path) {
            return summarized_file_facts::<Python>(path, &full, inputs);
        }
        if let Some(grammar) = Grammar::ALL.iter().find(|grammar| grammar.reads(path)) {
            return grammar.visit(FileFacts {
                path,
                full: &full,
                inputs,
            });
        }
        let rust = Path::new(path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("rs"));
        if rust {
            let text = inputs.read_to_string(&full).map_err(|source| Error::Read {
                path: full.clone(),
                source,
            })?;
            return Ok(semguard_lang_rust::syntax_facts(path, &text));
        }
        let extraction = Extraction {
            syntax: Syntax::Wanted,
        };
        let text = inputs.read_to_string(&full).map_err(|source| Error::Read {
            path: full.clone(),
            source,
        })?;
        let imports = semguard_lang_ts::Imports::new(&self.root);
        Ok(semguard_lang_ts::extract(&imports, extraction, path, &text))
    }

    /// Analyzes the project and runs its rules.
    ///
    /// # Errors
    /// As [`Self::analyze`] and [`Self::evaluate`].
    pub fn check(&self, cache: &CacheMode, inputs: &Inputs) -> Result<Report, Error> {
        self.check_with(cache, inputs, None)
    }

    /// Like [`Self::check`], optionally publishing every new violation once as it becomes
    /// available. The returned report still includes all findings in stable order.
    ///
    /// # Errors
    /// As [`Self::check`]. A check can fail after publishing some diagnostics.
    pub fn check_with(
        &self,
        cache: &CacheMode,
        inputs: &Inputs,
        emit: Option<&OnViolations<'_>>,
    ) -> Result<Report, Error> {
        let running = self.running();
        let defer = |v: &Violation| self.baseline.may_accept(v);
        let suppressions_cache = match cache {
            CacheMode::Home(home) => {
                let id = home.project_id(&self.root, self.config.project_id.as_deref());
                let key = semguard_cache::extractor_key("suppressions", 1);
                Some(
                    FileCache::open(home, &id, &self.root, &key)
                        .remembering(self.memory.as_deref()),
                )
            }
            CacheMode::Disabled => None,
        };
        let stream = emit.map(|emit| {
            Stream::new(
                emit,
                &defer,
                &running,
                &self.root,
                inputs,
                suppressions_cache.as_ref(),
            )
        });
        let mut wanted = self.wanted_for(&running);
        wanted.stream = stream.as_ref();
        let analysis = self.analyze_tree(&self.root, cache, inputs, &wanted)?;
        let report = self.evaluate_with(
            &analysis,
            inputs,
            &running,
            stream.as_ref(),
            suppressions_cache.as_ref(),
        );
        // Nothing waits for the graph and its facts to be freed, one allocation at a time.
        #[cfg(not(target_family = "wasm"))]
        std::thread::spawn(move || drop(analysis));
        #[cfg(target_family = "wasm")]
        drop(analysis);
        report
    }
}

/// What a check computes beyond each file's facts, because a rule reads it.
struct Wanted<'r> {
    /// Rust type facts, from rust-analyzer.
    types: bool,
    /// TypeScript type facts, from `scip-typescript`.
    ts_types: bool,
    /// Whether any running rule reads project-scoped relations (or `semguard facts` asks for all).
    project_graph: bool,
    /// The Rust relations that are read.
    rust: semguard_lang_rust::Wanted,
    /// Those of the core relations derived on demand that are read: deriving all of them
    /// is most of deriving the core facts of a large graph.
    core: Vec<&'static str>,
    /// Project-wide relations read by project-scoped rules for TypeScript, or `None` when
    /// all non-syntax facts are wanted (e.g. `semguard facts`).
    ts_project: Option<rustc_hash::FxHashSet<String>>,
    /// The rules that check each file, with its syntax.
    files: FileRules<'r>,
    stream: Option<&'r Stream<'r>>,
}

/// The rules that check each file of a language, with its syntax.
struct FileRules<'r> {
    typescript: Vec<&'r Rule>,
    rust: Vec<&'r Rule>,
    swift: Vec<&'r Rule>,
    csharp: Vec<&'r Rule>,
    python: Vec<&'r Rule>,
    /// Each grammar's, in [`Grammar::ALL`]'s order.
    grammars: Vec<Vec<&'r Rule>>,
}

impl<'r> FileRules<'r> {
    fn of(rules: &[&'r Rule]) -> Self {
        Self {
            typescript: of_files(rules, Language::TypeScript),
            rust: of_files(rules, Language::Rust),
            swift: of_files(rules, Language::Swift),
            csharp: of_files(rules, Language::CSharp),
            python: of_files(rules, Language::Python),
            grammars: Grammar::ALL
                .iter()
                .map(|grammar| of_files(rules, Language::Grammar(*grammar)))
                .collect(),
        }
    }

    fn of_language(&self, language: Language) -> &[&'r Rule] {
        match language {
            Language::TypeScript => &self.typescript,
            Language::Rust => &self.rust,
            Language::Swift => &self.swift,
            Language::CSharp => &self.csharp,
            Language::Python => &self.python,
            Language::Grammar(grammar) => Grammar::ALL
                .iter()
                .position(|g| *g == grammar)
                .map_or(&[], |at| &self.grammars[at]),
        }
    }
}

/// A tree's files of a summarized language: how they were found, and what their checks
/// found.
struct Summarized {
    files: FileStats,
    checked: Checked,
}

/// A tree's Rust: its graph and facts, how its files were found, its method calls (for
/// type facts), and what its files' checks found.
struct RustAnalysis {
    graph: Graph,
    facts: FactSet,
    files: FileStats,
    method_calls: Vec<MethodCallSite>,
    checked: Checked,
}

impl RustAnalysis {
    /// A tree with no Rust.
    fn none() -> Self {
        Self {
            graph: Graph::new(),
            facts: FactSet::new(),
            files: FileStats::default(),
            method_calls: Vec::new(),
            checked: Checked::default(),
        }
    }
}

/// Where a tree's TypeScript facts go: its fact database in `home`, if a cache is kept;
/// each file checked by `files`.
#[derive(Clone, Copy)]
struct Place<'a> {
    tree: &'a Path,
    home: Option<(&'a Home, &'a semguard_cache::ProjectId)>,
    walked: &'a [semguard_cache::walk::Walked],
    files: &'a [&'a Rule],
}

/// Inputs passed from TypeScript extraction to `scip-typescript` type resolution.
#[derive(Default)]
struct TypeScriptTypes {
    method_calls: Vec<semguard_lang_ts::MethodCallSite>,
    configs: Vec<String>,
}

/// A tree's TypeScript: how its files were looked at, what its files' checks found,
/// its method call sites (for `ts:method_target`), and its config files.
struct TypeScript {
    files: FileStats,
    checked: Checked,
    method_calls: Vec<semguard_lang_ts::MethodCallSite>,
    configs: Vec<String>,
}

/// Every fact of `F`'s file at `path` (relative to the root; `full` from here), its
/// syntax too: summarized now.
fn summarized_file_facts<F: Frontend>(
    path: &str,
    full: &Path,
    inputs: &Inputs,
) -> Result<FactSet, Error> {
    let text = inputs.read_to_string(full).map_err(|source| Error::Read {
        path: full.to_path_buf(),
        source,
    })?;
    Ok(semguard_lang::file_facts::<F>(path, &text))
}

/// Adds to `total` how `more` files were looked at.
fn add_files(total: &mut FileStats, more: FileStats) {
    total.by_stat += more.by_stat;
    total.by_content += more.by_content;
    total.computed += more.computed;
}

fn reads(rules: &[&Rule], relation: &str) -> bool {
    rules
        .iter()
        .flat_map(|rule| &rule.relations)
        .any(|read| read == relation)
}

fn ts_project_wanted(rules: &[&Rule]) -> rustc_hash::FxHashSet<String> {
    let mut wanted = rustc_hash::FxHashSet::default();
    let mut needs_defined_at = false;
    for rule in rules {
        if rule.scope == Scope::Project {
            for relation in &rule.relations {
                wanted.insert(relation.clone());
            }
            let binds_file_and_line = rule.queries.len() == 1
                && rule.variables.iter().any(|v| v == "File")
                && rule.variables.iter().any(|v| v == "Line");
            if !binds_file_and_line {
                needs_defined_at = true;
            }
        }
    }
    if needs_defined_at {
        // Store::new uses `defined_at` for site fallback when a rule binds a symbol.
        wanted.insert("defined_at".to_owned());
    }
    if wanted.contains("scc") || wanted.contains("scc_member") {
        wanted.insert("dep".to_owned());
    }
    if wanted.contains(types::TS_RELATION) {
        wanted.insert("symbol".to_owned());
        wanted.insert("defined_at".to_owned());
    }
    wanted
}

/// Those of [`ON_DEMAND_RELATIONS`] that are `read`.
fn on_demand(read: impl Fn(&str) -> bool) -> Vec<&'static str> {
    ON_DEMAND_RELATIONS
        .iter()
        .copied()
        .filter(|&relation| read(relation))
        .collect()
}

/// The stages of analyzing a tree's Rust, each its own time: resolving's phases are
/// stages of their own, so `rust.resolve` is what resolving took besides them, and a
/// check's stages add up to no more than it took.
fn push_rust_stages(stages: &mut Stages, rust: &semguard_lang_rust::Stages) {
    let resolving = rust.resolving;
    let phases = resolving.symbols + resolving.references + resolving.facts;
    stages.push("rust.workspace", rust.workspace);
    stages.push("rust.load", rust.load);
    stages.push("rust.resolve", rust.resolve.saturating_sub(phases));
    stages.push("rust.symbols", resolving.symbols);
    stages.push("rust.references", resolving.references);
    stages.push("rust.facts", resolving.facts);
}

/// Those of `rules` that read one `language` file at a time.
fn of_files<'r>(rules: &[&'r Rule], language: Language) -> Vec<&'r Rule> {
    rules
        .iter()
        .copied()
        .filter(|rule| rule.scope == Scope::File(language))
        .collect()
}

/// [`Project::analyze_summarized`], for a grammar.
struct Analyze<'a, 'p, 'r> {
    project: &'a Project,
    place: &'a Place<'p>,
    inputs: &'a Inputs,
    wanted: &'a Wanted<'r>,
    stages: &'a mut Stages,
    graph: &'a mut Graph,
}

impl Visit for Analyze<'_, '_, '_> {
    type Output = Result<Option<Summarized>, Error>;

    fn visit<F: Summarizes>(self) -> Self::Output {
        self.project.analyze_summarized::<F>(
            self.place,
            self.inputs,
            self.wanted,
            self.stages,
            self.graph,
        )
    }
}

/// [`Project::query_summarized`], for a grammar.
struct Query<'a, 'c> {
    project: &'a Project,
    checks: &'a FileChecks<'c>,
    inputs: &'a Inputs,
}

impl Visit for Query<'_, '_> {
    type Output = Result<Vec<Vec<(String, crate::Binding)>>, Error>;

    fn visit<F: Summarizes>(self) -> Self::Output {
        self.project.query_summarized::<F>(self.checks, self.inputs)
    }
}

/// [`summarized_file_facts`], for a grammar.
struct FileFacts<'a> {
    path: &'a str,
    full: &'a Path,
    inputs: &'a Inputs,
}

impl Visit for FileFacts<'_> {
    type Output = Result<FactSet, Error>;

    fn visit<F: Summarizes>(self) -> Self::Output {
        summarized_file_facts::<F>(self.path, self.full, self.inputs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stage_run_twice_took_as_long_as_both_runs_where_it_first_ran() {
        let mut stages = Stages::default();
        stages.push("cache.save", Duration::from_millis(2));
        stages.push("derive", Duration::from_millis(5));
        stages.push("cache.save", Duration::from_millis(3));
        assert_eq!(
            stages.iter().collect::<Vec<_>>(),
            [
                ("cache.save", Duration::from_millis(5)),
                ("derive", Duration::from_millis(5))
            ]
        );
    }

    #[test]
    fn rust_s_stages_add_up_to_what_analyzing_it_took() {
        let ms = Duration::from_millis;
        let rust = semguard_lang_rust::Stages {
            workspace: ms(1),
            load: ms(20),
            resolve: ms(12),
            resolving: semguard_lang_rust::resolve::ResolveStages {
                symbols: ms(2),
                references: ms(5),
                facts: ms(4),
            },
        };
        let mut stages = Stages::default();
        push_rust_stages(&mut stages, &rust);
        assert_eq!(stages.sum(""), ms(1 + 20 + 12));
        assert_eq!(
            stages.iter().find(|(stage, _)| *stage == "rust.resolve"),
            Some(("rust.resolve", ms(1))),
            "resolving besides its phases"
        );
    }

    #[test]
    fn project_root_ignores_semguard_global_home_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let global_home = dir.path().join(".semguard");
        std::fs::create_dir_all(&global_home).expect("global home");
        let repo = dir.path().join("code").join("myrepo");
        let sub = repo.join("src");
        std::fs::create_dir_all(&sub).expect("sub");

        let home = Home::at(global_home);
        assert_eq!(project_root_with_home(&sub, Some(&home)), None);

        std::fs::create_dir_all(repo.join(".semguard")).expect("repo .semguard");
        assert_eq!(project_root_with_home(&sub, Some(&home)), Some(repo));
    }
}
