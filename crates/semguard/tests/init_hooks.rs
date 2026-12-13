//! Run init and Git itself. No hook, config, or remote belongs to the developer's checkout.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CLI: &str = env!("CARGO_BIN_EXE_semguard");

struct Repo {
    dir: tempfile::TempDir,
    tree: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("work tree");
        fs::create_dir(&tree).unwrap();
        let repo = Self { dir, tree };
        success(&repo.git(&["init", "--template=", "-b", "main"]));
        repo
    }

    fn cmd(&self, bin: &str, root: &Path) -> Command {
        let mut path = vec![Path::new(CLI).parent().unwrap().to_owned()];
        path.extend(env::split_paths(&env::var_os("PATH").unwrap()));
        let mut cmd = Command::new(bin);
        cmd.current_dir(root)
            .env("PATH", env::join_paths(path).unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.dir.path().join("empty-gitconfig"))
            .env("SEMGUARD_HOME", self.dir.path().join("home"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("CI");
        cmd
    }

    fn git(&self, args: &[&str]) -> Output {
        self.cmd("git", &self.tree)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap()
    }

    fn init(&self, root: &Path, args: &[&str]) -> Output {
        self.cmd(CLI, root).arg("init").args(args).output().unwrap()
    }

    fn hook(&self, name: &str) -> PathBuf {
        self.tree.join(".git/hooks").join(name)
    }
}

fn success(out: &Output) {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn noninteractive_init_never_installs_hooks_implicitly() {
    let repo = Repo::new();
    std::fs::write(repo.tree.join("package.json"), "{}\n").unwrap();
    let out = repo.init(&repo.tree, &[]);
    success(&out);
    assert_eq!(out.stderr, b"");
    assert!(repo.tree.join("semguard.toml").is_file());
    assert!(!repo.hook("pre-commit").exists());
    assert!(!repo.hook("pre-push").exists());
    success(&repo.init(&repo.tree, &["--git-hooks", "none"]));
    assert!(!repo.hook("pre-commit").exists());
    assert!(!repo.hook("pre-push").exists());
    let out = repo.init(repo.dir.path(), &["--git-hooks", "pre-commit"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Git working tree"));
}

#[test]
fn installing_later_preserves_the_config_and_existing_hooks() {
    let repo = Repo::new();
    let config = repo.tree.join("semguard.toml");
    fs::write(&config, "# our config\n").unwrap();
    success(&repo.init(&repo.tree, &["--git-hooks", "pre-push"]));
    let push = fs::read(repo.hook("pre-push")).unwrap();
    assert!(!repo.hook("pre-commit").exists());
    fs::write(repo.hook("pre-commit"), "#!/bin/sh\nexit 42\n").unwrap();
    let out = repo.init(&repo.tree, &["--git-hooks", "both"]);
    success(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("already exists"));
    assert_eq!(fs::read_to_string(config).unwrap(), "# our config\n");
    assert_eq!(
        fs::read_to_string(repo.hook("pre-commit")).unwrap(),
        "#!/bin/sh\nexit 42\n"
    );
    assert_eq!(fs::read(repo.hook("pre-push")).unwrap(), push);
}

#[test]
fn a_custom_hooks_path_is_never_changed_or_written_through() {
    let repo = Repo::new();
    let shared = repo.dir.path().join("hooks for other repos");
    success(&repo.git(&["config", "core.hooksPath", shared.to_str().unwrap()]));
    let out = repo.init(&repo.tree, &["--git-hooks", "both"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("core.hooksPath"));
    assert!(!shared.exists());
    assert!(!repo.hook("pre-commit").exists());
    assert!(!repo.hook("pre-push").exists());
    assert_eq!(
        String::from_utf8(repo.git(&["config", "--get", "core.hooksPath"]).stdout)
            .unwrap()
            .trim_end(),
        shared.to_str().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn a_dangling_hook_symlink_is_never_replaced() {
    let repo = Repo::new();
    let path = repo.hook("pre-commit");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = repo.dir.path().join("missing");
    std::os::unix::fs::symlink(&target, &path).unwrap();
    success(&repo.init(&repo.tree, &["--git-hooks", "pre-commit"]));
    assert_eq!(fs::read_link(path).unwrap(), target);
    assert!(!target.exists());
}

#[test]
fn a_linked_worktree_installs_into_the_common_hooks_directory() {
    let repo = Repo::new();
    success(&repo.git(&["commit", "--allow-empty", "-m", "start"]));
    let linked = repo.dir.path().join("linked");
    success(&repo.git(&["worktree", "add", "--detach", linked.to_str().unwrap()]));
    success(&repo.init(&linked, &["--git-hooks", "pre-commit"]));
    assert!(repo.hook("pre-commit").is_file());
    assert!(!repo.hook("pre-push").exists());
}

#[cfg(feature = "lang-sql")]
#[test]
fn real_commits_and_pushes_honor_the_nested_projects_check() {
    let repo = Repo::new();
    let nested = repo.tree.join("someone's project");
    fs::create_dir(&nested).unwrap();
    let config = nested.join("semguard.toml");
    fs::write(
        &config,
        "[rules]\npacks = [\"sql\"]\ndeny = [\"sql/no-delete-without-where\"]\n",
    )
    .unwrap();
    let file = nested.join("query.sql");
    fs::write(&file, "SELECT 1;\n").unwrap();
    success(&repo.init(&nested, &["--git-hooks", "both"]));
    success(&repo.git(&["add", "."]));
    success(&repo.git(&["commit", "-m", "clean"]));
    let remote = repo.dir.path().join("local.git");
    success(&repo.git(&["init", "--bare", "--template=", remote.to_str().unwrap()]));
    success(&repo.git(&["remote", "add", "local", remote.to_str().unwrap()]));
    success(&repo.git(&["push", "local", "HEAD:refs/heads/clean"]));

    fs::write(&file, "DELETE FROM orders;\n").unwrap();
    success(&repo.git(&["add", "."]));
    let commit = repo.git(&["commit", "-m", "violation"]);
    assert!(!commit.status.success());
    assert!(String::from_utf8_lossy(&commit.stderr).contains("sql/no-delete-without-where"));
    success(&repo.git(&["commit", "--no-verify", "-m", "fixture for push"]));
    let push = repo.git(&["push", "local", "HEAD:refs/heads/bad"]);
    assert!(!push.status.success());
    let message = String::from_utf8_lossy(&push.stderr);
    assert!(message.contains("sql/no-delete-without-where"), "{message}");
    success(&repo.git(&["push", "local", "HEAD^:refs/heads/other"]));
    success(&repo.git(&["push", "local", ":refs/heads/other"]));
    fs::rename(config, nested.join("config.saved")).unwrap();
    success(&repo.git(&["push", "local", "HEAD:refs/heads/unconfigured"]));
}
