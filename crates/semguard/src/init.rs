//! `semguard init`: project rules and optional, local Git hooks.

mod git;

pub use git::GitHooks;

use std::path::Path;

use semguard_cache::Inputs;
use semguard_check::config::Languages;
use semguard_check::grammars::Grammar;

/// The packs for what `languages` has: each language's own, and `structure`, which
/// reads any.
fn packs_for(languages: Languages) -> Vec<&'static str> {
    let mut packs = Vec::new();
    for (has, pack) in [
        (languages.rust, "rust"),
        (languages.typescript, "typescript"),
        (languages.swift, "swift"),
        (languages.csharp, "csharp"),
        (languages.python, "python"),
    ] {
        if has {
            packs.push(pack);
        }
    }
    packs.extend(languages.grammars.iter().map(Grammar::id));
    packs.push("structure");
    packs
}

fn config(packs: &[&str]) -> String {
    let packs = packs
        .iter()
        .map(|pack| format!("\"{pack}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"# semguard: rules over this program's graph. See https://github.com/leostera/semguard.

[project]
# The cache's project id. Default: the Git repository's root commit.
# id = "my-project"

[files]
# Excluded from the program, as globs relative to this file.
exclude = []

[rules]
# The rule packs semguard ships that are checked: `semguard rules --packs` lists them.
packs = [{packs}]
# Where the project's own rules are: one <rule>.dl file per rule.
dir = ".semguard/rules"
# Rules whose violations are reported but don't fail `semguard check`, rules that fail it,
# and rules that aren't run. A pack's rule is named `<pack>/<rule>`.
warn = []
deny = []
off = []
"#
    )
}

pub fn run(root: &Path, hooks: Option<GitHooks>) -> crate::Result<()> {
    write_config(root)?;
    git::setup(root, hooks)
}

/// Writes a `semguard.toml` if there is none, and says what it wrote.
fn write_config(root: &Path) -> crate::Result<()> {
    let path = root.join(semguard_check::config::FILE);
    if path.exists() {
        println!("{} exists; left as it is.", path.display());
        return Ok(());
    }
    let languages = Languages::detect_nested(root, &Inputs::new());
    let packs = packs_for(languages);
    std::fs::write(&path, config(&packs))?;
    println!(
        "Wrote {}, with the packs {}.",
        path.display(),
        packs.join(", ")
    );
    if languages.is_empty() {
        eprintln!(
            "warning: no language manifests found under {}; only `structure` was enabled. \
             Add language packs to `[rules].packs` in {} (`semguard rules --packs` lists them).",
            root.display(),
            path.display(),
        );
    }
    println!(
        "`semguard baseline` accepts what they find now; `semguard check` holds changes to them."
    );
    Ok(())
}
