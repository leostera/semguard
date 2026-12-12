//! Bash for semguard, read with tree-sitter-bash (RFD0016).
//!
//! Each script is summarized from its text alone, with the queries in `queries/`. Its
//! unit is its directory, and `source` / `.` commands resolve sourced helper scripts
//! across directories.

use semguard_graph::Relation;
use semguard_lang::grammar::{Comments, Grammar, HASH_COMMENTS, Queries, Sitter, directory_unit};
use semguard_lang::units::Units;
use semguard_lang::{Place, ast_relations, grammar_queries};

/// Bash, as semguard reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Bash;

/// Bash's frontend.
pub type Frontend = Sitter<Bash>;

/// Bash's syntax relations: a rule that reads one is checked one file at a time.
pub const SYNTAX: &[Relation] = ast_relations!("bash");

/// A Bash directory unit: scripts in a directory see one another's sourced helpers.
impl Units for Bash {
    const UNIT: &'static str = "module";
}

impl Grammar for Bash {
    const NAME: &'static str = "bash";
    const PREFIX: &'static str = "bash";
    const EXTENSIONS: &'static [&'static str] = &["sh", "bash"];
    const SHEBANGS: &'static [&'static str] = &["sh", "bash", "dash", "ash"];
    const SKIPPED: &'static [&'static str] = &["node_modules", "vendor", "target", ".git"];
    const SYNTAX: &'static [Relation] = SYNTAX;
    const VERSION: u32 = 1;

    const TAGS: &'static str = include_str!("../queries/bash/tags.scm");
    const IMPORTS: &'static str = include_str!("../queries/bash/imports.scm");
    const SEPARATORS: &'static [&'static str] = &["/"];
    const COMMENT_NODES: &'static [&'static str] = &["comment"];
    const COMMENTS: Comments = HASH_COMMENTS;

    fn language() -> tree_sitter::Language {
        tree_sitter_bash::LANGUAGE.into()
    }

    fn queries() -> &'static Queries {
        grammar_queries!()
    }

    fn unit(path: &str, _markers: &[String], root_name: &str) -> Place {
        directory_unit(path, root_name)
    }

    fn import_path(written: &str) -> Vec<String> {
        sourced_path(written)
    }
}

/// The directory a `source` or `.` command names: `"./lib/common.sh"` names `["lib"]`.
fn sourced_path(written: &str) -> Vec<String> {
    let cleaned = written.trim().trim_matches(|c| matches!(c, '\'' | '"'));
    let mut parts: Vec<String> = cleaned
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != "." && *part != ".." && !part.starts_with('$'))
        .map(str::to_owned)
        .collect();
    if parts.last().is_some_and(|last| {
        std::path::Path::new(last).extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("sh")
                || ext.eq_ignore_ascii_case("bash")
                || ext.eq_ignore_ascii_case("zsh")
        })
    }) {
        parts.pop();
    }
    parts
}

#[cfg(test)]
mod tests {
    use semguard_lang::Place;
    use semguard_lang::grammar::Grammar;

    use super::{Bash, sourced_path};

    #[test]
    fn a_script_is_its_directorys_module() {
        let unit = |path| Bash::unit(path, &[], "repo");
        assert_eq!(unit("scripts/deploy.sh"), Place::new("scripts", "scripts"));
        assert_eq!(unit("install.sh"), Place::new(".", "repo"));
    }

    #[test]
    fn source_names_its_directory() {
        assert_eq!(sourced_path("\"./lib/common.sh\""), ["lib"]);
        assert_eq!(sourced_path("$SCRIPT_DIR/helpers/log.sh"), ["helpers"]);
    }
}
