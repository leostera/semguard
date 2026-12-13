//! A language read with its tree-sitter grammar and a few queries (RFD0016).
//!
//! An `semguard-lang-<lang>` crate implements [`Grammar`]: its grammar, its files, how its
//! units are laid out, and its queries. [`Sitter`] makes it a [`Frontend`]:
//!
//! - its declarations are `tags.scm`'s `@definition.*` captures, each in the nearest one
//!   around it, or, with a `@receiver` capture (Go's `func (s *Store) Get()`), in the
//!   type it names, as a Swift extension's members are;
//! - the names it writes are the `@reference.*` captures: a call of a member of a value
//!   (`user.save()`) is of a method by its name;
//! - its imports are `imports.scm`'s `@import.path` captures, with an `@import.alias`;
//! - its constructs are `sites.scm`'s `@site.<kind>` captures, with their parts
//!   (`@<kind>.<role>`): what's written, which its pack's rules judge (RFD0018);
//! - its comments are the nodes of [`Grammar::COMMENT_NODES`], read with
//!   [`Grammar::COMMENTS`]' markers.
//!
//! Its names are looked up as [`UnitScopes`] does: its [`Units`] say what its units
//! and files are.

use std::marker::PhantomData;
use std::ops::Range;

mod comments;
mod walk;

use comments::file_comments;
pub use comments::{C_COMMENTS, Comments, HASH_COMMENTS, Said, read_comment};
use walk::{Kinds, walk};

use semguard_graph::Relation;
use streaming_iterator::StreamingIterator;
use tree_sitter::{Language, Node, Query, QueryCursor, Tree};

use crate::extract::Span;
use crate::frontend::{Frontend, Summarized};
use crate::sitter::{self, Parsed};
use crate::summary::{
    Callee, Decl, DeclIx, DeclKind, FileSummary, Import, MemberCall, NameRef, NameUse, Unknown,
};
use crate::unit::Place;
use crate::units::{UnitScopes, Units};

/// The queries a grammar is read with, compiled once: `tags.scm` and `imports.scm` by
/// tree-sitter, as one query (their captures are named apart), so a file's tree is walked
/// once for both.
#[derive(Debug)]
pub struct Queries {
    names: Query,
    kinds: Kinds,
}

impl Queries {
    /// The queries, compiled for `language`; an empty source has no query.
    ///
    /// # Panics
    ///
    /// If a query doesn't compile: a crate's tests compile its queries.
    #[must_use]
    pub fn new(language: &Language, tags: &str, imports: &str) -> Self {
        // `imports.scm` starts on the row after `tags.scm`'s last.
        let after_tags = format!("{tags}\n").lines().count();
        let names = Query::new(language, &format!("{tags}\n{imports}"))
            .map_err(|err| match err.row.checked_sub(after_tags) {
                Some(row) => format!("imports.scm, line {}: {}", row + 1, err.message),
                None => format!("tags.scm, line {}: {}", err.row + 1, err.message),
            })
            .expect("a grammar's tags.scm and imports.scm compile");
        Self {
            names,
            kinds: Kinds::default(),
        }
    }

    /// The queries, and the kinds of node a walk of a tree looks for: comments.
    #[must_use]
    pub fn walking(self, language: &Language, comments: &'static [&'static str]) -> Self {
        Self {
            kinds: Kinds::new(language, comments),
            ..self
        }
    }
}

/// A language read with its tree-sitter grammar: what its `semguard-lang-<lang>` crate says.
pub trait Grammar: Units + Send + Sync + 'static {
    /// Its name, as a program says it: `go`.
    const NAME: &'static str;
    /// The prefix of its relations and of its units' ids: `go`.
    const PREFIX: &'static str;
    /// The extensions of its files.
    const EXTENSIONS: &'static [&'static str];
    /// Interpreter basenames matched in `#!` shebang lines on extensionless files.
    const SHEBANGS: &'static [&'static str] = &[];
    /// Exact filenames (no extension required) read in addition to [`Self::EXTENSIONS`],
    /// such as `Makefile` or `GNUmakefile`.
    const FILENAMES: &'static [&'static str] = &[];
    /// Directories that hold what's built or fetched: `vendor`, `node_modules`.
    const SKIPPED: &'static [&'static str];
    /// Its syntax relations, made with [`crate::ast_relations!`].
    const SYNTAX: &'static [Relation];
    /// Its summary format's version: bump it whenever what's extracted changes.
    const VERSION: u32;

    /// Its definitions and references, with tags' captures.
    const TAGS: &'static str;
    /// What its imports name: `@import.path`, `@import.alias`.
    const IMPORTS: &'static str = "";
    /// What separates an import path's names: `/`, `.`, `::`.
    const SEPARATORS: &'static [&'static str];
    /// The kinds of its comment nodes.
    const COMMENT_NODES: &'static [&'static str];
    /// The kinds of node whose whole text is kept in `L:text` (or `L:text_line`), children
    /// and all, and not only a leaf's: Make's `recipe_line`, a shell command written as
    /// text with variable references in it.
    const WHOLE_TEXT: &'static [&'static str] = &[];
    const COMMENTS: Comments;

    fn language() -> Language;

    /// Its queries, compiled once: `grammar_queries!()`.
    fn queries() -> &'static Queries;

    /// The unit of the file at `path`, given the project's markers (sorted) and the
    /// root's name.
    fn unit(path: &str, markers: &[String], root_name: &str) -> Place;

    /// The names an import's path, as written, says: quotes dropped, split at
    /// [`Grammar::SEPARATORS`].
    fn import_path(written: &str) -> Vec<String> {
        split_path(unquote(written), Self::SEPARATORS)
    }
}

/// A [`Grammar`]'s queries, compiled the first time they're asked for.
#[macro_export]
macro_rules! grammar_queries {
    () => {{
        static QUERIES: ::std::sync::OnceLock<$crate::grammar::Queries> =
            ::std::sync::OnceLock::new();
        QUERIES.get_or_init(|| {
            let language = <Self as $crate::grammar::Grammar>::language();
            $crate::grammar::Queries::new(
                &language,
                <Self as $crate::grammar::Grammar>::TAGS,
                <Self as $crate::grammar::Grammar>::IMPORTS,
            )
            .walking(&language, <Self as $crate::grammar::Grammar>::COMMENT_NODES)
        })
    }};
}

/// A [`Grammar`], read as semguard reads its languages.
#[derive(Debug)]
pub struct Sitter<G>(PhantomData<G>);

impl<G: Grammar> Frontend for Sitter<G> {
    const NAME: &'static str = G::NAME;
    const PREFIX: &'static str = G::PREFIX;
    const EXTENSIONS: &'static [&'static str] = G::EXTENSIONS;
    const SHEBANGS: &'static [&'static str] = G::SHEBANGS;
    const SKIPPED: &'static [&'static str] = G::SKIPPED;
    const SYNTAX: &'static [Relation] = G::SYNTAX;
    const VERSION: u32 = G::VERSION;
    const USES_AST: bool = true;

    type Scopes = UnitScopes<G>;
    type Parsed = Parsed;

    fn summarize(text: &str) -> FileSummary {
        summarize::<G>(text)
    }

    fn summarize_with_parsed(text: &str) -> Summarized<Parsed> {
        sitter::summarize_with_parsed(text, &G::language(), |tree| summary_of::<G>(text, tree))
    }

    fn summarize_again(text: &str, before: Option<Parsed>) -> Summarized<Parsed> {
        sitter::summarize_again(text, &G::language(), before, |tree| {
            summary_of::<G>(text, tree)
        })
    }

    fn is_reusable(parsed: &Parsed) -> bool {
        parsed.is_reusable()
    }

    fn parse_file(text: &str) -> Option<Parsed> {
        sitter::parse_file(text, &G::language())
    }

    fn numbered_facts(
        path: &str,
        summary: &FileSummary,
        parsed: &Parsed,
    ) -> Option<crate::frontend::NumberedFile> {
        Some(crate::ast::numbered_with::<Self>(
            path,
            summary,
            parsed.tree(),
            parsed.text(),
            &G::language(),
            G::WHOLE_TEXT,
        ))
    }

    fn numbered_facts_with_strings(
        path: &str,
        summary: &FileSummary,
        parsed: &Parsed,
    ) -> Option<crate::frontend::NumberedFileWithStrings> {
        let (facts, defs, hashes) = crate::ast::numbered_with_strings::<Self>(
            path,
            summary,
            parsed.tree(),
            parsed.text(),
            &G::language(),
            G::WHOLE_TEXT,
        );
        Some((facts, defs, Some(hashes)))
    }

    fn unit(path: &str, markers: &[String], root_name: &str) -> Place {
        G::unit(path, markers, root_name)
    }

    fn reads(path: &str) -> bool {
        let p = std::path::Path::new(path);
        if p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| G::EXTENSIONS.contains(&e))
        {
            return true;
        }
        !G::FILENAMES.is_empty()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| G::FILENAMES.contains(&n))
    }
}

/// The unit of a file in a language whose units are directories (Go's packages): its
/// directory, named by its last part, or the root's.
#[must_use]
pub fn directory_unit(path: &str, root_name: &str) -> Place {
    Place::directory(path, root_name)
}

/// The parent directory segments of a dotted module import: `Shop.Pricing.Prices` names
/// `["Shop", "Pricing"]`; a single-segment import `Prices` names `["Prices"]`.
#[must_use]
pub fn dotted_parent(written: &str) -> Vec<String> {
    let mut parts: Vec<String> = written
        .trim()
        .split('.')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    if parts.len() > 1 {
        parts.pop();
    }
    parts
}

/// The parent directory segments of a slash-separated path import, stripping quotes,
/// leading `.`/`..`, and any file name ending in one of `exts`.
#[must_use]
pub fn slash_parent(written: &str, exts: &[&str]) -> Vec<String> {
    let cleaned = unquote(written).trim();
    let mut parts: Vec<String> = cleaned
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != "." && *part != ".." && !part.starts_with('$'))
        .map(str::to_owned)
        .collect();
    if parts.last().is_some_and(|last| {
        std::path::Path::new(last)
            .extension()
            .is_some_and(|ext| exts.iter().any(|e| ext.eq_ignore_ascii_case(e)))
    }) {
        parts.pop();
    }
    parts
}

/// `written` without the quotes around it: `"fmt"`, `'./a'`, `<stdio.h>`.
#[must_use]
pub fn unquote(written: &str) -> &str {
    let written = written.trim();
    for (open, close) in [("\"", "\""), ("'", "'"), ("`", "`"), ("<", ">")] {
        if let Some(inner) = written
            .strip_prefix(open)
            .and_then(|w| w.strip_suffix(close))
        {
            return inner;
        }
    }
    written
}

/// `path`'s names, split at any of `separators`, without empty ones.
#[must_use]
pub fn split_path(path: &str, separators: &[&str]) -> Vec<String> {
    // At each separator in turn: the order matters where one separator holds another.
    let mut names = vec![path];
    for separator in separators {
        if names.iter().any(|name| name.contains(separator)) {
            names = names
                .into_iter()
                .flat_map(|name| name.split(separator))
                .collect();
        }
    }
    names
        .into_iter()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A definition `tags.scm` found.
struct Def<'t> {
    kind: DeclKind,
    name: &'t str,
    /// Where its name is written: a reference there is the definition itself.
    name_range: Range<usize>,
    /// The type it's a member of, written elsewhere: Go's receiver.
    receiver: Option<&'t str>,
    range: Range<usize>,
    span: Span,
}

/// Something written at a place whose declaration is wanted.
#[derive(Clone, Copy)]
enum Item<'t> {
    /// A call of `name`, in `callee`, on `receiver` where tags.scm captures what it's
    /// called on (Java's `user.save()`, whose call node is the whole call).
    Call {
        callee: Node<'t>,
        name: Node<'t>,
        receiver: Option<Node<'t>>,
    },
    Name {
        name: Node<'t>,
        kind: NameUse,
    },
}

/// The summary of `text` in `G`.
#[must_use]
pub fn summarize<G: Grammar>(text: &str) -> FileSummary {
    sitter::summarize(text, &G::language(), |tree| summary_of::<G>(text, tree))
}

/// The summary of `text` in `G`, parsed as `tree`.
fn summary_of<G: Grammar>(text: &str, tree: &Tree) -> FileSummary {
    let queries = G::queries();
    let mut summary = FileSummary::default();
    let Tagged {
        defs,
        mut items,
        imports,
    } = tags(&queries.names, tree, text);
    let Declared { decls, decl_of } = declare(&defs);
    items.sort_by_key(|(at, _)| *at);
    let scopes = scope_of(&defs, items.iter().map(|(at, _)| *at));
    for ((_, item), scope) in items.into_iter().zip(scopes) {
        let scope = scope.map(|def| decl_of[def as usize]);
        record(&mut summary, text, item, scope);
    }
    for import in imports {
        record_import::<G>(&mut summary, text, import);
    }
    summary.decls = decls;
    let walked = walk(tree, &queries.kinds);
    summary.comments = file_comments(text, &walked.comments, &G::COMMENTS);
    summary.error = walked
        .error
        .map(|line| format!("doesn't parse at line {line}"));
    summary
}

/// What `tags.scm` and `imports.scm` capture in a file.
struct Tagged<'t> {
    /// Its definitions, in the order they're written: outer before inner.
    defs: Vec<Def<'t>>,
    /// The names written, each at its first byte.
    items: Vec<(usize, Item<'t>)>,
    /// Its imports, in the order they're written.
    imports: Vec<Imported<'t>>,
}

/// An import `imports.scm` captures: its path, and the name it's imported as.
#[derive(Clone, Copy)]
struct Imported<'t> {
    path: Node<'t>,
    alias: Option<&'t str>,
}

/// What `tags.scm` and `imports.scm` capture in `tree`, in one pass: `query` is both.
fn tags<'t>(query: &Query, tree: &'t Tree, text: &'t str) -> Tagged<'t> {
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), text.as_bytes());
    let mut defs = Vec::new();
    let mut items = Vec::new();
    let mut imports = Vec::new();
    while let Some(found) = matches.next() {
        let mut name = None;
        let mut role = None;
        let mut receiver: Option<Node<'t>> = None;
        let mut path = None;
        let mut alias = None;
        for capture in found.captures {
            let capture_name = names[capture.index as usize];
            if capture_name == "name" {
                name = Some(capture.node);
            } else if capture_name == "receiver" {
                receiver = Some(capture.node);
            } else if capture_name == "import.path" {
                path = Some(capture.node);
            } else if capture_name == "import.alias" {
                alias = Some(&text[capture.node.byte_range()]);
            } else if let Some(kind) = capture_name.strip_prefix("definition.") {
                role = Some((true, kind, capture.node));
            } else if let Some(kind) = capture_name.strip_prefix("reference.") {
                role = Some((false, kind, capture.node));
            }
        }
        if let Some(path) = path {
            imports.push(Imported { path, alias });
            continue;
        }
        let (Some(name), Some((is_definition, kind, node))) = (name, role) else {
            continue;
        };
        if is_definition {
            if let Some(kind) = decl_kind(kind) {
                defs.push(Def {
                    kind,
                    name: &text[name.byte_range()],
                    name_range: name.byte_range(),
                    receiver: receiver.map(|node| &text[node.byte_range()]),
                    range: node.byte_range(),
                    span: Span::from(node),
                });
            }
        } else if kind == "call" || kind == "send" {
            items.push((
                node.start_byte(),
                Item::Call {
                    callee: node,
                    name,
                    receiver,
                },
            ));
        } else {
            let kind = if kind == "implementation" {
                NameUse::Inherit
            } else {
                NameUse::Type
            };
            items.push((name.start_byte(), Item::Name { name, kind }));
        }
    }
    // Outer before inner: by where they start, then the longest first.
    defs.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then(b.range.end.cmp(&a.range.end))
    });
    defs.dedup_by(|a, b| a.range == b.range);
    let items = without_repeats(items, &defs);
    Tagged {
        defs,
        items,
        imports,
    }
}

/// `items` without the names that aren't references (a definition's own name, and a
/// name inside a longer one: `Item` in `store.Item`), and each inherited name once.
fn without_repeats<'t>(items: Vec<(usize, Item<'t>)>, defs: &[Def<'_>]) -> Vec<(usize, Item<'t>)> {
    let defined: rustc_hash::FxHashSet<(usize, usize)> = defs
        .iter()
        .map(|def| (def.name_range.start, def.name_range.end))
        .collect();
    let names: Vec<Range<usize>> = items
        .iter()
        .filter_map(|(_, item)| match item {
            Item::Name { name, .. } => Some(name.byte_range()),
            Item::Call { .. } => None,
        })
        .collect();
    let inherited: rustc_hash::FxHashSet<(usize, usize)> = items
        .iter()
        .filter_map(|(_, item)| match item {
            Item::Name {
                name,
                kind: NameUse::Inherit,
            } => Some((name.start_byte(), name.end_byte())),
            _ => None,
        })
        .collect();
    items
        .into_iter()
        .filter(|(_, item)| {
            let Item::Name { name, kind } = item else {
                return true;
            };
            let range = name.byte_range();
            let at = (range.start, range.end);
            // A name a type inherits is that, not also a use of the type.
            let inherited_too = *kind != NameUse::Inherit && inherited.contains(&at);
            !defined.contains(&at)
                && !inherited_too
                && !names.iter().any(|outer| {
                    *outer != range && outer.start <= range.start && range.end <= outer.end
                })
        })
        .collect()
}

/// What a tags kind declares; `None` for what semguard doesn't keep.
fn decl_kind(kind: &str) -> Option<DeclKind> {
    Some(match kind {
        "class" => DeclKind::Class,
        "struct" => DeclKind::Struct,
        "enum" => DeclKind::Enum,
        "interface" | "trait" | "protocol" => DeclKind::Interface,
        "module" | "namespace" | "package" => DeclKind::Module,
        "function" | "macro" => DeclKind::Function,
        "method" => DeclKind::Method,
        "constructor" => DeclKind::Constructor,
        "type" => DeclKind::TypeAlias,
        "constant" | "variable" => DeclKind::Variable,
        "field" => DeclKind::Field,
        "property" => DeclKind::Property,
        "implementation" => DeclKind::Extension,
        _ => return None,
    })
}

/// The declarations of `defs`, each in the nearest one around it (a function in a type
/// is a method), and each definition's declaration. A definition with a receiver is in
/// an extension of the type it names, declared where it is.
fn declare(defs: &[Def<'_>]) -> Declared {
    let mut decls: Vec<Decl> = Vec::with_capacity(defs.len());
    let mut decl_of: Vec<DeclIx> = Vec::with_capacity(defs.len());
    let mut open: Vec<usize> = Vec::new();
    let new = |kind, name: &str, parent, span: Span, bytes: (u32, u32)| Decl {
        kind,
        name: name.to_owned(),
        parent,
        namespace: None,
        line: span.line,
        lines: span.lines,
        bytes,
        modifiers: Vec::new(),
        params: Vec::new(),
        returns: None,
    };
    for (ix, def) in defs.iter().enumerate() {
        while open
            .last()
            .is_some_and(|&outer| defs[outer].range.end <= def.range.start)
        {
            open.pop();
        }
        let mut parent = open.last().map(|&outer| decl_of[outer]);
        if let (Some(receiver), None) = (def.receiver, parent) {
            decls.push(new(DeclKind::Extension, receiver, None, def.span, (0, 0)));
            parent = DeclIx::try_from(decls.len() - 1).ok();
        }
        let in_type = parent.is_some_and(|p| decls[p as usize].kind.is_type());
        let kind = match def.kind {
            DeclKind::Function if in_type => DeclKind::Method,
            DeclKind::Variable if in_type => DeclKind::Field,
            kind => kind,
        };
        decls.push(new(kind, def.name, parent, def.span, def.span.bytes));
        decl_of.push(DeclIx::try_from(decls.len() - 1).unwrap_or(DeclIx::MAX));
        open.push(ix);
    }
    Declared { decls, decl_of }
}

/// A file's declarations, made of its definitions.
struct Declared {
    decls: Vec<Decl>,
    /// Each definition's declaration, by the definition's index.
    decl_of: Vec<DeclIx>,
}

/// The declaration each of `places` (in order) is in: the innermost of `defs` around it.
fn scope_of(defs: &[Def<'_>], places: impl Iterator<Item = usize>) -> Vec<Option<DeclIx>> {
    let mut open: Vec<usize> = Vec::new();
    let mut next = 0;
    places
        .map(|at| {
            while next < defs.len() && defs[next].range.start <= at {
                while open
                    .last()
                    .is_some_and(|&outer| defs[outer].range.end <= defs[next].range.start)
                {
                    open.pop();
                }
                open.push(next);
                next += 1;
            }
            while open
                .last()
                .is_some_and(|&outer| defs[outer].range.end <= at)
            {
                open.pop();
            }
            open.last().and_then(|&ix| DeclIx::try_from(ix).ok())
        })
        .collect()
}

/// Records `item`, written in `scope`.
fn record(summary: &mut FileSummary, text: &str, item: Item<'_>, scope: Option<DeclIx>) {
    match item {
        Item::Call {
            callee,
            name,
            receiver,
        } => {
            let line = Span::from(name).line;
            // What's called, as written: the call's function, up to its arguments; from
            // what it's called on to its name, where that's captured.
            let called = match receiver {
                Some(receiver) => receiver.start_byte()..name.end_byte(),
                None => function(callee, name).byte_range(),
            };
            let written = compact(&text[called]);
            let path = split_path(&written, &[".", "::", "->", ":"]);
            let on_a_value = path.len() > 1;
            if on_a_value {
                summary.calls.push(MemberCall {
                    scope,
                    name: text[name.byte_range()].to_owned(),
                    line,
                });
            }
            summary.callees.push(Callee {
                scope,
                callee: written,
                arguments: crate::sitter::arguments(callee),
                line,
            });
            if !path.is_empty() && path.iter().all(|name| is_identifier(name)) {
                summary.refs.push(NameRef {
                    scope,
                    path,
                    kind: NameUse::Call,
                    unknown: if on_a_value {
                        Unknown::Member
                    } else {
                        Unknown::Outside
                    },
                    line,
                });
            }
        }
        Item::Name { name, kind } => {
            let path = split_path(&text[name.byte_range()], &[".", "::"]);
            if !path.is_empty() && path.iter().all(|name| is_identifier(name)) {
                summary.refs.push(NameRef {
                    scope,
                    path,
                    kind,
                    unknown: Unknown::Outside,
                    line: Span::from(name).line,
                });
            }
        }
    }
}

/// What a call without a receiver calls, as written: the node `name` is in, if the call
/// isn't that node; else `name`. Found down from the call, a few nodes above `name`:
/// `Node::parent` walks down from the tree's root.
fn function<'t>(callee: Node<'t>, name: Node<'t>) -> Node<'t> {
    let mut parent = callee;
    while let Some(child) = parent.child_with_descendant(name) {
        if child.id() == name.id() {
            return if parent.id() == callee.id() {
                name
            } else {
                parent
            };
        }
        parent = child;
    }
    name
}

/// `text` on one line, without spaces: a callee written over lines is one name.
fn compact(text: &str) -> String {
    text.split_whitespace().collect()
}

/// Whether `name` is an identifier: letters, digits, `_`, `$`, `?` and `!`.
fn is_identifier(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '?' | '!'))
}

/// Records an import `imports.scm` captures.
fn record_import<G: Grammar>(summary: &mut FileSummary, text: &str, import: Imported<'_>) {
    let names = G::import_path(&text[import.path.byte_range()]);
    if names.is_empty() {
        return;
    }
    summary.imports.push(Import {
        path: names,
        alias: import.alias.map(str::to_owned),
        is_static: false,
        level: 0,
        line: Span::from(import.path).line,
    });
}

#[cfg(test)]
mod tests {
    use super::{Queries, split_path, unquote};

    fn queries(tags: &str, imports: &str) -> Queries {
        Queries::new(&tree_sitter_java::LANGUAGE.into(), tags, imports)
    }

    #[test]
    #[should_panic(expected = "imports.scm, line 2: ")]
    fn an_import_query_that_does_not_compile_is_found_where_it_is_written() {
        let _ = queries(
            "(class_declaration\n  name: (identifier) @name) @definition.class\n",
            "(import_declaration (scoped_identifier) @import.path)\n(no_such_node) @import.path\n",
        );
    }

    #[test]
    #[should_panic(expected = "tags.scm, line 2: ")]
    fn a_tag_query_that_does_not_compile_is_found_where_it_is_written() {
        let _ = queries(
            "(class_declaration name: (identifier) @name) @definition.class\n(no_such_node) @name",
            "(import_declaration (scoped_identifier) @import.path)\n",
        );
    }

    #[test]
    fn an_import_path_is_its_names() {
        assert_eq!(unquote("\"fmt\""), "fmt");
        assert_eq!(unquote("<stdio.h>"), "stdio.h");
        assert_eq!(
            split_path("github.com/a/b", &["/"]),
            ["github.com", "a", "b"]
        );
        assert_eq!(
            split_path("java.util.List", &["."]),
            ["java", "util", "List"]
        );
        assert_eq!(split_path("a::b", &["::"]), ["a", "b"]);
    }

    #[test]
    fn a_path_is_split_at_each_separator_in_turn_without_empty_names() {
        let call = &[".", "::", "->", ":"];
        assert_eq!(split_path("a.b::c->d:e", call), ["a", "b", "c", "d", "e"]);
        assert_eq!(split_path("::a:::b..c", call), ["a", "b", "c"]);
        assert_eq!(split_path("a", call), ["a"]);
        assert_eq!(split_path("", call), Vec::<String>::new());
        // Split at `b` first, `xab` holds no `ab` left to split at.
        assert_eq!(split_path("xab", &["b", "ab"]), ["xa"]);
        assert_eq!(split_path("xab", &["ab", "b"]), ["x"]);
    }
}
