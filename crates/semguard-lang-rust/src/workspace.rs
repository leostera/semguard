//! A Cargo workspace: its packages, their targets (each a crate) and their dependencies,
//! read from the manifests and Cargo's conventions, without running Cargo.

use std::path::{Component, Path, PathBuf};

use semguard_cache::{Inputs, Kind};

use toml::Table;

/// A manifest semguard couldn't read.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error("reading {path}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parsing {path}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("{path} has a package without a name")]
    Unnamed { path: PathBuf },
}

/// The packages of the workspace rooted at a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub packages: Vec<Package>,
}

/// One package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// The directory of its manifest, absolute.
    pub dir: PathBuf,
    pub targets: Vec<Target>,
    pub dependencies: Vec<Dependency>,
}

/// A package's target: one crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: TargetKind,
    /// The crate's name, as code names it (`-` replaced by `_`).
    pub name: String,
    /// Its root file, absolute.
    pub root: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetKind {
    Lib,
    Bin,
    Test,
    Example,
    Bench,
    Build,
}

impl TargetKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lib => "lib",
            Self::Bin => "bin",
            Self::Test => "test",
            Self::Example => "example",
            Self::Bench => "bench",
            Self::Build => "build",
        }
    }
}

/// A dependency, as its dependents' code names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// The extern crate name (`-` replaced by `_`), after any rename.
    pub name: String,
    /// The package it is.
    pub package: String,
    pub kind: DependencyKind,
    pub source: DependencySource,
}

/// Which table a dependency is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DependencyKind {
    Normal,
    Dev,
    Build,
}

impl DependencyKind {
    const TABLES: [(&str, Self); 3] = [
        ("dependencies", Self::Normal),
        ("dev-dependencies", Self::Dev),
        ("build-dependencies", Self::Build),
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Dev => "dev",
            Self::Build => "build",
        }
    }
}

/// Where a dependency comes from, after `workspace = true` is looked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DependencySource {
    Registry,
    Path,
    Git,
}

impl DependencySource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Registry => "registry",
            Self::Path => "path",
            Self::Git => "git",
        }
    }

    fn of(value: &toml::Value) -> Self {
        let has = |key: &str| {
            value
                .as_table()
                .is_some_and(|table| table.contains_key(key))
        };
        if has("path") {
            Self::Path
        } else if has("git") {
            Self::Git
        } else {
            Self::Registry
        }
    }
}

impl Workspace {
    /// The workspace at `root`: its `Cargo.toml`'s members (globs expanded) and its own
    /// package, if any. Members whose manifest is `excluded` (given its path relative to
    /// `root`, `crates/fixture/Cargo.toml`) are left out. A directory without a `Cargo.toml`
    /// is an empty workspace.
    ///
    /// # Errors
    /// If a manifest can't be read or parsed.
    pub fn discover(
        root: &Path,
        excluded: &dyn Fn(&str) -> bool,
        inputs: &Inputs,
    ) -> Result<Self, WorkspaceError> {
        let ignores = semguard_cache::walk::IgnoreFiles::new(root, inputs);
        let skip = |path: &Path, kind| {
            semguard_cache::walk::relative(root, path)
                .is_some_and(|rel| excluded(&rel) || ignores.excludes(&rel, kind))
        };
        let manifest_path = root.join("Cargo.toml");
        if skip(&manifest_path, Kind::File) || !inputs.is_file(&manifest_path) {
            return Ok(Self {
                packages: Vec::new(),
            });
        }
        let manifest = read_manifest(&manifest_path, inputs)?;
        let inherited = manifest
            .get("workspace")
            .and_then(|workspace| workspace.get("dependencies"))
            .and_then(toml::Value::as_table)
            .cloned()
            .unwrap_or_default();
        let mut dirs = Vec::new();
        if manifest.contains_key("package") {
            dirs.push(root.to_path_buf());
        }
        if let Some(workspace) = manifest.get("workspace").and_then(toml::Value::as_table) {
            dirs.extend(members(root, workspace, inputs, &|dir| {
                skip(dir, Kind::Dir)
            }));
        }
        dirs.sort();
        dirs.dedup();

        let mut packages = Vec::new();
        for dir in dirs {
            let path = dir.join("Cargo.toml");
            if dir != root && (skip(&path, Kind::File) || !inputs.is_file(&path)) {
                continue;
            }
            let manifest = if dir == root {
                manifest.clone()
            } else {
                read_manifest(&path, inputs)?
            };
            packages.push(Package::from_manifest(
                &dir, &path, &manifest, &inherited, inputs, &skip,
            )?);
        }
        Ok(Self { packages })
    }
}

fn read_manifest(path: &Path, inputs: &Inputs) -> Result<Table, WorkspaceError> {
    let text = inputs
        .read_to_string(path)
        .map_err(|source| WorkspaceError::Read {
            path: path.to_path_buf(),
            source,
        })?;
    text.parse::<Table>()
        .map_err(|source| WorkspaceError::Parse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })
}

/// The member directories of a `[workspace]`: its `members` globs, minus its `exclude`.
fn members(
    root: &Path,
    workspace: &Table,
    inputs: &Inputs,
    skip: &dyn Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let strings = |key: &str| -> Vec<String> {
        workspace
            .get(key)
            .and_then(toml::Value::as_array)
            .map_or_default(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
    };
    let exclude: Vec<PathBuf> = strings("exclude")
        .iter()
        .map(|path| root.join(path))
        .collect();
    let mut dirs = Vec::new();
    for pattern in strings("members") {
        for dir in expand(root, inputs, Path::new(&pattern), skip) {
            if !exclude.iter().any(|ex| dir.starts_with(ex)) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

/// The directories a `members` pattern matches: a path whose components may be globs, and
/// `**` for any depth. Read through `inputs`, so a directory added that it matches is a
/// change.
fn expand(
    root: &Path,
    inputs: &Inputs,
    pattern: &Path,
    skip: &dyn Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut dirs = vec![root.to_path_buf()];
    for component in pattern.components() {
        let Component::Normal(part) = component else {
            for dir in &mut dirs {
                dir.push(component);
            }
            continue;
        };
        let part = part.to_string_lossy();
        if part == "**" {
            dirs = dirs
                .into_iter()
                .flat_map(|dir| descendants(inputs, dir, skip))
                .collect();
        } else if part.contains(['*', '?', '[']) {
            let Ok(glob) = glob::Pattern::new(&part) else {
                return Vec::new();
            };
            dirs = dirs
                .iter()
                .flat_map(|dir| inputs.read_dir(dir).unwrap_or_default())
                .filter(|entry| {
                    entry
                        .file_name()
                        .is_some_and(|name| glob.matches(&name.to_string_lossy()))
                        && inputs.is_dir(entry)
                })
                .collect();
        } else {
            for dir in &mut dirs {
                dir.push(&*part);
            }
        }
        dirs.retain(|dir| !skip(dir));
    }
    dirs
}

/// `dir` and every directory under it.
fn descendants(inputs: &Inputs, dir: PathBuf, skip: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut found = vec![dir];
    let mut next = 0;
    while next < found.len() {
        if let Ok(entries) = inputs.entries(&found[next]) {
            found.extend(
                entries
                    .iter()
                    .filter(|(path, kind)| *kind == Kind::Dir && !skip(path))
                    .map(|(path, _)| path.clone()),
            );
        }
        next += 1;
    }
    found
}

impl Package {
    fn from_manifest(
        dir: &Path,
        path: &Path,
        manifest: &Table,
        inherited: &Table,
        inputs: &Inputs,
        skip: &dyn Fn(&Path, Kind) -> bool,
    ) -> Result<Self, WorkspaceError> {
        let package = manifest.get("package").and_then(toml::Value::as_table);
        let name = package
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str)
            .ok_or_else(|| WorkspaceError::Unnamed {
                path: path.to_path_buf(),
            })?
            .to_owned();
        Ok(Self {
            targets: targets(dir, &name, manifest, inputs, skip),
            dependencies: dependencies(manifest, inherited),
            dir: dir.to_path_buf(),
            name,
        })
    }
}

fn crate_name(name: &str) -> String {
    name.replace('-', "_")
}

/// A package's targets: those its manifest lists, then those Cargo finds by convention.
/// A root file listed twice is one target, the first.
fn targets(
    dir: &Path,
    package: &str,
    manifest: &Table,
    inputs: &Inputs,
    skip: &dyn Fn(&Path, Kind) -> bool,
) -> Vec<Target> {
    let mut targets: Vec<Target> = Vec::new();
    let mut add = |kind, name: &str, root: PathBuf| {
        if !targets.iter().any(|target| target.root == root)
            && !skip(&root, Kind::File)
            && inputs.is_file(&root)
        {
            targets.push(Target {
                kind,
                name: crate_name(name),
                root,
            });
        }
    };

    let lib = manifest.get("lib").and_then(toml::Value::as_table);
    let lib_name = lib
        .and_then(|lib| lib.get("name"))
        .and_then(toml::Value::as_str)
        .unwrap_or(package);
    let lib_path = lib
        .and_then(|lib| lib.get("path"))
        .and_then(toml::Value::as_str)
        .unwrap_or("src/lib.rs");
    add(TargetKind::Lib, lib_name, dir.join(lib_path));

    for (key, kind, dir_name) in [
        ("bin", TargetKind::Bin, "src/bin"),
        ("test", TargetKind::Test, "tests"),
        ("example", TargetKind::Example, "examples"),
        ("bench", TargetKind::Bench, "benches"),
    ] {
        for entry in manifest
            .get(key)
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(entry) = entry.as_table() else {
                continue;
            };
            let Some(name) = entry.get("name").and_then(toml::Value::as_str) else {
                continue;
            };
            let path = entry
                .get("path")
                .and_then(toml::Value::as_str)
                .map_or_else(|| format!("{dir_name}/{name}.rs"), str::to_owned);
            add(kind, name, dir.join(path));
        }
        if kind == TargetKind::Bin {
            add(kind, package, dir.join("src/main.rs"));
        }
        let directory = dir.join(dir_name);
        if skip(&directory, Kind::Dir) {
            continue;
        }
        for (name, root) in conventional(&directory, inputs) {
            add(kind, &name, root);
        }
    }

    match manifest
        .get("package")
        .and_then(toml::Value::as_table)
        .and_then(|pkg| pkg.get("build"))
    {
        Some(toml::Value::Boolean(false)) => {}
        Some(toml::Value::String(custom)) => {
            add(TargetKind::Build, package, dir.join(custom));
        }
        None | Some(toml::Value::Boolean(true)) => {
            add(TargetKind::Build, package, dir.join("build.rs"));
        }
        _ => {}
    }

    targets
}

/// Cargo's candidate target paths in `dir`. The caller checks exclusions before
/// probing a candidate, so even a missing `main.rs` under an ignored dir is not an input.
fn conventional(dir: &Path, inputs: &Inputs) -> Vec<(String, PathBuf)> {
    let Ok(entries) = inputs.read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = entries
        .into_iter()
        .filter_map(|path| {
            if path.extension().is_some_and(|ext| ext == "rs") {
                Some((path.file_stem()?.to_string_lossy().into_owned(), path))
            } else {
                Some((
                    path.file_name()?.to_string_lossy().into_owned(),
                    path.join("main.rs"),
                ))
            }
        })
        .collect();
    found.sort();
    found
}

/// Every dependency table's entries, including target-specific ones; one inherited from the
/// workspace (`workspace = true`) is as `inherited` declares it.
fn dependencies(manifest: &Table, inherited: &Table) -> Vec<Dependency> {
    let targets = manifest
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(Table::values)
        .filter_map(toml::Value::as_table);
    let mut found: Vec<Dependency> = std::iter::once(manifest)
        .chain(targets)
        .flat_map(|table| {
            DependencyKind::TABLES
                .into_iter()
                .filter_map(move |(key, kind)| {
                    Some((table.get(key).and_then(toml::Value::as_table)?, kind))
                })
        })
        .flat_map(|(deps, kind)| {
            deps.iter()
                .map(move |(key, value)| dependency(key, value, kind, inherited))
        })
        .collect();
    found.sort_by(|a, b| (&a.name, a.kind).cmp(&(&b.name, b.kind)));
    found.dedup();
    found
}

fn dependency(
    key: &str,
    value: &toml::Value,
    kind: DependencyKind,
    inherited: &Table,
) -> Dependency {
    let from_workspace = value
        .get("workspace")
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    let declared = if from_workspace {
        inherited.get(key).unwrap_or(value)
    } else {
        value
    };
    let package = declared
        .get("package")
        .or_else(|| value.get("package"))
        .and_then(toml::Value::as_str)
        .unwrap_or(key);
    Dependency {
        name: crate_name(key),
        package: package.to_owned(),
        kind,
        source: DependencySource::of(declared),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn finds_members_their_targets_and_their_dependencies() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"crates/skip\"]\n[workspace.dependencies]\nshared = { path = \"crates/shared\", package = \"shared-lib\" }\n",
        );
        write(
            root,
            "crates/app-core/Cargo.toml",
            "[package]\nname = \"app-core\"\n[dependencies]\nserde = \"1\"\nfmt-lib = { package = \"fmt\", version = \"1\" }\nshared = { workspace = true }\n[dev-dependencies]\nserde = \"1\"\n",
        );
        write(root, "crates/app-core/src/lib.rs", "");
        write(root, "crates/app-core/src/main.rs", "");
        write(root, "crates/app-core/src/bin/tool.rs", "");
        write(root, "crates/app-core/tests/smoke.rs", "");
        write(
            root,
            "crates/skip/Cargo.toml",
            "[package]\nname = \"skip\"\n",
        );
        write(
            root,
            "crates/fixture/Cargo.toml",
            "[package]\nname = \"fixture\"\n",
        );

        // Excluded by its manifest's path, so `crates/fixture/**` would exclude it too.
        let excluded = |path: &str| path == "crates/fixture/Cargo.toml";
        let inputs = Inputs::new();
        let workspace = Workspace::discover(root, &excluded, &inputs).unwrap();
        assert_eq!(inputs.changed(), None);
        write(root, "crates/new/Cargo.toml", "[package]\nname = \"new\"\n");
        assert_eq!(
            inputs.changed(),
            Some(root.join("crates")),
            "a member added is a change"
        );
        assert_eq!(workspace.packages.len(), 1);
        let package = &workspace.packages[0];
        assert_eq!(package.name, "app-core");
        let targets: Vec<(TargetKind, &str)> = package
            .targets
            .iter()
            .map(|target| (target.kind, target.name.as_str()))
            .collect();
        assert_eq!(
            targets,
            [
                (TargetKind::Lib, "app_core"),
                (TargetKind::Bin, "app_core"),
                (TargetKind::Bin, "tool"),
                (TargetKind::Test, "smoke"),
            ]
        );
        assert_eq!(
            package.dependencies,
            [
                Dependency {
                    name: "fmt_lib".into(),
                    package: "fmt".into(),
                    kind: DependencyKind::Normal,
                    source: DependencySource::Registry,
                },
                Dependency {
                    name: "serde".into(),
                    package: "serde".into(),
                    kind: DependencyKind::Normal,
                    source: DependencySource::Registry,
                },
                Dependency {
                    name: "serde".into(),
                    package: "serde".into(),
                    kind: DependencyKind::Dev,
                    source: DependencySource::Registry,
                },
                Dependency {
                    name: "shared".into(),
                    package: "shared-lib".into(),
                    kind: DependencyKind::Normal,
                    source: DependencySource::Path,
                },
            ]
        );
    }

    #[test]
    fn ignored_targets_and_recursive_members_are_not_inputs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"packages/**\"]\n",
        );
        write(
            root,
            "packages/tool/Cargo.toml",
            "[package]\nname = \"tool\"\n",
        );
        write(root, "packages/vendor/unread/Cargo.toml", "invalid!");
        write(root, "src/bin/gen.rs", "");
        write(root, "examples/generated/old", "");
        write(
            root,
            ".gitignore",
            "src/bin/\nexamples/generated/\npackages/vendor/\n",
        );
        let inputs = Inputs::new();
        let workspace = Workspace::discover(root, &|_| false, &inputs).unwrap();
        assert_eq!(workspace.packages.len(), 2);
        write(root, "packages/vendor/another/Cargo.toml", "invalid!");
        write(root, "src/bin/another.rs", "");
        write(root, "examples/generated/main.rs", "");
        assert_eq!(inputs.changed(), None, "ignored subtrees were never listed");
    }

    #[test]
    fn a_directory_without_a_manifest_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            Workspace::discover(tmp.path(), &|_| false, &Inputs::new())
                .unwrap()
                .packages,
            []
        );
    }
}
