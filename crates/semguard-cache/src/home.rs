//! semguard's home folder, and the only place semguard reads its environment.
//!
//! ```text
//! $SEMGUARD_HOME (default ~/.semguard)
//! ├── server.lock                           held by the running server, with its pid
//! ├── server.sock                           where it answers, only for its user
//! ├── server.log                            its log
//! ├── roots/<digest of the root path>       a checkout's project id
//! └── cache/<project-id>/
//!     ├── files/<extractor>/<ab>/<digest>   per-file results, by content
//!     └── trees/<digest of the root path>   one worktree's stat index
//! ```

use std::path::{Path, PathBuf};

use crate::digest::Digest;
use crate::dir::CacheDir;
use crate::project::ProjectId;

/// Where semguard keeps its files.
#[derive(Debug, Clone)]
pub struct Home {
    root: PathBuf,
}

/// Whether `semguard check` asks `semguard server` (RFD0002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerMode {
    /// Keep projects warm; run loose scans in the foreground, where they can be interrupted.
    Auto,
    /// Ask the server, starting it if none runs.
    On,
    /// Check in the process: `SEMGUARD_SERVER=off`, or in CI, where a daemon would outlive
    /// the job.
    Off,
}

impl ServerMode {
    /// `SEMGUARD_SERVER` (`on` or `off`), else `Off` in CI, else `Auto`.
    #[must_use]
    pub fn from_env() -> Self {
        match std::env::var("SEMGUARD_SERVER").as_deref() {
            Ok("off" | "0" | "false") => Self::Off,
            Ok("on" | "1" | "true") => Self::On,
            _ if in_ci() => Self::Off,
            _ => Self::Auto,
        }
    }
}

/// The rust-analyzer to run for type facts: `SEMGUARD_RUST_ANALYZER`, else a `rust-analyzer`
/// on `PATH`.
#[must_use]
pub fn rust_analyzer_from_env() -> Option<PathBuf> {
    tool_from_env(
        "SEMGUARD_RUST_ANALYZER",
        "rust-analyzer",
        &["rust-analyzer.exe"],
    )
}

/// The `scip-typescript` to run for TypeScript type facts: `SEMGUARD_SCIP_TYPESCRIPT`,
/// else a `scip-typescript` on `PATH`.
#[must_use]
pub fn scip_typescript_from_env() -> Option<PathBuf> {
    tool_from_env(
        "SEMGUARD_SCIP_TYPESCRIPT",
        "scip-typescript",
        &["scip-typescript.cmd", "scip-typescript.exe"],
    )
}

fn tool_from_env(env_var: &str, unix_bin: &str, windows_bins: &[&str]) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(env_var) {
        return Some(PathBuf::from(path));
    }
    let bins: &[&str] = if cfg!(windows) {
        windows_bins
    } else {
        &[unix_bin]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| bins.iter().map(move |bin| dir.join(bin)))
        .find(|path| path.is_file())
}

/// CI jobs neither prompt for input nor start a daemon by default.
#[must_use]
pub fn in_ci() -> bool {
    std::env::var_os("CI").is_some()
}

/// Whether terminal diagnostics may use color.
#[must_use]
pub fn color_allowed() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        && std::env::var_os("TERM").as_deref() != Some(std::ffi::OsStr::new("dumb"))
}

/// Where a GitHub Actions step writes its job summary: `GITHUB_STEP_SUMMARY`, if the
/// check runs in one.
#[must_use]
pub fn github_step_summary() -> Option<PathBuf> {
    std::env::var_os("GITHUB_STEP_SUMMARY")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

impl Home {
    /// `$SEMGUARD_HOME`, or `~/.semguard`; `None` if neither it nor `HOME`/`USERPROFILE` is set.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        std::env::var_os("SEMGUARD_HOME")
            .map(|path| Self::at(path.into()))
            .or_else(Self::default_home)
    }

    fn default_home() -> Option<Self> {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        Some(Self::at(PathBuf::from(home).join(".semguard")))
    }

    /// The lock the running server holds.
    #[must_use]
    pub fn server_lock(&self) -> PathBuf {
        self.root.join("server.lock")
    }

    /// Where the server answers.
    #[must_use]
    pub fn server_socket(&self) -> PathBuf {
        self.root.join("server.sock")
    }

    /// The server's log.
    #[must_use]
    pub fn server_log(&self) -> PathBuf {
        self.root.join("server.log")
    }

    #[must_use]
    pub const fn at(root: PathBuf) -> Self {
        Self { root }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether `path` names this semguard home directory (comparing canonical paths when both
    /// exist so symlinks like `/var` → `/private/var` match).
    #[must_use]
    pub fn is_root(&self, path: &Path) -> bool {
        if path == self.root {
            return true;
        }
        match (
            std::fs::canonicalize(&self.root),
            std::fs::canonicalize(path),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    }

    /// Whether a potential project marker is a global state directory. Overriding
    /// `SEMGUARD_HOME` does not turn an existing `~/.semguard` cache into a project.
    #[must_use]
    pub fn is_global_dir(&self, path: &Path) -> bool {
        self.is_root(path)
            || Self::default_home().is_some_and(|home| home.root != self.root && home.is_root(path))
    }

    /// The id of the project at `root`: [`ProjectId::discover`], remembered by `root`'s
    /// canonical path, so a check doesn't walk the repository's history every time (25 ms
    /// for 22 thousand commits).
    ///
    /// A remembered id goes stale only if the root commit is rewritten, or a directory
    /// checked before becomes a repository. It still names a cache whose results are keyed
    /// by content, so a stale id costs sharing, never a wrong result.
    #[must_use]
    pub fn project_id(&self, root: &Path, configured: Option<&str>) -> ProjectId {
        if let Some(name) = configured {
            return ProjectId::named(name);
        }
        let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let key = Digest::of_bytes(canonical.as_os_str().as_encoded_bytes()).short(16);
        let dir = CacheDir::open(&self.root.join("roots"));
        if let Some(stored) = dir.as_ref().and_then(|dir| dir.read::<String>(&key)) {
            return ProjectId::named(&stored);
        }
        let id = ProjectId::discover(root, None);
        if let Some(dir) = &dir {
            dir.write(&key, &id.as_str());
        }
        id
    }

    /// Where a project's cache is.
    #[must_use]
    pub fn project_cache(&self, project: &ProjectId) -> PathBuf {
        self.root.join("cache").join(project.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_id_is_remembered_by_its_root() {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home::at(tmp.path().join("home"));
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let first = home.project_id(&root, None);
        assert_eq!(first, ProjectId::discover(&root, None));
        assert!(
            home.root()
                .join("roots")
                .read_dir()
                .unwrap()
                .next()
                .is_some()
        );
        assert_eq!(home.project_id(&root, None), first);
        assert_eq!(home.project_id(&root, Some("x")).as_str(), "x");
    }
}
