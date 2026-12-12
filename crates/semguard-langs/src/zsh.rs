//! Zsh for semguard, read with `tree-sitter-zsh` (RFD0016).

use semguard_graph::Relation;
use semguard_lang::grammar::{
    Comments, Grammar, HASH_COMMENTS, Queries, Sitter, directory_unit, slash_parent,
};
use semguard_lang::units::Units;
use semguard_lang::{Place, ast_relations, grammar_queries};

/// Zsh, as semguard reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Zsh;

/// Zsh's frontend.
pub type Frontend = Sitter<Zsh>;

/// Zsh's syntax relations: a rule that reads one is checked one file at a time.
pub const SYNTAX: &[Relation] = ast_relations!("zsh");

impl Units for Zsh {
    const UNIT: &'static str = "module";
}

impl Grammar for Zsh {
    const NAME: &'static str = "zsh";
    const PREFIX: &'static str = "zsh";
    const EXTENSIONS: &'static [&'static str] = &["zsh"];
    const SHEBANGS: &'static [&'static str] = &["zsh"];
    const SKIPPED: &'static [&'static str] = &[".git", "node_modules", "target", "vendor"];
    const SYNTAX: &'static [Relation] = SYNTAX;
    const VERSION: u32 = 1;

    const TAGS: &'static str = include_str!("../queries/zsh/tags.scm");
    const IMPORTS: &'static str = include_str!("../queries/zsh/imports.scm");
    const SEPARATORS: &'static [&'static str] = &["/"];
    const COMMENT_NODES: &'static [&'static str] = &["comment"];
    const COMMENTS: Comments = HASH_COMMENTS;

    fn language() -> tree_sitter::Language {
        tree_sitter_zsh::LANGUAGE.into()
    }

    fn queries() -> &'static Queries {
        grammar_queries!()
    }

    fn unit(path: &str, _markers: &[String], root_name: &str) -> Place {
        directory_unit(path, root_name)
    }

    fn import_path(written: &str) -> Vec<String> {
        slash_parent(written, &["zsh", "sh"])
    }
}
