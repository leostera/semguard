//! The files of a project a frontend reads: every file under the root that a `.gitignore`
//! doesn't ignore, read through [`Inputs`], so `semguard server` sees one added, removed or
//! changed (RFD0002).

use rayon::iter::{IntoParallelIterator as _, ParallelIterator as _};
use std::path::{Path, PathBuf};

use crate::{Inputs, Kind};

mod ignores;
pub use ignores::IgnoreFiles;
use ignores::Rules;

/// What a frontend looks for.
pub struct Wanted<'a> {
    /// Paths from the root that aren't looked at (the project's `exclude`s).
    pub excluded: &'a (dyn Fn(&str) -> bool + Sync),
    /// Names of directories never looked in, as `node_modules` or `.build`. Hidden entries
    /// never are, except [`READ_HIDDEN`]'s or those matched by `include_hidden`.
    pub skipped: &'a (dyn Fn(&str) -> bool + Sync),
    /// Hidden entries (files or directories, relative to root; `is_dir` is true for
    /// directories) explicitly opted into via `files.include`. `.git` is never entered.
    pub include_hidden: &'a (dyn Fn(&str, bool) -> bool + Sync),
}

/// The hidden names a walk reads: where CI services keep their pipelines, which are a
/// project's code as much as its sources are. Every other name that starts with `.` is a
/// tool's state, an editor's, or a secret (`.git`, `.venv`, `.env`), and isn't read.
pub const READ_HIDDEN: &[&str] = &[
    ".github",
    ".gitlab-ci.yml",
    ".gitlab",
    ".circleci",
    ".buildkite",
    ".forgejo",
    ".gitea",
];

/// Whether a walk skips `name` for being hidden.
fn hidden(name: &str) -> bool {
    name.starts_with('.') && !READ_HIDDEN.contains(&name)
}

/// A file a walk found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walked {
    pub path: PathBuf,
    /// Its path from the root, with `/`.
    pub relative: String,
}

/// Every file under `root` that a `.gitignore` doesn't ignore, nor `wanted` excludes or
/// skips, in no order. Directories are listed at once: a large project has thousands.
pub fn walk(root: &Path, inputs: &Inputs, wanted: &Wanted<'_>) -> Vec<Walked> {
    let walk = Walk { inputs, wanted };
    let root = Walked {
        path: root.to_path_buf(),
        relative: String::new(),
    };
    Rules::inherited(&root.path, inputs)
        .map_or_else(Vec::new, |rules| walk.visit(&root, rules, false))
}

/// A walk in progress: what it looks for.
#[derive(Clone, Copy)]
struct Walk<'w> {
    inputs: &'w Inputs,
    wanted: &'w Wanted<'w>,
}

impl Walk<'_> {
    /// The files under `dir`, under the `.gitignore`s around it. Each directory it has is
    /// walked at once, and gives back what it found: none waits on another to add to a
    /// list they share.
    fn visit(self, dir: &Walked, mut ignores: Rules, in_included_hidden: bool) -> Vec<Walked> {
        let Ok(entries) = self.inputs.entries(&dir.path) else {
            return Vec::new();
        };
        ignores.enter(&dir.path, &entries, self.inputs);
        let (mut files, mut dirs) = (Vec::new(), Vec::new());
        for (path, kind) in entries.iter() {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name == ".git" {
                continue;
            }
            let is_dir = *kind == Kind::Dir;
            // An entry's name has no `/`: its path from the root is its directory's, then it.
            let relative = if dir.relative.is_empty() {
                name.to_owned()
            } else {
                format!("{}/{name}", dir.relative)
            };
            let child_included_hidden = if in_included_hidden || hidden(name) {
                if !(self.wanted.include_hidden)(&relative, is_dir) {
                    continue;
                }
                true
            } else {
                if is_dir && (self.wanted.skipped)(name) {
                    continue;
                }
                false
            };
            if ignores.matches(path, is_dir) || (self.wanted.excluded)(&relative) {
                continue;
            }
            let walked = Walked {
                path: path.clone(),
                relative,
            };
            match kind {
                Kind::Dir => dirs.push((walked, child_included_hidden)),
                Kind::File => files.push(walked),
                Kind::Missing | Kind::Other => {}
            }
        }
        let below = dirs
            .into_par_iter()
            .map(|(dir, child_hidden)| self.visit(&dir, ignores.clone(), child_hidden))
            .reduce(Vec::new, |mut found, mut more| {
                found.append(&mut more);
                found
            });
        files.extend(below);
        files
    }
}

/// `path` from `root`, with `/`.
pub fn relative(root: &Path, path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path
        .strip_prefix(root)
        .ok()?
        .iter()
        .map(|part| part.to_str())
        .collect();
    Some(parts?.join("/"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn files(root: &Path, wanted: &Wanted<'_>) -> Vec<String> {
        let mut found: Vec<String> = walk(root, &Inputs::new(), wanted)
            .into_iter()
            .map(|file| file.relative)
            .collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn a_subdirectory_inherits_only_its_repositorys_ignore_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let root = repo.join("windows");
        fs::create_dir_all(root.join("obj")).unwrap();
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(tmp.path().join(".gitignore"), "windows/\n").unwrap();
        fs::write(repo.join(".gitignore"), "\u{feff}/windows/obj/\n*.cs\n").unwrap();
        fs::write(root.join(".gitignore"), "!keep.cs\n").unwrap();
        fs::write(root.join("obj/.gitignore"), "!*.cs\n").unwrap();
        for name in ["obj/generated.cs", "skip.cs", "keep.cs"] {
            fs::write(root.join(name), "").unwrap();
        }
        let wanted = Wanted {
            excluded: &|_| false,
            skipped: &|_| false,
            include_hidden: &|_, _| false,
        };
        assert_eq!(files(&root, &wanted), ["keep.cs"]);
        assert_eq!(files(&root.join("obj"), &wanted), Vec::<String>::new());
        let inputs = Inputs::new();
        let direct = IgnoreFiles::new(&root, &inputs);
        assert!(direct.excludes("obj/generated.cs", Kind::File));
        assert!(direct.excludes("skip.cs", Kind::File));
        assert!(!direct.excludes("keep.cs", Kind::File));
    }

    #[test]
    fn a_walk_finds_what_no_gitignore_excludes_or_skips() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in [
            "src/gen",
            "src/keep",
            "vendor",
            ".hidden",
            "deep/a/b/c",
            ".github/workflows",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "main.rs",
            "src/lib.rs",
            "src/gen/out.rs",
            "src/keep/out.rs",
            "src/keep/kept.rs",
            "vendor/dep.rs",
            ".hidden/secret.rs",
            "deep/a/b/c/leaf.rs",
            "deep/a/b/skip.rs",
            ".env",
            ".github/workflows/ci.yml",
            ".gitlab-ci.yml",
        ] {
            fs::write(root.join(file), "").unwrap();
        }
        fs::write(root.join(".gitignore"), "out.rs\n").unwrap();
        // The innermost `.gitignore` that says anything about a file decides.
        fs::write(root.join("src/keep/.gitignore"), "!out.rs\n").unwrap();
        let wanted = Wanted {
            excluded: &|path| path.ends_with("skip.rs"),
            skipped: &|name| name == "vendor",
            include_hidden: &|_, _| false,
        };
        assert_eq!(
            files(root, &wanted),
            [
                ".github/workflows/ci.yml",
                ".gitlab-ci.yml",
                "deep/a/b/c/leaf.rs",
                "main.rs",
                "src/keep/kept.rs",
                "src/keep/out.rs",
                "src/lib.rs",
            ]
        );
    }
}
