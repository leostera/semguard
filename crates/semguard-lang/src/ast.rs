//! Rule-agnostic full-CST small facts for tree-sitter languages, emitted directly into
//! [`datafox::NumberedFacts`] (RFD0024).
//!
//! Each file emits its core/summary header relations (`symbol`, `parent`, `module_of`,
//! `defined_at`, `L:lines`, `L:params`, `L:param`, `L:returns`, `L:modifier`, `L:call`,
//! `L:argument`, `L:import`, `L:inherits`, `L:comment*`) alongside the full CST:
//! - `L:file(File)` — the file's path
//! - `L:node(Id, Kind, Line, EndLine, Children)` — every named, field-labeled, or keyword
//!   CST node with 1-based start/end lines and tree-sitter named child count; a part the
//!   parser couldn't read is an `ERROR`
//! - `L:parent(Id, Parent, Field, Index)` — parent node, grammar field name (`""` if
//!   positional), and 0-based emitted child index
//! - `L:text(Id, Text)` — a leaf's single-line source text (`trim_end()`, up to 200 bytes),
//!   an `ERROR`'s, and that of a kind the grammar keeps whole (`Grammar::WHOLE_TEXT`)
//! - `L:text_line(Id, Line, Text)` — each non-blank line of a leaf that spans several
//! - `L:shape(Id, Shape)` — a hash of a node's kind and its children's shapes (a leaf's
//!   text, trailing spaces and all), so the same code written twice has the same shape
//! - `L:decl_node(S, Id)` — maps each declaration symbol `S` (and the file symbol `File`
//!   at root node `1`) to its CST node `Id`

use std::hash::BuildHasher as _;
use std::sync::Arc;

use datafox::{FactId, FactStore, InMemoryStorage, NumberedFacts, NumberedFactsBuilder, Value};
#[cfg(feature = "tree-sitter")]
use rustc_hash::FxHasher;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
#[cfg(feature = "tree-sitter")]
use tree_sitter::{Language, Tree};

use crate::facts::is_callable;
use crate::frontend::Frontend;
use crate::ids::{self, base_name};
use crate::summary::{Decl, FileSummary, NameUse};

/// Stable 64-bit hash of an emitted fact string, used for sound O(1) rule pre-filtering.
#[must_use]
pub fn str_hash(text: &str) -> u64 {
    FxBuildHasher.hash_one(text)
}

struct TrackedBuilder<'a> {
    builder: &'a mut NumberedFactsBuilder,
    hashes: Option<&'a mut FxHashSet<u64>>,
}

impl<'a> TrackedBuilder<'a> {
    fn new(builder: &'a mut NumberedFactsBuilder, hashes: Option<&'a mut FxHashSet<u64>>) -> Self {
        Self { builder, hashes }
    }

    fn str(&mut self, text: &str) -> FactId {
        if let Some(hashes) = self.hashes.as_deref_mut() {
            hashes.insert(str_hash(text));
        }
        self.builder.str(text)
    }

    fn u32(&mut self, value: u32) -> FactId {
        self.builder.u32(value)
    }

    fn int(&mut self, value: i64) -> FactId {
        self.builder.int(value)
    }

    fn push(&mut self, predicate: &str, row: &[FactId]) {
        self.builder.push(predicate, row);
    }

    fn extend_rows(&mut self, predicate: &str, arity: usize, rows: &[FactId]) {
        self.builder.extend_rows(predicate, arity, rows);
    }
}

/// What [`numbered`] emits, as a number: bump it whenever that changes, so the findings
/// kept of a file's facts before are found again (folded into [`crate::extractor_key`]).
pub const VERSION: u32 = 4;

/// Maximum byte length of a node's single-line source text emitted into `L:text`.
pub const MAX_TEXT: usize = 200;

/// Maximum byte length of a line of a multi-line leaf emitted into `L:text_line`. A
/// script's line is longer than a name: a workflow's `run: |` pastes `${{ inputs.patch }}`
/// past byte 200 of a line (workerd's release workflow), where a rule must still read it.
pub const MAX_LINE: usize = 1000;

/// Full-AST syntax relations for a tree-sitter language, named with `$prefix`, then
/// `$extra`.
#[macro_export]
macro_rules! ast_relations {
    ($prefix:literal $(, $extra:expr)* $(,)?) => {
        &[
            $crate::facts::__Relation::new(
                concat!($prefix, ":lines"),
                &["S", "N"],
                "Declaration `S` spans `N` lines.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":params"),
                &["F", "N"],
                "Function `F` has `N` parameters.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":param"),
                &["F", "Ix", "Name", "Type"],
                "`F`'s parameter `Ix` (0-based): its name and its type as written (empty if it isn't).",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":returns"),
                &["S", "Type"],
                "A function's return type, or a property's or field's type, as written.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":modifier"),
                &["S", "M"],
                "A modifier, attribute or decorator of `S`, as written: `public`, `static`, `async`, `throws`, `@MainActor`, `[Obsolete]`.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":file"),
                &["File"],
                "The path of the file whose CST is being checked.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":node"),
                &["Id", "Kind", "Line", "EndLine", "Children"],
                "A syntax tree node in the file: its dense integer `Id`, grammar `Kind`, 1-based start and end lines, and named child count.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":parent"),
                &["Id", "Parent", "Field", "Index"],
                "Node `Id`'s parent `Parent`, grammar `Field` name (empty if positional), and 0-based child `Index`.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":text"),
                &["Id", "Text"],
                "The source text of leaf node `Id`, of an `ERROR` node (what the parser couldn't read), or of a node of a kind its grammar keeps whole (Make's `recipe_line`), when it's on one line (trimmed of trailing whitespace, up to 200 bytes).",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":text_line"),
                &["Id", "Line", "Text"],
                "Each non-blank line `Line` (1-based, in the file) of leaf node `Id` when it spans several lines: a block scalar's, a heredoc's or a multi-line string's (trimmed of trailing whitespace, up to 200 bytes).",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":shape"),
                &["Id", "Shape"],
                "A number for what's written in node `Id`: its kind and, in order, its children's shapes, or a leaf's text. Two nodes in a file with the same shape are the same code as written, whatever their spacing.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":decl_node"),
                &["S", "Id"],
                "Symbol `S` (a declaration or the file itself) corresponds to syntax node `Id`.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":call"),
                &["S", "Callee", "Arguments", "File", "Line"],
                "A call in `S`, by its callee as written and how many arguments it's given.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":argument"),
                &["S", "Callee", "Label", "File", "Line"],
                "A labeled or named argument of a call (or attribute) to `Callee`, on the call's line.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":import"),
                &["File", "Path", "Line"],
                "An import, by the path it names.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":inherits"),
                &["S", "Name", "Line"],
                "A base type, protocol or extended type of `S`, as written.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":comment"),
                &["C", "Kind", "Text", "File", "Line"],
                "Each comment, by its kind: `line`, `block` or `doc`. Its text is without its delimiters, trimmed.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":comment_word"),
                &["C", "Word"],
                "The words of comment `C`'s text, lowercased, split where an identifier's case changes.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":comment_code_word"),
                &["C", "Word"],
                "The words of the first line of the code right after comment `C`, outside strings.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":comment_beside"),
                &["C", "Side"],
                "Something is written beside comment `C`: `before` it on its first line, or `after` it on its last.",
            ),
            $crate::facts::__Relation::new(
                concat!($prefix, ":comment_run"),
                &["C", "Next"],
                "Comment `Next` follows comment `C` with nothing but whitespace between.",
            ),
            $($extra,)*
        ]
    };
}

/// Relation names for one language prefix, avoiding repeated `format!` allocations.
pub struct RelNames {
    prefix: &'static str,
    syntax: &'static [semguard_graph::Relation],
}

impl RelNames {
    #[must_use]
    pub const fn for_frontend<F: Frontend>() -> Self {
        Self {
            prefix: F::PREFIX,
            syntax: F::SYNTAX,
        }
    }

    #[must_use]
    pub fn of(&self, suffix: &str) -> &'static str {
        for rel in self.syntax {
            if let Some(rest) = rel.name.strip_prefix(self.prefix)
                && let Some(rest) = rest.strip_prefix(':')
                && rest == suffix
            {
                return rel.name;
            }
        }
        panic!("relation `{}:{suffix}` not declared", self.prefix)
    }

    fn optional(&self, suffix: &str) -> Option<&'static str> {
        self.syntax.iter().find_map(|rel| {
            let rest = rel.name.strip_prefix(self.prefix)?.strip_prefix(':')?;
            (rest == suffix).then_some(rel.name)
        })
    }
}

/// Header facts emitted for one file before its syntax tree: `file_num`, `decl_nums`,
/// `definitions`, and the language's relation names.
pub struct FileHeader {
    pub rels: RelNames,
    pub file_num: FactId,
    pub decl_nums: Vec<FactId>,
    pub definitions: Vec<(Arc<str>, u32)>,
}

/// Emits a file's core/summary/comment header facts straight into `builder`, returning
/// the interned `file_num`, per-decl `decl_nums`, and `(symbol, line)` definitions.
pub fn emit_header<F: Frontend>(
    builder: &mut NumberedFactsBuilder,
    path: &str,
    summary: &FileSummary,
) -> FileHeader {
    let mut tracked = TrackedBuilder::new(builder, None);
    emit_header_in::<F>(&mut tracked, path, summary)
}

fn emit_header_in<F: Frontend>(
    builder: &mut TrackedBuilder<'_>,
    path: &str,
    summary: &FileSummary,
) -> FileHeader {
    let rels = RelNames::for_frontend::<F>();
    let file_arc: Arc<str> = path.into();
    let file_num = builder.str(path);
    builder.push(rels.of("file"), &[file_num]);

    let decl_ids = ids::decls(path, &summary.decls);
    let mut definitions = Vec::with_capacity(decl_ids.len() + 1);
    definitions.push((Arc::clone(&file_arc), 1));
    let mut decl_nums = Vec::with_capacity(decl_ids.len());
    for (id, decl) in decl_ids.iter().zip(&summary.decls) {
        decl_nums.push(builder.str(id));
        definitions.push((Arc::clone(id), decl.line));
    }

    emit_declarations::<F>(builder, &rels, path, file_num, &decl_nums, summary);
    emit_summary_facts(builder, &rels, file_num, &decl_nums, summary);
    emit_comments(builder, &rels, path, file_num, summary);

    FileHeader {
        rels,
        file_num,
        decl_nums,
        definitions,
    }
}

/// Emits a tree-sitter file's summary header facts + full CST small facts straight into
/// [`NumberedFacts`], returning the numbered store and `(symbol_id, line)` definitions.
#[cfg(feature = "tree-sitter")]
#[must_use]
pub fn numbered<F: Frontend>(
    path: &str,
    summary: &FileSummary,
    tree: &Tree,
    text: &str,
    language: &Language,
) -> (NumberedFacts, Vec<(Arc<str>, u32)>) {
    numbered_with::<F>(path, summary, tree, text, language, &[])
}

/// [`numbered`], keeping the whole text of the nodes of kinds `whole`, children and all
/// (see [`crate::grammar::Grammar::WHOLE_TEXT`]).
#[cfg(feature = "tree-sitter")]
#[must_use]
pub fn numbered_with<F: Frontend>(
    path: &str,
    summary: &FileSummary,
    tree: &Tree,
    text: &str,
    language: &Language,
    whole: &[&str],
) -> (NumberedFacts, Vec<(Arc<str>, u32)>) {
    let mut builder = NumberedFactsBuilder::new();
    let mut tracked = TrackedBuilder::new(&mut builder, None);
    let header = emit_header_in::<F>(&mut tracked, path, summary);
    let cst = CstInput {
        rels: &header.rels,
        file_num: header.file_num,
        decl_nums: &header.decl_nums,
        summary,
        tree,
        text,
        language,
        whole,
    };
    emit_cst(&mut tracked, &cst);
    (builder.finish(), header.definitions)
}

/// Full-AST numbered facts paired with `(symbol_id, line)` definitions and the 64-bit
/// [`str_hash`] set of every emitted string.
pub type NumberedWithStrings = (NumberedFacts, Vec<(Arc<str>, u32)>, FxHashSet<u64>);

/// Like [`numbered_with`], also returning the 64-bit [`str_hash`] set of every string
/// emitted into the numbered facts so rules whose required constants are absent can be
/// skipped without invoking Datalog.
#[cfg(feature = "tree-sitter")]
#[must_use]
pub fn numbered_with_strings<F: Frontend>(
    path: &str,
    summary: &FileSummary,
    tree: &Tree,
    text: &str,
    language: &Language,
    whole: &[&str],
) -> NumberedWithStrings {
    let mut builder = NumberedFactsBuilder::new();
    let mut hashes = FxHashSet::default();
    let mut tracked = TrackedBuilder::new(&mut builder, Some(&mut hashes));
    let header = emit_header_in::<F>(&mut tracked, path, summary);
    let cst = CstInput {
        rels: &header.rels,
        file_num: header.file_num,
        decl_nums: &header.decl_nums,
        summary,
        tree,
        text,
        language,
        whole,
    };
    emit_cst(&mut tracked, &cst);
    (builder.finish(), header.definitions, hashes)
}

#[derive(Default)]
struct DeclBuffers {
    params_count: Vec<FactId>,
    param_rows: Vec<FactId>,
    returns_rows: Vec<FactId>,
    modifier_rows: Vec<FactId>,
    namespace_rows: Vec<FactId>,
}

fn scope_num(decl: Option<u32>, file_num: FactId, decl_nums: &[FactId]) -> FactId {
    decl.map_or(file_num, |ix| decl_nums[ix as usize])
}

fn emit_declarations<F: Frontend>(
    builder: &mut TrackedBuilder<'_>,
    rels: &RelNames,
    path: &str,
    file_num: FactId,
    decl_nums: &[FactId],
    summary: &FileSummary,
) {
    let file_kind = builder.str(<F::Scopes as crate::resolve::Scopes>::FILE);
    let base = builder.str(base_name(path));
    let one = builder.u32(1);

    let mut symbols = Vec::with_capacity((summary.decls.len() + 1) * 3);
    let mut parents = Vec::with_capacity(summary.decls.len() * 2);
    let mut module_of = Vec::with_capacity(summary.decls.len() * 2);
    let mut defined_at = Vec::with_capacity((summary.decls.len() + 1) * 3);
    let mut lines = Vec::with_capacity(summary.decls.len() * 2);
    let mut details = DeclBuffers::default();

    symbols.extend_from_slice(&[file_num, file_kind, base]);
    defined_at.extend_from_slice(&[file_num, file_num, one]);

    for (ix, decl) in summary.decls.iter().enumerate() {
        let id = decl_nums[ix];
        let kind = builder.str(decl.kind.as_str());
        let name = builder.str(&decl.name);
        let parent = scope_num(decl.parent, file_num, decl_nums);
        let line = builder.u32(decl.line);
        let span_lines = builder.u32(decl.lines);

        symbols.extend_from_slice(&[id, kind, name]);
        parents.extend_from_slice(&[id, parent]);
        module_of.extend_from_slice(&[id, file_num]);
        defined_at.extend_from_slice(&[id, file_num, line]);
        lines.extend_from_slice(&[id, span_lines]);

        emit_decl_details(builder, id, decl, &mut details);
    }

    builder.extend_rows("symbol", 3, &symbols);
    builder.extend_rows("parent", 2, &parents);
    builder.extend_rows("module_of", 2, &module_of);
    builder.extend_rows("defined_at", 3, &defined_at);
    builder.extend_rows(rels.of("lines"), 2, &lines);
    builder.extend_rows(rels.of("params"), 2, &details.params_count);
    builder.extend_rows(rels.of("param"), 4, &details.param_rows);
    builder.extend_rows(rels.of("returns"), 2, &details.returns_rows);
    builder.extend_rows(rels.of("modifier"), 2, &details.modifier_rows);
    if !details.namespace_rows.is_empty()
        && let Some(ns_rel) = rels.optional("namespace")
    {
        builder.extend_rows(ns_rel, 2, &details.namespace_rows);
    }
}

fn emit_decl_details(
    builder: &mut TrackedBuilder<'_>,
    id: FactId,
    decl: &Decl,
    out: &mut DeclBuffers,
) {
    if is_callable(decl.kind) {
        let count = builder.u32(u32::try_from(decl.params.len()).unwrap_or(u32::MAX));
        out.params_count.extend_from_slice(&[id, count]);
        for (index, param) in (0u32..).zip(&decl.params) {
            let ix_num = builder.u32(index);
            let p_name = builder.str(&param.name);
            let p_ty = builder.str(&param.ty);
            out.param_rows
                .extend_from_slice(&[id, ix_num, p_name, p_ty]);
        }
    }
    if let Some(returns) = &decl.returns {
        let ret = builder.str(returns);
        out.returns_rows.extend_from_slice(&[id, ret]);
    }
    for modifier in &decl.modifiers {
        let m = builder.str(modifier);
        out.modifier_rows.extend_from_slice(&[id, m]);
    }
    if let Some(namespace) = &decl.namespace {
        let ns = builder.str(namespace);
        out.namespace_rows.extend_from_slice(&[id, ns]);
    }
}

fn emit_summary_facts(
    builder: &mut TrackedBuilder<'_>,
    rels: &RelNames,
    file_num: FactId,
    decl_nums: &[FactId],
    summary: &FileSummary,
) {
    let mut call_rows = Vec::with_capacity(summary.callees.len() * 5);
    for call in &summary.callees {
        let scope = scope_num(call.scope, file_num, decl_nums);
        let callee = builder.str(&call.callee);
        let args = builder.u32(call.arguments);
        let line = builder.u32(call.line);
        call_rows.extend_from_slice(&[scope, callee, args, file_num, line]);
    }
    builder.extend_rows(rels.of("call"), 5, &call_rows);

    let mut arg_rows = Vec::with_capacity(summary.arguments.len() * 5);
    for arg in &summary.arguments {
        let scope = scope_num(arg.scope, file_num, decl_nums);
        let callee = builder.str(&arg.callee);
        let label = builder.str(&arg.label);
        let line = builder.u32(arg.line);
        arg_rows.extend_from_slice(&[scope, callee, label, file_num, line]);
    }
    builder.extend_rows(rels.of("argument"), 5, &arg_rows);

    let mut import_rows = Vec::with_capacity(summary.imports.len() * 3);
    for import in &summary.imports {
        let dots = ".".repeat(import.level as usize);
        let path = format!("{dots}{}", import.path.join("."));
        let p = builder.str(&path);
        let line = builder.u32(import.line);
        import_rows.extend_from_slice(&[file_num, p, line]);
    }
    builder.extend_rows(rels.of("import"), 3, &import_rows);

    let mut inherits_rows = Vec::new();
    for name in summary.refs.iter().filter(|r| r.kind == NameUse::Inherit) {
        let scope = scope_num(name.scope, file_num, decl_nums);
        let target = builder.str(&name.path.join("."));
        let line = builder.u32(name.line);
        inherits_rows.extend_from_slice(&[scope, target, line]);
    }
    builder.extend_rows(rels.of("inherits"), 3, &inherits_rows);
}

fn emit_comments(
    builder: &mut TrackedBuilder<'_>,
    rels: &RelNames,
    path: &str,
    file_num: FactId,
    summary: &FileSummary,
) {
    if summary.comments.is_empty() {
        return;
    }
    let ids: Vec<FactId> = (0..summary.comments.len())
        .map(|n| builder.str(&format!("{path}~c{n}")))
        .collect();
    let before = builder.str("before");
    let after = builder.str("after");

    let mut comment_rows = Vec::with_capacity(summary.comments.len() * 5);
    let mut word_rows = Vec::new();
    let mut beside_rows = Vec::new();
    let mut run_rows = Vec::new();
    let mut code_word_rows = Vec::new();

    for (n, (comment, &id)) in summary.comments.iter().zip(&ids).enumerate() {
        let kind = builder.str(comment.kind.as_str());
        let text = builder.str(&comment.text);
        let line = builder.u32(comment.line);
        comment_rows.extend_from_slice(&[id, kind, text, file_num, line]);

        for word in semguard_graph::words(&comment.text) {
            let w = builder.str(&word);
            word_rows.extend_from_slice(&[id, w]);
        }
        let placement = &comment.placement;
        if placement.text_before {
            beside_rows.extend_from_slice(&[id, before]);
        }
        if placement.text_after {
            beside_rows.extend_from_slice(&[id, after]);
        }
        if placement.runs_on
            && let Some(&next) = ids.get(n + 1)
        {
            run_rows.extend_from_slice(&[id, next]);
        }
        if let Some(code) = placement.code.as_deref() {
            for word in semguard_graph::code_words(code) {
                let w = builder.str(&word);
                code_word_rows.extend_from_slice(&[id, w]);
            }
        }
    }

    builder.extend_rows(rels.of("comment"), 5, &comment_rows);
    builder.extend_rows(rels.of("comment_word"), 2, &word_rows);
    builder.extend_rows(rels.of("comment_beside"), 2, &beside_rows);
    builder.extend_rows(rels.of("comment_run"), 2, &run_rows);
    builder.extend_rows(rels.of("comment_code_word"), 2, &code_word_rows);
}

#[cfg(feature = "tree-sitter")]
struct CstTables<'a> {
    language: &'a Language,
    empty: FactId,
    kind_nums: Vec<Option<FactId>>,
    is_keyword: Vec<bool>,
    /// Kinds whose whole text is kept, children and all.
    is_whole: Vec<bool>,
    field_nums: Vec<Option<FactId>>,
}

#[cfg(feature = "tree-sitter")]
impl CstTables<'_> {
    /// `node`'s kind, as `L:node` names it: what the parser couldn't read is an `ERROR`.
    /// Interned lazily so the file's dictionary only holds node kinds that actually appear.
    fn kind_of(
        &mut self,
        builder: &mut TrackedBuilder<'_>,
        node: &tree_sitter::Node<'_>,
    ) -> FactId {
        if node.is_error() {
            return builder.str("ERROR");
        }
        let id = usize::from(node.kind_id());
        if let Some(slot) = self.kind_nums.get_mut(id) {
            if let Some(num) = *slot {
                return num;
            }
            let num = self
                .language
                .node_kind_for_id(node.kind_id())
                .map_or(self.empty, |kind| builder.str(kind));
            *slot = Some(num);
            num
        } else {
            self.empty
        }
    }

    /// Interns `field_id` lazily so the file's dictionary only holds field names that appear.
    fn field_of(&mut self, builder: &mut TrackedBuilder<'_>, field_id: usize) -> FactId {
        if field_id == 0 {
            return self.empty;
        }
        if let Some(slot) = self.field_nums.get_mut(field_id) {
            if let Some(num) = *slot {
                return num;
            }
            let num = u16::try_from(field_id)
                .ok()
                .and_then(|raw| self.language.field_name_for_id(raw))
                .map_or(self.empty, |name| builder.str(name));
            *slot = Some(num);
            num
        } else {
            self.empty
        }
    }

    /// Whether `node`'s text is kept: a leaf's, an `ERROR`'s (what the parser couldn't
    /// read is only text), and that of a kind the grammar keeps whole.
    fn keeps_text(&self, node: &tree_sitter::Node<'_>, children: u32) -> bool {
        children == 0
            || node.is_error()
            || self
                .is_whole
                .get(usize::from(node.kind_id()))
                .copied()
                .unwrap_or(false)
    }
}

#[cfg(feature = "tree-sitter")]
fn build_tables<'a>(
    builder: &mut TrackedBuilder<'_>,
    language: &'a Language,
    whole: &[&str],
) -> CstTables<'a> {
    let empty = builder.str("");
    let kind_count = language.node_kind_count();
    let kind_nums = vec![None; kind_count];
    let mut is_keyword = vec![false; kind_count];
    let mut is_whole = vec![false; kind_count];
    for id in 0..kind_count {
        if let Ok(raw) = u16::try_from(id)
            && let Some(kind) = language.node_kind_for_id(raw)
        {
            is_whole[id] = language.node_kind_is_named(raw) && whole.contains(&kind);
            is_keyword[id] = !language.node_kind_is_named(raw)
                && !kind.is_empty()
                && !matches!(
                    kind,
                    "(" | ")" | "{" | "}" | "[" | "]" | "," | ";" | ":" | "." | "\"" | "'" | "`"
                );
        }
    }
    let field_count = language.field_count();
    let mut field_nums = vec![None; field_count + 1];
    field_nums[0] = Some(empty);
    CstTables {
        language,
        empty,
        kind_nums,
        is_keyword,
        is_whole,
        field_nums,
    }
}

#[cfg(feature = "tree-sitter")]
struct CstInput<'a> {
    rels: &'a RelNames,
    file_num: FactId,
    decl_nums: &'a [FactId],
    summary: &'a FileSummary,
    tree: &'a Tree,
    text: &'a str,
    language: &'a Language,
    whole: &'a [&'a str],
}

#[cfg(feature = "tree-sitter")]
fn emit_cst(builder: &mut TrackedBuilder<'_>, input: &CstInput<'_>) {
    let mut tables = build_tables(builder, input.language, input.whole);
    let mut decl_by_span: FxHashMap<(u32, u32), Vec<FactId>> = FxHashMap::default();
    for (decl, &sym_num) in input.summary.decls.iter().zip(input.decl_nums) {
        if decl.bytes != (0, 0) {
            decl_by_span.entry(decl.bytes).or_default().push(sym_num);
        }
    }

    let est_nodes = (input.text.len() / 12).max(16);
    let mut nodes_buf: Vec<FactId> = Vec::with_capacity(est_nodes * 5);
    let mut parents_buf: Vec<FactId> = Vec::with_capacity(est_nodes * 4);
    let mut texts_buf: Vec<FactId> = Vec::with_capacity(est_nodes * 2);
    let mut decl_nodes_buf: Vec<FactId> = Vec::with_capacity((input.summary.decls.len() + 1) * 2);
    let mut shapes_buf: Vec<FactId> = Vec::with_capacity(est_nodes * 2);
    let mut lines_buf: Vec<FactId> = Vec::new();
    let mut stack: Vec<Frame> = Vec::with_capacity(64);
    let mut next_id = 1u32;
    let mut cursor = input.tree.root_node().walk();

    'walk: loop {
        let node = cursor.node();
        let kind_id = usize::from(node.kind_id());
        let field_id = cursor.field_id().map_or(0usize, |f| usize::from(f.get()));
        // A node the parser made up to recover from an error (`MISSING`) isn't written.
        let emit = !node.is_missing()
            && (node.is_named()
                || field_id != 0
                || tables.is_keyword.get(kind_id).copied().unwrap_or(false));

        if emit {
            let id = builder.u32(next_id);
            next_id += 1;
            let kind_num = tables.kind_of(builder, &node);
            let line =
                builder.u32(u32::try_from(node.start_position().row + 1).unwrap_or(u32::MAX));
            let end_line =
                builder.u32(u32::try_from(node.end_position().row + 1).unwrap_or(u32::MAX));
            let children_u32 = written_children(&node);
            let children = builder.u32(children_u32);
            nodes_buf.extend_from_slice(&[id, kind_num, line, end_line, children]);

            if let Some(parent) = stack.last_mut() {
                parent.shape = fold_gap(parent.shape, input.text, parent.read, node.start_byte());
                let child_ix = builder.u32(parent.children);
                parent.children += 1;
                let field_num = tables.field_of(builder, field_id);
                parents_buf.extend_from_slice(&[id, parent.id, field_num, child_ix]);
            } else {
                decl_nodes_buf.extend_from_slice(&[input.file_num, id]);
            }

            let span = (
                u32::try_from(node.start_byte()).unwrap_or(u32::MAX),
                u32::try_from(node.end_byte()).unwrap_or(u32::MAX),
            );
            if let Some(syms) = decl_by_span.remove(&span) {
                for sym_num in syms {
                    decl_nodes_buf.extend_from_slice(&[sym_num, id]);
                }
            }
            let mut shape = mix(SHAPE_SEED, u64::from(node.kind_id()));
            let mut read = node.start_byte();
            if tables.keeps_text(&node, children_u32)
                && let Some(written) = input.text.get(node.byte_range())
            {
                // A leaf's trailing spaces are what's written (`" "` isn't `"  "`); the end
                // of its line isn't.
                shape = mix(shape, text_hash(written.trim_end_matches(['\r', '\n'])));
                read = node.end_byte();
                let trimmed = written.trim_end();
                let first = node.start_position().row + 1;
                emit_leaf_text(builder, id, first, trimmed, &mut texts_buf, &mut lines_buf);
            }

            stack.push(Frame {
                id,
                children: 0,
                shape,
                read,
                end: node.end_byte(),
            });
            if cursor.goto_first_child() {
                continue;
            }
            finish_frame(builder, &mut stack, &mut shapes_buf, input.text);
        }
        loop {
            if cursor.goto_next_sibling() {
                continue 'walk;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
            finish_frame(builder, &mut stack, &mut shapes_buf, input.text);
        }
    }
    while !stack.is_empty() {
        finish_frame(builder, &mut stack, &mut shapes_buf, input.text);
    }

    builder.extend_rows(input.rels.of("node"), 5, &nodes_buf);
    builder.extend_rows(input.rels.of("parent"), 4, &parents_buf);
    builder.extend_rows(input.rels.of("text"), 2, &texts_buf);
    builder.extend_rows(input.rels.of("text_line"), 3, &lines_buf);
    builder.extend_rows(input.rels.of("shape"), 2, &shapes_buf);
    builder.extend_rows(input.rels.of("decl_node"), 2, &decl_nodes_buf);
}

/// How many of `node`'s named children are written: not those the parser made up to recover
/// from an error (`MISSING`), which have no text and aren't emitted.
#[cfg(feature = "tree-sitter")]
fn written_children(node: &tree_sitter::Node<'_>) -> u32 {
    let count = if node.has_error() {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .filter(|child| !child.is_missing())
            .count()
    } else {
        node.named_child_count()
    };
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// A leaf's text, starting on line `first`: in `L:text` if it's on one line, or each of its
/// lines in `L:text_line`. A line past [`MAX_TEXT`] bytes, or [`MAX_LINE`] in a leaf of
/// several lines, isn't kept.
#[cfg(feature = "tree-sitter")]
fn emit_leaf_text(
    builder: &mut TrackedBuilder<'_>,
    id: FactId,
    first: usize,
    text: &str,
    texts: &mut Vec<FactId>,
    lines: &mut Vec<FactId>,
) {
    if !text.contains('\n') {
        if text.len() <= MAX_TEXT {
            texts.extend_from_slice(&[id, builder.str(text)]);
        }
        return;
    }
    for (offset, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.trim_start().is_empty() || line.len() > MAX_LINE {
            continue;
        }
        let at = builder.u32(u32::try_from(first + offset).unwrap_or(u32::MAX));
        lines.extend_from_slice(&[id, at, builder.str(line)]);
    }
}

/// An emitted node whose children are being walked: its id, how many of its children
/// have been emitted, its shape so far, and how far into the file its text is folded into
/// that shape, up to where it ends.
#[cfg(feature = "tree-sitter")]
struct Frame {
    id: FactId,
    children: u32,
    shape: u64,
    read: usize,
    end: usize,
}

/// Where every shape starts.
#[cfg(feature = "tree-sitter")]
const SHAPE_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

/// `shape` with `value` folded in, so the order values come in matters.
#[cfg(feature = "tree-sitter")]
fn mix(shape: u64, value: u64) -> u64 {
    (shape.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95)
}

/// The hash of a leaf's text.
#[cfg(feature = "tree-sitter")]
fn text_hash(text: &str) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = FxHasher::default();
    hasher.write(text.as_bytes());
    hasher.finish()
}

/// `shape` with the text written between `from` and `to` folded in, unless it's only
/// spaces: what a grammar leaves out of a node's children, such as an operator it doesn't
/// name or a string's text between its escapes (D's `"\\u%04X"`), is still what's written.
#[cfg(feature = "tree-sitter")]
fn fold_gap(shape: u64, text: &str, from: usize, to: usize) -> u64 {
    match text.get(from..to).map(str::trim) {
        Some(gap) if !gap.is_empty() => mix(shape, text_hash(gap)),
        _ => shape,
    }
}

/// Pops the innermost node, all of whose children have been walked: records its shape, and
/// folds it into its parent's.
#[cfg(feature = "tree-sitter")]
fn finish_frame(
    builder: &mut TrackedBuilder<'_>,
    stack: &mut Vec<Frame>,
    shapes: &mut Vec<FactId>,
    text: &str,
) {
    let Some(frame) = stack.pop() else {
        return;
    };
    let shape = fold_gap(frame.shape, text, frame.read, frame.end);
    let shape = mix(shape, u64::from(frame.children));
    let number = builder.int(i64::from_ne_bytes(shape.to_ne_bytes()));
    shapes.extend_from_slice(&[frame.id, number]);
    if let Some(parent) = stack.last_mut() {
        parent.shape = mix(parent.shape, shape);
        parent.read = frame.end;
    }
}

/// Converts `numbered` into a [`semguard_graph::FactSet`] for frontend `F` (used for
/// `semguard facts --file`).
#[must_use]
pub fn to_fact_set_for<F: Frontend>(numbered: NumberedFacts) -> semguard_graph::FactSet {
    let storage = InMemoryStorage::from_numbered(numbered);
    let mut out = semguard_graph::FactSet::new();
    let mut lookup: FxHashMap<&str, &'static str> = FxHashMap::default();
    for rel in semguard_graph::CORE_RELATIONS
        .iter()
        .chain(F::SYNTAX.iter())
    {
        lookup.insert(rel.name, rel.name);
    }
    let names: Vec<String> = storage.predicates().map(str::to_owned).collect();
    for name in &names {
        let Some(&static_name) = lookup.get(name.as_str()) else {
            continue;
        };
        decode_relation(&storage, name, static_name, &mut out);
    }
    out
}

fn decode_relation(
    storage: &InMemoryStorage,
    name: &str,
    static_name: &'static str,
    out: &mut semguard_graph::FactSet,
) {
    for arity in 1..=6 {
        let pattern = vec![None; arity];
        for row in storage.scan(name, &pattern) {
            let values = row
                .iter()
                .map(|value| match value {
                    Value::String(text) => semguard_graph::FactValue::Str(Arc::clone(text)),
                    Value::Integer(n) => semguard_graph::FactValue::Int(*n),
                })
                .collect();
            out.insert(static_name, values);
        }
    }
}
