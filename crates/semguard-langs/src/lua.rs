//! Lua for semguard, read with `tree-sitter-lua` (RFD0016).

use semguard_graph::Relation;
use semguard_lang::grammar::{
    Comments, Grammar, Queries, Sitter, directory_unit, dotted_parent, unquote,
};
use semguard_lang::units::Units;
use semguard_lang::{Place, ast_relations, grammar_queries};

/// Lua, as semguard reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Lua;

/// Lua's frontend.
pub type Frontend = Sitter<Lua>;

/// Lua's syntax relations: a rule that reads one is checked one file at a time.
pub const SYNTAX: &[Relation] = ast_relations!("lua");

/// Lua comments: `--` and `--[[ ]]`, with `---` for `LuaDoc`/`LuaLS`.
pub const LUA_COMMENTS: Comments = Comments {
    line: &["--"],
    block: &[("--[[", "]]")],
    doc: &["---"],
};

impl Units for Lua {
    const UNIT: &'static str = "module";
}

impl Grammar for Lua {
    const NAME: &'static str = "lua";
    const PREFIX: &'static str = "lua";
    const EXTENSIONS: &'static [&'static str] = &["lua"];
    const SHEBANGS: &'static [&'static str] = &["lua"];
    const SKIPPED: &'static [&'static str] = &["node_modules", ".git", "luarocks"];
    const SYNTAX: &'static [Relation] = SYNTAX;
    const VERSION: u32 = 1;

    const TAGS: &'static str = include_str!("../queries/lua/tags.scm");
    const IMPORTS: &'static str = include_str!("../queries/lua/imports.scm");
    const SEPARATORS: &'static [&'static str] = &[".", "/"];
    const COMMENT_NODES: &'static [&'static str] = &["comment"];
    const COMMENTS: Comments = LUA_COMMENTS;

    fn language() -> tree_sitter::Language {
        tree_sitter_lua::LANGUAGE.into()
    }

    fn queries() -> &'static Queries {
        grammar_queries!()
    }

    fn unit(path: &str, _markers: &[String], root_name: &str) -> Place {
        directory_unit(path, root_name)
    }

    fn import_path(written: &str) -> Vec<String> {
        dotted_parent(unquote(written))
    }
}
