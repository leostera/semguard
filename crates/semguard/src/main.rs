//! `semguard`: check a project's rules, ask its graph questions, and print its facts.

mod hook;
mod init;
mod mcp;
mod render;
mod server;

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use semguard_cache::{Home, Inputs, ServerMode};
use semguard_check::evaluate::Store;
use semguard_check::rules::{Relations, Scope, parse};
use semguard_check::{CacheMode, OnViolations, Project, Severity, find_root};
use semguard_server::{Checked, CheckedJson};

#[derive(Parser)]
#[command(
    version,
    about = "Keep your program's shape: rules over its graph, checked on every change."
)]
struct Cli {
    /// The project's root. Default: the nearest directory with an semguard.toml or an .semguard
    /// directory, from the current one.
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    /// Compute everything, keeping nothing in ~/.semguard.
    #[arg(long, global = true)]
    no_cache: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run every rule; exit 1 if a rule that denies has a violation.
    ///
    /// In a Git or semguard project, asks the server unless disabled. Outside a project
    /// the check runs in this process so cancelling it stops the scan. Use
    /// `SEMGUARD_SERVER=on` to request the server for a loose directory too.
    Check {
        #[arg(long, value_enum, default_value_t = CheckFormat::Human)]
        format: CheckFormat,
        /// Check in this process.
        #[arg(long)]
        no_server: bool,
    },
    /// Accept every violation a check finds now: write them to the baseline file
    /// (`.semguard/baseline.json`), so only new ones fail a check.
    Baseline,
    /// Answer a Datalog query over the project's facts.
    Query {
        /// One or more datafox queries, separated by `;`.
        query: String,
        #[arg(long, value_enum, default_value_t = Format::Human)]
        format: Format,
    },
    /// Print the facts rules see: every relation, or the ones named. A file's syntax
    /// (`ts:expr`, ...) is never kept: name the files to print theirs.
    Facts {
        relations: Vec<String>,
        /// Print this TypeScript file's facts, its syntax too, extracted now.
        #[arg(long, value_name = "PATH")]
        file: Vec<String>,
    },
    /// List the project's rules: its own and its packs', with what each does.
    Rules {
        /// List the packs semguard ships instead, and which the project has on.
        #[arg(long)]
        packs: bool,
    },
    /// Set up rule packs and optionally install local Git hooks.
    Init {
        /// Run a working-tree check before a commit, a push of HEAD, both, or neither.
        /// Without this flag, ask in a terminal and install nothing in scripts.
        #[arg(long, value_enum)]
        git_hooks: Option<init::GitHooks>,
    },
    /// Answer an agent over MCP on stdin and stdout: the project's rules, the packs, the
    /// relations rules read, the rule language, queries, and checks (by `semguard server`).
    Mcp,
    /// Answer an agent's hook on stdin: record the project's violations when a turn
    /// starts, and have the agent fix the ones it introduced before the turn ends.
    Hook {
        #[arg(value_enum)]
        agent: hook::Agent,
    },
    /// Run the server `semguard check` asks, in the foreground; or describe or stop it.
    Server {
        #[command(subcommand)]
        command: Option<ServerCommand>,
    },
}

#[derive(Subcommand)]
pub enum ServerCommand {
    /// What the server runs, and the projects it keeps.
    Status,
    /// Stop the server.
    Stop,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Human,
    Json,
}

/// How `semguard check` prints its report.
#[derive(Clone, Copy, ValueEnum)]
enum CheckFormat {
    /// Stream errors. Group all new warnings by file and rule, with one row per match.
    Human,
    /// Stream every new error and warning with its source or project context.
    Full,
    /// One JSON object.
    Json,
    /// GitHub Actions annotations, on the lines of a pull request's diff, and a job
    /// summary when `GITHUB_STEP_SUMMARY` is set.
    Github,
    /// SARIF 2.1.0 JSON, for GitHub Code Scanning, GitLab SAST, and IDE SARIF viewers.
    Sarif,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("semguard: {err}");
            let mut source = std::error::Error::source(&*err);
            while let Some(cause) = source {
                eprintln!("  caused by: {cause}");
                source = cause.source();
            }
            ExitCode::from(2)
        }
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn run(cli: Cli) -> Result<ExitCode> {
    let root = match (cli.root, &cli.command) {
        (Some(root), _) => root,
        (None, Command::Init { .. }) => std::env::current_dir()?,
        (None, _) => find_root(&std::env::current_dir()?),
    };
    // The server needs an absolute root, and the paths in errors are the same whether the
    // server or this process checked.
    let root = std::path::absolute(root)?;
    let cache = match (cli.no_cache, Home::from_env()) {
        (false, Some(home)) => CacheMode::Home(home),
        _ => CacheMode::Disabled,
    };
    match cli.command {
        Command::Check { format, no_server } => {
            let place = if no_server {
                Place::Here
            } else {
                Place::for_root(&root, &cache)
            };
            check(&root, &cache, &place, format)
        }
        Command::Baseline => baseline(&root, &cache),
        Command::Query { query, format } => query_command(&root, &cache, &query, format),
        Command::Facts { relations, file } => facts(&root, &cache, &relations, &file),
        Command::Rules { packs: false } => rules(&root),
        Command::Rules { packs: true } => packs(&root),
        Command::Init { git_hooks } => init::run(&root, git_hooks).map(|()| ExitCode::SUCCESS),
        Command::Mcp => mcp::run(root, cache),
        Command::Hook { agent } => Ok(hook_command(agent, &cache)),
        Command::Server { command } => {
            let home = Home::from_env().ok_or("no semguard home: set SEMGUARD_HOME, or HOME")?;
            server::run(&home, command)
        }
    }
}

/// Where a check runs.
enum Place<'a> {
    /// In the server of this home; in this process if it doesn't answer.
    Server(&'a Home),
    /// In this process.
    Here,
}

impl<'a> Place<'a> {
    fn for_root(root: &Path, cache: &'a CacheMode) -> Self {
        let CacheMode::Home(home) = cache else {
            return Self::Here;
        };
        match ServerMode::from_env() {
            ServerMode::On => Self::Server(home),
            ServerMode::Auto
                if root.ancestors().any(|p| p.join(".git").exists())
                    || semguard_check::project_root(root).is_some() =>
            {
                Self::Server(home)
            }
            ServerMode::Auto | ServerMode::Off => Self::Here,
        }
    }
}

fn check(
    root: &Path,
    cache: &CacheMode,
    place: &Place<'_>,
    format: CheckFormat,
) -> Result<ExitCode> {
    match format {
        CheckFormat::Human => check_human(root, cache, place, render::Detail::Grouped),
        CheckFormat::Full => check_human(root, cache, place, render::Detail::Full),
        CheckFormat::Json => check_json(root, cache, place),
        CheckFormat::Github => {
            let (report, served) = checked(root, cache, place)?;
            print!("{}", render::github(&report, served.as_ref()));
            if let Some(path) = semguard_cache::github_step_summary() {
                let mut summary = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)?;
                summary.write_all(render::github_summary(&report).as_bytes())?;
            }
            Ok(exit_code(report.passed()))
        }
        CheckFormat::Sarif => {
            let (report, _) = checked(root, cache, place)?;
            let mut out = Vec::new();
            render::write_sarif(&mut out, &report)?;
            std::io::stdout().lock().write_all(&out)?;
            Ok(exit_code(report.passed()))
        }
    }
}

fn check_human(
    root: &Path,
    cache: &CacheMode,
    place: &Place<'_>,
    detail: render::Detail,
) -> Result<ExitCode> {
    let output = render::Human::new(root, detail);
    if let Place::Server(home) = place {
        match server::check_streaming(home, root, &mut |found| output.diagnostics(found)) {
            Ok(Ok(checked)) => {
                output.finish(&checked.report, Some(&served(&checked)))?;
                return Ok(exit_code(checked.report.passed()));
            }
            Ok(Err(failed)) => return Err(failed.into()),
            // Don't print a second check's diagnostics after showing part of the first.
            Err(err) if output.started() => return Err(err.into()),
            Err(err) => eprintln!("semguard: server: {err}; checking in this process"),
        }
    }
    let report = check_here(root, cache, Some(&|found| output.diagnostics(found)))?;
    output.finish(&report, None)?;
    Ok(exit_code(report.passed()))
}

fn check_json(root: &Path, cache: &CacheMode, place: &Place<'_>) -> Result<ExitCode> {
    if let Place::Server(home) = place {
        match server::check::<CheckedJson>(home, root) {
            Ok(Ok(checked)) => return Ok(exit_code(print_served(&checked)?)),
            Ok(Err(failed)) => return Err(failed.into()),
            Err(err) => eprintln!("semguard: server: {err}; checking in this process"),
        }
    }
    let report = check_here(root, cache, None)?;
    // Written whole: stdout's own buffer would write a large report a KiB at a time.
    let mut out = Vec::new();
    semguard_check::json::write(&mut out, &report, None)?;
    std::io::stdout().lock().write_all(&out)?;
    Ok(exit_code(report.passed()))
}

fn served(checked: &Checked) -> render::Served {
    render::Served {
        answer: checked.answer,
        waited: checked.waited,
        took: checked.took,
    }
}

/// What `semguard check` exits with: 1 if the report has errors.
fn exit_code(passed: bool) -> ExitCode {
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Prints a report the server serialized as `--format json` prints it, without reading it
/// back first; whether it passed.
fn print_served(checked: &CheckedJson) -> Result<bool> {
    let served = semguard_check::json::Served {
        answer: checked.answer.as_str(),
        waited: checked.waited,
        took: checked.took,
    };
    // Written whole, as `check` writes a report.
    let mut out = Vec::with_capacity(checked.report.get().len() + 128);
    semguard_check::json::write_served(&mut out, &checked.report, &served)?;
    std::io::stdout().lock().write_all(&out)?;
    Ok(checked.passed)
}

/// A check's report, and how the server answered if it did.
fn checked(
    root: &Path,
    cache: &CacheMode,
    place: &Place<'_>,
) -> Result<(semguard_check::Report, Option<render::Served>)> {
    Ok(match place {
        Place::Server(home) => match server::check::<Checked>(home, root) {
            Ok(Ok(checked)) => {
                let served = served(&checked);
                (checked.report, Some(served))
            }
            Ok(Err(failed)) => return Err(failed.into()),
            Err(err) => {
                eprintln!("semguard: server: {err}; checking in this process");
                (check_here(root, cache, None)?, None)
            }
        },
        Place::Here => (check_here(root, cache, None)?, None),
    })
}

/// `semguard hook`: what it can't do is printed for the person and exits 1, never 2, which
/// Claude Code reads as "don't stop".
fn hook_command(agent: hook::Agent, cache: &CacheMode) -> ExitCode {
    let failed = |message: &str| {
        eprintln!("semguard hook: {message}");
        ExitCode::FAILURE
    };
    let Some(home) = Home::from_env() else {
        return failed("no semguard home: set SEMGUARD_HOME, or HOME");
    };
    let mut input = String::new();
    if let Err(err) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input) {
        return failed(&format!("reading the hook's input: {err}"));
    }
    let check = |root: &Path| {
        checked(root, cache, &Place::for_root(root, cache))
            .map(|(report, _)| report)
            .map_err(|err| err.to_string())
    };
    match hook::answer(agent, &home, &input, &check) {
        Ok(Some(answer)) => {
            println!("{answer}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(message) => failed(&message),
    }
}

fn check_here(
    root: &Path,
    cache: &CacheMode,
    emit: Option<&OnViolations<'_>>,
) -> Result<semguard_check::Report> {
    let inputs = Inputs::new();
    let project = Project::open(root, &inputs)?;
    Ok(project.check_with(cache, &inputs, emit)?)
}

fn baseline(root: &Path, cache: &CacheMode) -> Result<ExitCode> {
    let inputs = Inputs::new();
    let project = Project::open(root, &inputs)?;
    let analysis = project.analyze(cache, &inputs)?;
    let report = project.evaluate(&analysis, &inputs)?;
    let baseline = semguard_check::Baseline::of(&report.violations);
    let path = root.join(&project.config.baseline);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, baseline.to_json())?;
    let relative = path.strip_prefix(root).unwrap_or(&path);
    println!(
        "{} accepted in {}.",
        render::plural(baseline.len(), "violation", "violations"),
        relative.display()
    );
    Ok(ExitCode::SUCCESS)
}

fn query_command(root: &Path, cache: &CacheMode, query: &str, format: Format) -> Result<ExitCode> {
    let answers = query_answers(root, cache, query)?;
    Ok(print_answers(&answers, format))
}

/// The answers to `query` (queries, or a whole rule: its facts and rules, then queries)
/// over the project's facts.
fn query_answers(root: &Path, cache: &CacheMode, query: &str) -> Result<Vec<Answer>> {
    let inputs = Inputs::new();
    let project = Project::open(root, &inputs)?;
    let rule = parse(
        "query",
        Path::new("<query>"),
        query,
        Severity::Deny,
        &Relations::known(),
        &project.library,
    )?;
    if let Scope::File(_) = rule.scope {
        return Ok(project.query_files(&rule, cache, &inputs)?);
    }
    let analysis = project.analyze_for(cache, &inputs, &[&rule])?;
    let mut store = Store::new(&analysis.facts, &[&rule]);
    store.evaluate_library(&project.library, &[&rule])?;
    Ok(store.answers(&rule)?)
}

/// An answer to a query: each variable and its value.
type Answer = Vec<(String, semguard_check::Binding)>;

/// Adds to `out` each of `facts` whose relation is `wanted`, a line each.
fn render_facts(facts: &semguard_graph::FactSet, wanted: &dyn Fn(&str) -> bool, out: &mut String) {
    for (relation, tuples) in facts.relations() {
        if !wanted(relation) {
            continue;
        }
        for tuple in tuples {
            out.push_str(&render::fact(relation, tuple));
            out.push('\n');
        }
    }
}

fn print_answers(answers: &[Answer], format: Format) -> ExitCode {
    match format {
        Format::Human => print!("{}", render::answers(answers)),
        Format::Json => println!("{}", render::answers_json(answers)),
    }
    ExitCode::SUCCESS
}

fn facts(
    root: &Path,
    cache: &CacheMode,
    relations: &[String],
    files: &[String],
) -> Result<ExitCode> {
    print!("{}", facts_text(root, cache, relations, files)?);
    Ok(ExitCode::SUCCESS)
}

/// The facts rules see, a line each: every relation's, or those `relations` names; of
/// `files` only, with their syntax, if any are named.
fn facts_text(
    root: &Path,
    cache: &CacheMode,
    relations: &[String],
    files: &[String],
) -> Result<String> {
    let inputs = Inputs::new();
    let project = Project::open(root, &inputs)?;
    let wanted = |relation: &str| relations.is_empty() || relations.iter().any(|w| w == relation);
    let mut out = String::new();
    if !files.is_empty() {
        for file in files {
            render_facts(&project.file_facts(file, &inputs)?, &wanted, &mut out);
        }
        return Ok(out);
    }
    if let Some(syntax) = relations
        .iter()
        .find(|r| semguard_check::rules::is_syntax(r))
    {
        return Err(format!(
            "`{syntax}` is a file's syntax, which isn't kept: name the files with --file"
        )
        .into());
    }
    let analysis = project.analyze_all(cache, &inputs)?;
    render_facts(&analysis.facts, &wanted, &mut out);
    Ok(out)
}

fn packs(root: &Path) -> Result<ExitCode> {
    print!("{}", packs_text(root)?);
    Ok(ExitCode::SUCCESS)
}

/// Every pack semguard ships, a line each: whether the project has it on, its name, how many
/// rules it has, and what it's for.
fn packs_text(root: &Path) -> Result<String> {
    let inputs = Inputs::new();
    let config = semguard_check::config::Config::load(root, &inputs)?;
    let packs = semguard_check::packs::all();
    let width = packs.iter().map(|pack| pack.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for pack in packs {
        let on = if config.packs.iter().any(|name| name == pack.name) {
            "on"
        } else {
            "-"
        };
        let _ = writeln!(
            out,
            "{on:<3} {:<width$} {:>3} rules  {}",
            pack.name,
            pack.rules.len(),
            pack.manifest.summary
        );
    }
    Ok(out)
}

fn rules(root: &Path) -> Result<ExitCode> {
    print!("{}", rules_text(root)?);
    Ok(ExitCode::SUCCESS)
}

/// The project's rules, a line each: what each does to a check, its name, and its summary.
fn rules_text(root: &Path) -> Result<String> {
    let inputs = Inputs::new();
    let project = Project::open(root, &inputs)?;
    let width = project
        .rules
        .iter()
        .map(|rule| rule.name.len())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for rule in &project.rules {
        let _ = writeln!(
            out,
            "{:<8} {:<width$} {}",
            rule.severity.as_str(),
            rule.name,
            rule.summary
        );
    }
    Ok(out)
}
