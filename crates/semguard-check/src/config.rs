//! `semguard.toml`: parsed once, at the boundary, into a [`Config`] the rest can trust.

use crate::grammars::{Grammar, Grammars};
use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};
use rustc_hash::FxHashMap;
use semguard_cache::walk::IgnoreFiles;
use semguard_cache::{Inputs, Kind};
use serde::{Deserialize, Serialize};

use crate::severity::Severity;

/// Whether suppression comments may ignore a rule, and whether they need a reason.
///
/// A rule opts into `reason` or `never` via `% semguard-ignore:` in its leading comment,
/// or a project sets a default in `semguard.toml` (`rules.inline_ignore` / `[rules.ignore]`).
/// Rules allow suppression unless their authors or project configuration choose otherwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IgnorePolicy {
    /// Any inline `semguard: -<rule>` comment suppresses this rule.
    #[default]
    Allow,
    /// Inline `semguard: -<rule>` comments must include a non-empty reason.
    RequireReason,
    /// Inline `semguard: -<rule>` and `semguard-file: -<rule>` comments cannot suppress this rule.
    Never,
}

/// The configuration file's name, at the project root.
pub const FILE: &str = "semguard.toml";

/// The rules' directory when `semguard.toml` doesn't say.
pub const DEFAULT_RULES_DIR: &str = ".semguard/rules";

/// The library's directory when `semguard.toml` doesn't say.
pub const DEFAULT_LIB_DIR: &str = ".semguard/lib";

/// The baseline file when `semguard.toml` doesn't say.
pub const DEFAULT_BASELINE: &str = ".semguard/baseline.json";

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("reading {path}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("{path}: `files.exclude` has an invalid glob `{glob}`: {source}")]
    Glob {
        path: PathBuf,
        glob: String,
        source: globset::Error,
    },
    #[error(
        "{path}: rule `{rule}` is in more than one of `rules.deny`, `rules.warn` and `rules.off`"
    )]
    Conflict { path: PathBuf, rule: String },
    #[error("{path}: semguard has no pack `{pack}` (it has {known})")]
    UnknownPack {
        path: PathBuf,
        pack: String,
        known: String,
    },
    #[error(
        "{path}: invalid ignore policy `{value}` for `{field}` (expected `allow`, `reason`, or `never`)"
    )]
    InvalidIgnorePolicy {
        path: PathBuf,
        field: String,
        value: String,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    project: RawProject,
    #[serde(default)]
    files: RawFiles,
    #[serde(default)]
    rules: RawRules,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProject {
    id: Option<String>,
    languages: Option<Vec<Language>>,
}

/// A language semguard reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Rust,
    TypeScript,
    Swift,
    #[serde(rename = "csharp", alias = "c#")]
    CSharp,
    Python,
    /// A language read with its tree-sitter grammar: `go`.
    #[serde(untagged)]
    Grammar(Grammar),
}

/// The languages semguard reads in a project: those `project.languages` names, else those
/// the root's manifests say it has (`Cargo.toml` for Rust, `package.json` or
/// `tsconfig.json` for TypeScript and JavaScript, `Package.swift` or an Xcode project
/// for Swift, a `.sln`, `.slnx`, `.csproj` or `Directory.Build.props` for C#, a
/// `pyproject.toml`, `setup.py`, `setup.cfg` or `requirements.txt` for Python).
// A set of languages: each is read or not.
#[expect(
    clippy::struct_excessive_bools,
    reason = "one switch per language semguard reads"
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Languages {
    pub rust: bool,
    pub typescript: bool,
    pub swift: bool,
    pub csharp: bool,
    pub python: bool,
    /// Those read with their tree-sitter grammars.
    pub grammars: Grammars,
}

impl Languages {
    fn of(languages: &[Language]) -> Self {
        Self {
            rust: languages.contains(&Language::Rust),
            typescript: languages.contains(&Language::TypeScript),
            swift: languages.contains(&Language::Swift),
            csharp: languages.contains(&Language::CSharp),
            python: languages.contains(&Language::Python),
            grammars: languages
                .iter()
                .filter_map(|language| match language {
                    Language::Grammar(grammar) => Some(*grammar),
                    _ => None,
                })
                .collect(),
        }
    }

    /// Every language this build can read.
    #[must_use]
    pub fn all() -> Self {
        Self {
            rust: true,
            typescript: true,
            swift: true,
            csharp: true,
            python: true,
            grammars: Grammar::ALL.iter().copied().collect(),
        }
    }

    /// Whether no language is enabled.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.rust
            && !self.typescript
            && !self.swift
            && !self.csharp
            && !self.python
            && self.grammars.iter().next().is_none()
    }

    fn merge(&mut self, other: Self) {
        self.rust |= other.rust;
        self.typescript |= other.typescript;
        self.swift |= other.swift;
        self.csharp |= other.csharp;
        self.python |= other.python;
        for grammar in other.grammars.iter() {
            self.grammars.insert(grammar);
        }
    }

    /// Languages inferred from manifests at `root`.
    #[must_use]
    pub fn detect(root: &Path, inputs: &Inputs) -> Self {
        Self::detect_dir(root, inputs)
    }

    /// Languages inferred from manifests at `root` and in subdirectories up to depth 3,
    /// honoring `.gitignore` and skipping dependency/build directories. Used by
    /// `semguard init` so polyglot monorepos with no root manifest still detect their
    /// language packs.
    #[must_use]
    pub fn detect_nested(root: &Path, inputs: &Inputs) -> Self {
        const MAX_DEPTH: usize = 3;
        const SKIPPED: &[&str] = &[
            "node_modules",
            "target",
            "dist",
            "build",
            "venv",
            ".venv",
            ".next",
            "__pycache__",
            "vendor",
        ];
        let ignores = IgnoreFiles::new(root, inputs);
        let mut found = Self::default();
        let mut stack: Vec<(PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
        while let Some((dir, rel, depth)) = stack.pop() {
            found.merge(Self::detect_dir(&dir, inputs));
            if depth >= MAX_DEPTH {
                continue;
            }
            let Ok(entries) = inputs.entries(&dir) else {
                continue;
            };
            for (path, kind) in entries.iter() {
                if *kind != Kind::Dir {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.starts_with('.') || SKIPPED.contains(&name) {
                    continue;
                }
                let child_rel = if rel.is_empty() {
                    name.to_owned()
                } else {
                    format!("{rel}/{name}")
                };
                if ignores.excludes(&child_rel, Kind::Dir) {
                    continue;
                }
                stack.push((path.clone(), child_rel, depth + 1));
            }
        }
        found
    }

    fn detect_dir(dir: &Path, inputs: &Inputs) -> Self {
        let entries = inputs.entries(dir).unwrap_or_default();
        let has = |name: &str, extensions: &[&str]| {
            entries.iter().any(|(path, _)| {
                path.file_name().is_some_and(|file| file == name)
                    || path.extension().is_some_and(|extension| {
                        extensions.iter().any(|e| extension.eq_ignore_ascii_case(e))
                    })
            })
        };
        let has_ext = |ext: &str| {
            entries.iter().any(|(path, _)| {
                path.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            })
        };
        let has_manifest = |name: &str| {
            name.strip_prefix("*.")
                .map_or_else(|| inputs.is_file(&dir.join(name)), has_ext)
        };
        Self {
            rust: inputs.is_file(&dir.join("Cargo.toml")),
            typescript: inputs.is_file(&dir.join("package.json"))
                || inputs.is_file(&dir.join("tsconfig.json")),
            swift: has("Package.swift", &["xcodeproj", "xcworkspace"]),
            csharp: has("Directory.Build.props", &["sln", "slnx", "csproj"]),
            python: [
                "pyproject.toml",
                "setup.py",
                "setup.cfg",
                "requirements.txt",
            ]
            .iter()
            .any(|name| inputs.is_file(&dir.join(name))),
            grammars: Grammar::ALL
                .iter()
                .copied()
                .filter(|grammar| grammar.manifests().iter().any(|name| has_manifest(name)))
                .collect(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFiles {
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    include: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRules {
    dir: Option<String>,
    lib: Option<String>,
    baseline: Option<String>,
    #[serde(default)]
    packs: Vec<String>,
    #[serde(default)]
    deny: Vec<String>,
    #[serde(default)]
    warn: Vec<String>,
    #[serde(default)]
    off: Vec<String>,
    inline_ignore: Option<String>,
    #[serde(default)]
    ignore: FxHashMap<String, String>,
}

/// A project's configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// The cache's project id, if the project names one.
    pub project_id: Option<String>,
    pub languages: Languages,
    /// The rules' directory, relative to the project root.
    pub rules_dir: PathBuf,
    /// The library's directory, relative to the project root.
    pub lib_dir: PathBuf,
    /// The baseline file, relative to the project root.
    pub baseline: PathBuf,
    /// The packs of rules semguard ships that the project turns on (RFD0010).
    pub packs: Vec<String>,
    /// The severities `semguard.toml` gives, by rule name.
    pub severities: FxHashMap<String, Severity>,
    /// Project-wide inline suppression policy floor (`allow`, `reason`, or `never`).
    pub inline_ignore: IgnorePolicy,
    /// Explicit per-rule inline suppression policy overrides from `[rules.ignore]`.
    pub ignore_overrides: FxHashMap<String, IgnorePolicy>,
    exclude: GlobSet,
    exclude_globs: Vec<String>,
    include: GlobSet,
    include_dirs: GlobSet,
    include_globs: Vec<String>,
}

impl Config {
    /// The configuration of the project at `root`: its `semguard.toml`, or when none exists
    /// (and no custom `.semguard/rules` or `.semguard/lib` directory exists), every built-in
    /// pack across every language this build reads.
    ///
    /// # Errors
    /// If `semguard.toml` can't be read, isn't valid, has an invalid glob, or puts a rule both
    /// in `warn` and `off`.
    pub fn load(root: &Path, inputs: &Inputs) -> Result<Self, ConfigError> {
        let path = root.join(FILE);
        match inputs.read_to_string(&path) {
            Ok(text) => {
                let raw =
                    toml::from_str::<RawConfig>(&text).map_err(|source| ConfigError::Parse {
                        path: path.clone(),
                        source: Box::new(source),
                    })?;
                Self::from_raw(raw, &path, || Languages::detect(root, inputs))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let has_custom = inputs.is_dir(&root.join(DEFAULT_RULES_DIR))
                    || inputs.is_dir(&root.join(DEFAULT_LIB_DIR));
                if has_custom {
                    Self::from_raw(RawConfig::default(), &path, || {
                        Languages::detect(root, inputs)
                    })
                } else {
                    let mut raw = RawConfig::default();
                    raw.rules.packs = crate::packs::all()
                        .iter()
                        .filter(|pack| pack.manifest.languages.iter().all(|lang| is_built(lang)))
                        .map(|pack| pack.name.to_owned())
                        .collect();
                    Self::from_raw(raw, &path, Languages::all)
                }
            }
            Err(source) => Err(ConfigError::Read { path, source }),
        }
    }

    fn from_raw(
        raw: RawConfig,
        path: &Path,
        detect: impl FnOnce() -> Languages,
    ) -> Result<Self, ConfigError> {
        let mut languages = raw
            .project
            .languages
            .as_deref()
            .map_or_else(detect, Languages::of);
        if raw.project.languages.is_none() {
            add_pack_languages(&mut languages, &raw.rules.packs);
        }
        let exclude = build_globset(&raw.files.exclude, path)?;
        let include = build_globset(&raw.files.include, path)?;
        let include_dirs = build_dir_globset(&raw.files.include, path)?;

        let mut severities = FxHashMap::default();
        let given = [
            (raw.rules.deny, Severity::Deny),
            (raw.rules.warn, Severity::Warn),
            (raw.rules.off, Severity::Off),
        ];
        for (rules, severity) in given {
            for rule in rules {
                if severities.insert(rule.clone(), severity).is_some() {
                    return Err(ConfigError::Conflict {
                        path: path.to_path_buf(),
                        rule,
                    });
                }
            }
        }
        if let Some(pack) = raw
            .rules
            .packs
            .iter()
            .find(|pack| crate::packs::find(pack).is_none())
        {
            let known: Vec<&str> = crate::packs::all().iter().map(|p| p.name).collect();
            return Err(ConfigError::UnknownPack {
                path: path.to_path_buf(),
                pack: pack.clone(),
                known: known.join(", "),
            });
        }
        let inline_ignore = match raw.rules.inline_ignore.as_deref() {
            Some(value) => parse_config_ignore_policy(path, "rules.inline_ignore", value)?,
            None => IgnorePolicy::Allow,
        };
        let mut ignore_overrides = FxHashMap::default();
        for (rule, value) in raw.rules.ignore {
            let policy = parse_config_ignore_policy(path, &format!("rules.ignore.{rule}"), &value)?;
            ignore_overrides.insert(rule, policy);
        }
        Ok(Self {
            project_id: raw.project.id,
            languages,
            rules_dir: PathBuf::from(raw.rules.dir.as_deref().unwrap_or(DEFAULT_RULES_DIR)),
            lib_dir: PathBuf::from(raw.rules.lib.as_deref().unwrap_or(DEFAULT_LIB_DIR)),
            baseline: PathBuf::from(raw.rules.baseline.as_deref().unwrap_or(DEFAULT_BASELINE)),
            packs: raw.rules.packs,
            severities,
            inline_ignore,
            ignore_overrides,
            exclude,
            exclude_globs: raw.files.exclude,
            include,
            include_dirs,
            include_globs: raw.files.include,
        })
    }

    /// Whether the file or manifest at `path`, relative to the project root, is excluded.
    #[must_use]
    pub fn excludes(&self, path: &str) -> bool {
        self.exclude.is_match(path)
    }

    /// Whether a hidden file or directory at `path` (relative to root) is opted into via
    /// `files.include`. `.git` is never included.
    #[must_use]
    pub fn allows_hidden(&self, path: &str, is_dir: bool) -> bool {
        if self.include_globs.is_empty() || path == ".git" || path.starts_with(".git/") {
            return false;
        }
        if is_dir {
            self.include.is_match(path) || self.include_dirs.is_match(path)
        } else {
            self.include.is_match(path)
        }
    }

    /// The `files.exclude` globs, as written.
    #[must_use]
    pub fn exclude_globs(&self) -> &[String] {
        &self.exclude_globs
    }

    /// The `files.include` globs, as written.
    #[must_use]
    pub fn include_globs(&self) -> &[String] {
        &self.include_globs
    }

    /// A rule's severity: `semguard.toml`'s, else an error.
    #[must_use]
    pub fn severity(&self, rule: &str) -> Severity {
        self.given(rule).unwrap_or(Severity::Deny)
    }

    /// The severity `semguard.toml` gives a rule, if it names it.
    #[must_use]
    pub fn given(&self, rule: &str) -> Option<Severity> {
        self.severities.get(rule).copied()
    }

    /// Effective inline suppression policy for `rule` given its own header policy:
    /// an explicit `[rules.ignore]` override wins; otherwise the stricter of the rule's
    /// header and `rules.inline_ignore`.
    #[must_use]
    pub fn ignore_policy(&self, rule: &str, rule_header: IgnorePolicy) -> IgnorePolicy {
        if let Some(&override_policy) = self.ignore_overrides.get(rule) {
            override_policy
        } else {
            rule_header.max(self.inline_ignore)
        }
    }
}

fn parse_config_ignore_policy(
    path: &Path,
    field: &str,
    value: &str,
) -> Result<IgnorePolicy, ConfigError> {
    match value.trim() {
        "allow" => Ok(IgnorePolicy::Allow),
        "reason" | "require-reason" => Ok(IgnorePolicy::RequireReason),
        "never" | "forbid" => Ok(IgnorePolicy::Never),
        other => Err(ConfigError::InvalidIgnorePolicy {
            path: path.to_path_buf(),
            field: field.to_owned(),
            value: other.to_owned(),
        }),
    }
}

fn build_globset(globs: &[String], path: &Path) -> Result<GlobSet, ConfigError> {
    let mut builder = GlobSetBuilder::new();
    for glob in globs {
        let parsed = Glob::new(glob).map_err(|source| ConfigError::Glob {
            path: path.to_path_buf(),
            glob: glob.clone(),
            source,
        })?;
        builder.add(parsed);
    }
    builder.build().map_err(|source| ConfigError::Glob {
        path: path.to_path_buf(),
        glob: globs.join(", "),
        source,
    })
}

/// Builds a [`GlobSet`] matching every ancestor directory prefix of `globs` (skipping a
/// bare `**` prefix so non-matching hidden directories aren't entered indiscriminately).
fn build_dir_globset(globs: &[String], path: &Path) -> Result<GlobSet, ConfigError> {
    let mut builder = GlobSetBuilder::new();
    for glob in globs {
        let trimmed = glob.trim_end_matches('/');
        let mut prefix = String::new();
        for part in trimmed.split('/') {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            if prefix == "**" {
                continue;
            }
            if let Ok(parsed) = Glob::new(&prefix) {
                builder.add(parsed);
            }
        }
    }
    builder.build().map_err(|source| ConfigError::Glob {
        path: path.to_path_buf(),
        glob: globs.join(", "),
        source,
    })
}

fn is_built(language: &str) -> bool {
    matches!(
        language,
        "rust" | "typescript" | "swift" | "csharp" | "python"
    ) || Grammar::of_id(language).is_some()
}

fn add_pack_languages(languages: &mut Languages, packs: &[String]) {
    let ids = packs
        .iter()
        .filter_map(|name| crate::packs::find(name))
        .flat_map(|pack| pack.manifest.languages.iter().copied());
    for id in ids {
        match id {
            "rust" => languages.rust = true,
            "typescript" => languages.typescript = true,
            "swift" => languages.swift = true,
            "csharp" => languages.csharp = true,
            "python" => languages.python = true,
            other => {
                if let Some(grammar) = Grammar::of_id(other) {
                    languages.grammars.insert(grammar);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|source| ConfigError::Parse {
            path: FILE.into(),
            source: Box::new(source),
        })?;
        Config::from_raw(raw, Path::new(FILE), Languages::default)
    }

    #[test]
    fn languages_are_named_or_detected() {
        let config = parse("[project]\nlanguages = [\"typescript\"]\n").unwrap();
        assert_eq!(
            config.languages,
            Languages {
                typescript: true,
                ..Languages::default()
            }
        );
        let config = parse("[project]\nlanguages = [\"swift\", \"csharp\"]\n").unwrap();
        assert_eq!(
            config.languages,
            Languages {
                swift: true,
                csharp: true,
                ..Languages::default()
            }
        );
        assert_eq!(parse("").unwrap().languages, Languages::default());
        assert!(matches!(
            parse("[project]\nlanguages = [\"cobol\"]\n"),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn everything_has_a_default() {
        let config = parse("").unwrap();
        assert_eq!(config.rules_dir, PathBuf::from(".semguard/rules"));
        assert_eq!(config.project_id, None);
        assert_eq!(config.severity("anything"), Severity::Deny);
        assert!(!config.excludes("src/lib.rs"));
    }

    #[test]
    fn excludes_and_severities_are_read() {
        let config = parse(
            "[project]\nid = \"semguard\"\n[files]\nexclude = [\"**/fixtures/**\"]\n[rules]\ndir = \"rules\"\nwarn = [\"smell\"]\noff = [\"noise\"]\n",
        )
        .unwrap();
        assert_eq!(config.project_id.as_deref(), Some("semguard"));
        assert!(config.excludes("crates/x/tests/fixtures/a/Cargo.toml"));
        assert!(!config.excludes("crates/x/src/lib.rs"));
        assert_eq!(config.severity("smell"), Severity::Warn);
        assert_eq!(config.severity("noise"), Severity::Off);
        assert_eq!(config.rules_dir, PathBuf::from("rules"));
    }

    #[test]
    fn unknown_keys_and_conflicts_are_errors() {
        assert!(matches!(
            parse("[rules]\nwarning = []\n"),
            Err(ConfigError::Parse { .. })
        ));
        assert!(matches!(
            parse("[rules]\nwarn = [\"a\"]\noff = [\"a\"]\n"),
            Err(ConfigError::Conflict { .. })
        ));
        assert!(matches!(
            parse("[files]\nexclude = [\"a[\"]\n"),
            Err(ConfigError::Glob { .. })
        ));
    }
}
