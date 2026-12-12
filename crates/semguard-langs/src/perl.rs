//! Perl for semguard, read with tree-sitter (RFD0016).

use semguard_graph::Relation;
use semguard_lang::grammar::{Comments, Grammar, Queries, Sitter, directory_unit};
use semguard_lang::units::Units;
use semguard_lang::{Place, ast_relations, grammar_queries};

/// Perl, as semguard reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Perl;

/// Perl's frontend.
pub type Frontend = Sitter<Perl>;

/// Perl's syntax relations: a rule that reads one is checked one file at a time.
pub const SYNTAX: &[Relation] = ast_relations!("perl");

/// Perl comment markers.
pub const COMMENTS: Comments = Comments {
    line: &["#"],
    block: &[],
    doc: &[],
};

impl Units for Perl {
    const UNIT: &'static str = "module";
}

impl Grammar for Perl {
    const NAME: &'static str = "perl";
    const PREFIX: &'static str = "perl";
    const EXTENSIONS: &'static [&'static str] = &["pm", "perl", "psgi", "t", "pl"];
    const SHEBANGS: &'static [&'static str] = &["perl"];
    const SKIPPED: &'static [&'static str] = &["blib", "_build", "local", "node_modules", ".git"];
    const SYNTAX: &'static [Relation] = SYNTAX;
    const VERSION: u32 = 1;

    const TAGS: &'static str = include_str!("../queries/perl/tags.scm");
    const IMPORTS: &'static str = include_str!("../queries/perl/imports.scm");
    const SEPARATORS: &'static [&'static str] = &["::", "/"];
    const COMMENT_NODES: &'static [&'static str] = &["comment"];
    const COMMENTS: Comments = COMMENTS;

    fn language() -> tree_sitter::Language {
        ts_parser_perl::LANGUAGE.into()
    }

    fn queries() -> &'static Queries {
        grammar_queries!()
    }

    fn unit(path: &str, _markers: &[String], root_name: &str) -> Place {
        directory_unit(path, root_name)
    }
}
