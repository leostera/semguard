//! Ruby for semguard, read with tree-sitter-ruby (RFD0016).
//!
//! Each file is summarized from its text alone, with the queries in `queries/`. Its unit
//! is its directory. `require` and `require_relative` calls resolve imported modules
//! across directories.

use semguard_graph::Relation;
use semguard_lang::grammar::{Comments, Grammar, HASH_COMMENTS, Queries, Sitter, directory_unit};
use semguard_lang::units::Units;
use semguard_lang::{Place, ast_relations, grammar_queries};

/// Ruby, as semguard reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ruby;

/// Ruby's frontend.
pub type Frontend = Sitter<Ruby>;

/// Ruby's syntax relations: a rule that reads one is checked one file at a time.
pub const SYNTAX: &[Relation] = ast_relations!("ruby");

/// A Ruby directory unit: its files see one another's classes and modules.
impl Units for Ruby {
    const UNIT: &'static str = "module";
}

impl Grammar for Ruby {
    const NAME: &'static str = "ruby";
    const PREFIX: &'static str = "ruby";
    const EXTENSIONS: &'static [&'static str] = &["rb", "rake", "gemspec"];
    const SHEBANGS: &'static [&'static str] = &["ruby"];
    const SKIPPED: &'static [&'static str] = &["vendor", "tmp", "log", "node_modules", ".bundle"];
    const SYNTAX: &'static [Relation] = SYNTAX;
    const VERSION: u32 = 1;

    const TAGS: &'static str = include_str!("../queries/ruby/tags.scm");
    const IMPORTS: &'static str = include_str!("../queries/ruby/imports.scm");
    const SEPARATORS: &'static [&'static str] = &["/", "::"];
    const COMMENT_NODES: &'static [&'static str] = &["comment"];
    const COMMENTS: Comments = HASH_COMMENTS;

    fn language() -> tree_sitter::Language {
        tree_sitter_ruby::LANGUAGE.into()
    }

    fn queries() -> &'static Queries {
        grammar_queries!()
    }

    fn unit(path: &str, _markers: &[String], root_name: &str) -> Place {
        directory_unit(path, root_name)
    }

    fn import_path(written: &str) -> Vec<String> {
        required_path(written)
    }
}

/// The directory path a `require` or `require_relative` names: `'shop/order'` and
/// `'./shop/order.rb'` both name `["shop"]`; `'order'` names `["order"]`.
fn required_path(written: &str) -> Vec<String> {
    let cleaned = written
        .trim()
        .trim_matches(|c| matches!(c, '\'' | '"'))
        .trim_end_matches(".rb");
    let mut parts: Vec<String> = cleaned
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .map(str::to_owned)
        .collect();
    if parts.len() > 1 {
        parts.pop();
    }
    parts
}

#[cfg(test)]
mod tests {
    use semguard_lang::Place;
    use semguard_lang::grammar::Grammar;

    use super::{Ruby, required_path};

    #[test]
    fn a_ruby_file_is_its_directorys_module() {
        let unit = |path| Ruby::unit(path, &[], "app");
        assert_eq!(unit("lib/shop/order.rb"), Place::new("lib/shop", "shop"));
        assert_eq!(unit("app.rb"), Place::new(".", "app"));
    }

    #[test]
    fn require_names_its_directory() {
        assert_eq!(required_path("'shop/order'"), ["shop"]);
        assert_eq!(required_path("\"./lib/shop/order.rb\""), ["lib", "shop"]);
        assert_eq!(required_path("'order'"), ["order"]);
    }
}
