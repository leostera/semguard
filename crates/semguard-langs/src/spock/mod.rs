//! Spock for semguard, read with `spock_syntax` (github.com/leostera/spock).
//!
//! Each `.spock` specification is parsed with `spock_syntax::parse` and lowered into a
//! [`FileSummary`] plus full `spock:*` AST and comment facts.

mod ast;
mod summarize;

use semguard_graph::Relation;
use semguard_lang::units::{UnitScopes, Units};
use semguard_lang::{
    FileSummary, Frontend as LangFrontend, NumberedFile, Place, Summarized, ast_relations,
};

/// Spock, as semguard reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Spock;

/// Spock's frontend.
pub type Frontend = Spock;

/// Spock's syntax relations: a rule that reads one is checked one file at a time.
pub const SYNTAX: &[Relation] = ast_relations!("spock");

impl Units for Spock {
    const UNIT: &'static str = "module";
}

impl LangFrontend for Spock {
    const NAME: &'static str = "spock";
    const PREFIX: &'static str = "spock";
    const EXTENSIONS: &'static [&'static str] = &["spock"];
    const SKIPPED: &'static [&'static str] = &["target", "node_modules", ".git"];
    const SYNTAX: &'static [Relation] = SYNTAX;
    const VERSION: u32 = 3;
    const USES_AST: bool = true;

    type Scopes = UnitScopes<Self>;
    type Parsed = ast::ParsedSpock;

    fn summarize(text: &str) -> FileSummary {
        let parsed = ast::ParsedSpock::parse(text);
        summarize::summarize(text, &parsed)
    }

    fn summarize_with_parsed(text: &str) -> Summarized<Self::Parsed> {
        let parsed = ast::ParsedSpock::parse(text);
        let summary = summarize::summarize(text, &parsed);
        Summarized {
            summary,
            parsed: Some(parsed),
        }
    }

    fn is_reusable(parsed: &Self::Parsed) -> bool {
        parsed.file().is_some()
    }

    fn parse_file(text: &str) -> Option<Self::Parsed> {
        Some(ast::ParsedSpock::parse(text))
    }

    fn numbered_facts(
        path: &str,
        summary: &FileSummary,
        parsed: &Self::Parsed,
    ) -> Option<NumberedFile> {
        Some(parsed.to_numbered(path, summary))
    }

    fn unit(path: &str, _markers: &[String], root_name: &str) -> Place {
        Place::directory(path, root_name)
    }
}
