//! Full-AST small facts for Spock (`.spock`), emitted into [`datafox::NumberedFacts`].

use std::sync::Arc;

use datafox::{FactId, NumberedFactsBuilder};
use rustc_hash::FxHashMap;
use semguard_graph::comments::Lines;
use semguard_lang::ast::{MAX_TEXT, emit_header};
use semguard_lang::{FileSummary, NumberedFile};
use spock_syntax::Span;
use spock_syntax::ast::{
    AnyBody, Block, Expr, ExprKind, File, FnItem, FnKind, Item, ModelEntry, Quant, Stmt,
};

use super::Spock;

/// A parsed `.spock` file kept between Step 1 and Step 3.
#[derive(Debug)]
pub struct ParsedSpock {
    text: Arc<str>,
    file: Option<File>,
    error: Option<String>,
}

impl ParsedSpock {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match spock_syntax::parse(text) {
            Ok(file) => Self {
                text: Arc::from(text),
                file: Some(file),
                error: None,
            },
            Err(diag) => Self {
                text: Arc::from(text),
                file: None,
                error: Some(diag.message),
            },
        }
    }

    #[must_use]
    pub fn file(&self) -> Option<&File> {
        self.file.as_ref()
    }

    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[must_use]
    pub fn to_numbered(&self, path: &str, summary: &FileSummary) -> NumberedFile {
        numbered(path, summary, self)
    }
}

#[must_use]
pub fn numbered(path: &str, summary: &FileSummary, parsed: &ParsedSpock) -> NumberedFile {
    let mut builder = NumberedFactsBuilder::new();
    let header = emit_header::<Spock>(&mut builder, path, summary);
    let mut decl_by_span: FxHashMap<(u32, u32), Vec<FactId>> = FxHashMap::default();
    for (decl, &sym_num) in summary.decls.iter().zip(&header.decl_nums) {
        if decl.bytes != (0, 0) {
            decl_by_span.entry(decl.bytes).or_default().push(sym_num);
        }
    }
    let lines = Lines::of(&parsed.text);
    let mut emitter = Emitter {
        builder: &mut builder,
        text: &parsed.text,
        lines: &lines,
        decl_by_span,
        nodes: Vec::new(),
        parents: Vec::new(),
        texts: Vec::new(),
        decl_nodes: Vec::new(),
        next_id: 1,
    };

    if let Some(file) = parsed.file() {
        let root = emitter.push_node(
            "file",
            Span::new(0, parsed.text.len()),
            file.items.len(),
            None,
        );
        emitter
            .decl_nodes
            .extend_from_slice(&[header.file_num, root]);
        for (idx, item) in file.items.iter().enumerate() {
            emitter.emit_item(item, ParentEdge::new(root, "item", idx));
        }
    }

    let nodes = emitter.nodes;
    let parents = emitter.parents;
    let texts = emitter.texts;
    let decl_nodes = emitter.decl_nodes;
    builder.extend_rows(header.rels.of("node"), 5, &nodes);
    builder.extend_rows(header.rels.of("parent"), 4, &parents);
    builder.extend_rows(header.rels.of("text"), 2, &texts);
    builder.extend_rows(header.rels.of("decl_node"), 2, &decl_nodes);

    (builder.finish(), header.definitions)
}

#[derive(Clone, Copy)]
struct ParentEdge<'a> {
    parent: FactId,
    field: &'a str,
    index: u32,
}

impl<'a> ParentEdge<'a> {
    fn new(parent: FactId, field: &'a str, index: usize) -> Self {
        Self {
            parent,
            field,
            index: u32::try_from(index).unwrap_or(u32::MAX),
        }
    }
}

struct Emitter<'a> {
    builder: &'a mut NumberedFactsBuilder,
    text: &'a str,
    lines: &'a Lines,
    decl_by_span: FxHashMap<(u32, u32), Vec<FactId>>,
    nodes: Vec<FactId>,
    parents: Vec<FactId>,
    texts: Vec<FactId>,
    decl_nodes: Vec<FactId>,
    next_id: u32,
}

impl Emitter<'_> {
    fn push_node(
        &mut self,
        kind: &str,
        span: Span,
        children: usize,
        edge: Option<ParentEdge<'_>>,
    ) -> FactId {
        let id = self.builder.u32(self.next_id);
        self.next_id += 1;
        let kind_id = self.builder.str(kind);
        let lo = span.lo as usize;
        let hi = span.hi as usize;
        let line = self.builder.u32(self.lines.line_of(lo));
        let end_line = self
            .builder
            .u32(self.lines.line_of(hi.saturating_sub(1).max(lo)));
        let child_n = self
            .builder
            .u32(u32::try_from(children).unwrap_or(u32::MAX));
        self.nodes
            .extend_from_slice(&[id, kind_id, line, end_line, child_n]);
        if let Some(edge) = edge {
            let f = self.builder.str(edge.field);
            let idx = self.builder.u32(edge.index);
            self.parents.extend_from_slice(&[id, edge.parent, f, idx]);
        }
        let key = (span.lo, span.hi);
        if let Some(syms) = self.decl_by_span.get(&key) {
            for &sym in syms {
                self.decl_nodes.extend_from_slice(&[sym, id]);
            }
        }
        if children == 0 && hi <= self.text.len() && lo <= hi {
            let slice = &self.text[lo..hi];
            if slice.len() <= MAX_TEXT && !slice.is_empty() {
                let t = self.builder.str(slice);
                self.texts.extend_from_slice(&[id, t]);
            }
        }
        id
    }

    fn push_leaf(&mut self, kind: &str, span: Span, text: &str, edge: ParentEdge<'_>) {
        let id = self.push_node(kind, span, 0, Some(edge));
        if text.len() <= MAX_TEXT && !text.is_empty() && span.lo == span.hi {
            let t = self.builder.str(text);
            self.texts.extend_from_slice(&[id, t]);
        }
    }

    fn emit_item(&mut self, item: &Item, edge: ParentEdge<'_>) {
        match item {
            Item::Use(u) => {
                let id = self.push_node("use_item", u.span, 1, Some(edge));
                self.push_leaf(
                    "path",
                    u.module.span,
                    &u.module.text(),
                    ParentEdge::new(id, "module", 0),
                );
            }
            Item::Const(c) => {
                let n = usize::from(c.value.is_some()) + 1;
                let id = self.push_node("const_item", c.span, n, Some(edge));
                self.push_leaf(
                    "ident",
                    c.name.span,
                    &c.name.text,
                    ParentEdge::new(id, "name", 0),
                );
                if let Some(expr) = &c.value {
                    self.emit_expr(expr, ParentEdge::new(id, "value", 1));
                }
            }
            Item::Type(t) => {
                let id = self.push_node("type_item", t.span, 1, Some(edge));
                self.push_leaf(
                    "ident",
                    t.name.span,
                    &t.name.text,
                    ParentEdge::new(id, "name", 0),
                );
            }
            Item::Struct(s) => {
                let id = self.push_node("struct_item", s.span, s.fields.len() + 1, Some(edge));
                self.push_leaf(
                    "ident",
                    s.name.span,
                    &s.name.text,
                    ParentEdge::new(id, "name", 0),
                );
                for (i, f) in s.fields.iter().enumerate() {
                    self.push_leaf(
                        "field",
                        f.span,
                        &f.name.text,
                        ParentEdge::new(id, "field", i + 1),
                    );
                }
            }
            Item::Trait(tr) => self.emit_trait(tr, edge),
            Item::Impl(imp) => self.emit_impl(imp, edge),
            Item::Fn(func) => self.emit_fn(func, edge),
            Item::Spec(spec) => {
                self.emit_model_block(
                    "spec_item",
                    &spec.name.text,
                    spec.name.span,
                    spec.span,
                    &spec.entries,
                    edge,
                );
            }
            Item::Model(model) => {
                self.emit_model_block(
                    "model_item",
                    &model.name.text,
                    model.name.span,
                    model.span,
                    &model.entries,
                    edge,
                );
            }
        }
    }

    fn emit_trait(&mut self, tr: &spock_syntax::ast::TraitItem, edge: ParentEdge<'_>) {
        let id = self.push_node("trait_item", tr.span, tr.items.len() + 1, Some(edge));
        self.push_leaf(
            "ident",
            tr.name.span,
            &tr.name.text,
            ParentEdge::new(id, "name", 0),
        );
        for (i, method) in tr.items.iter().enumerate() {
            let kind = match method.kind {
                FnKind::Fn => "fn_item",
                FnKind::Action => "action_item",
            };
            let mid = self.push_node(
                kind,
                method.span,
                1,
                Some(ParentEdge::new(id, "item", i + 1)),
            );
            self.push_leaf(
                "ident",
                method.name.span,
                &method.name.text,
                ParentEdge::new(mid, "name", 0),
            );
        }
    }

    fn emit_impl(&mut self, imp: &spock_syntax::ast::ImplItem, edge: ParentEdge<'_>) {
        let has_trait = imp.trait_path.is_some();
        let id = self.push_node(
            "impl_item",
            imp.span,
            imp.items.len() + 1 + usize::from(has_trait),
            Some(edge),
        );
        let mut child = 0;
        if let Some(trait_path) = &imp.trait_path {
            self.push_leaf(
                "path",
                trait_path.span,
                &trait_path.text(),
                ParentEdge::new(id, "trait", child),
            );
            child += 1;
        }
        self.push_leaf(
            "ident",
            imp.ty.span,
            &imp.ty.text,
            ParentEdge::new(id, "ty", child),
        );
        child += 1;
        for func in &imp.items {
            self.emit_fn(func, ParentEdge::new(id, "item", child));
            child += 1;
        }
    }

    fn emit_model_block(
        &mut self,
        kind: &str,
        name: &str,
        name_span: Span,
        span: Span,
        entries: &[ModelEntry],
        edge: ParentEdge<'_>,
    ) {
        let id = self.push_node(kind, span, entries.len() + 1, Some(edge));
        self.push_leaf("ident", name_span, name, ParentEdge::new(id, "name", 0));
        for (i, entry) in entries.iter().enumerate() {
            self.emit_model_entry(entry, ParentEdge::new(id, "entry", i + 1));
        }
    }

    fn emit_fn(&mut self, func: &FnItem, edge: ParentEdge<'_>) {
        let kind = match func.kind {
            FnKind::Fn => "fn_item",
            FnKind::Action => "action_item",
        };
        let id = self.push_node(kind, func.span, 2, Some(edge));
        self.push_leaf(
            "ident",
            func.name.span,
            &func.name.text,
            ParentEdge::new(id, "name", 0),
        );
        self.emit_block(&func.body, ParentEdge::new(id, "body", 1));
    }

    fn emit_model_entry(&mut self, entry: &ModelEntry, edge: ParentEdge<'_>) {
        match entry {
            ModelEntry::Set { key, value, span } => {
                let id = self.push_node("model_set", *span, 2, Some(edge));
                self.push_leaf("ident", key.span, &key.text, ParentEdge::new(id, "key", 0));
                self.emit_expr(value, ParentEdge::new(id, "value", 1));
            }
            ModelEntry::Const { name, value, span } => {
                let id = self.push_node("model_const", *span, 2, Some(edge));
                self.push_leaf(
                    "ident",
                    name.span,
                    &name.text,
                    ParentEdge::new(id, "name", 0),
                );
                self.emit_expr(value, ParentEdge::new(id, "value", 1));
            }
            ModelEntry::Atoms { ty, span, .. } => {
                let id = self.push_node("model_atoms", *span, 1, Some(edge));
                self.push_leaf("ident", ty.span, &ty.text, ParentEdge::new(id, "ty", 0));
            }
            ModelEntry::Type { ty, span, .. } => {
                let id = self.push_node("model_type", *span, 1, Some(edge));
                self.push_leaf("path", ty.span, &ty.text(), ParentEdge::new(id, "ty", 0));
            }
            ModelEntry::Spec { spec, span } => {
                let id = self.push_node("model_spec", *span, 1, Some(edge));
                self.push_leaf(
                    "path",
                    spec.span,
                    &spec.text(),
                    ParentEdge::new(id, "spec", 0),
                );
            }
            ModelEntry::Refines { span, .. } => {
                self.push_node("model_refines", *span, 0, Some(edge));
            }
        }
    }

    fn emit_block(&mut self, block: &Block, edge: ParentEdge<'_>) {
        let id = self.push_node("block", block.span, block.stmts.len() + 1, Some(edge));
        for (i, stmt) in block.stmts.iter().enumerate() {
            let stmt_edge = Some(ParentEdge::new(id, "stmt", i));
            match stmt {
                Stmt::Let { value, span, .. } => {
                    let sid = self.push_node("let_stmt", *span, 1, stmt_edge);
                    self.emit_expr(value, ParentEdge::new(sid, "value", 0));
                }
                Stmt::Require { cond, span } => {
                    let sid = self.push_node("require_stmt", *span, 1, stmt_edge);
                    self.emit_expr(cond, ParentEdge::new(sid, "cond", 0));
                }
                Stmt::RequireLet { value, span, .. } => {
                    let sid = self.push_node("require_let_stmt", *span, 1, stmt_edge);
                    self.emit_expr(value, ParentEdge::new(sid, "value", 0));
                }
            }
        }
        self.emit_expr(&block.tail, ParentEdge::new(id, "tail", block.stmts.len()));
    }

    fn emit_expr(&mut self, expr: &Expr, edge: ParentEdge<'_>) {
        match &expr.kind {
            ExprKind::Bool(_) => {
                self.push_node("bool", expr.span, 0, Some(edge));
            }
            ExprKind::Int(_) => {
                self.push_node("int", expr.span, 0, Some(edge));
            }
            ExprKind::BitVec(_) => {
                self.push_node("bitvec", expr.span, 0, Some(edge));
            }
            ExprKind::Float(_) => {
                self.push_node("float", expr.span, 0, Some(edge));
            }
            ExprKind::Char(_) => {
                self.push_node("char", expr.span, 0, Some(edge));
            }
            ExprKind::Str(_) => {
                self.push_node("string", expr.span, 0, Some(edge));
            }
            ExprKind::Path(_) => {
                self.push_node("path", expr.span, 0, Some(edge));
            }
            ExprKind::GenericPath { .. } => {
                self.push_node("generic_path", expr.span, 0, Some(edge));
            }
            ExprKind::Hole => {
                self.push_node("hole", expr.span, 0, Some(edge));
            }
            ExprKind::Block(block) => self.emit_block(block, edge),
            _ => self.emit_compound_expr(expr, edge),
        }
    }

    fn emit_any(&mut self, body: &AnyBody, span: Span, edge: ParentEdge<'_>) {
        let children = match body {
            AnyBody::Arms(arms) => arms.len(),
            AnyBody::Block(_) => 1,
        };
        let id = self.push_node("any_expr", span, children, Some(edge));
        match body {
            AnyBody::Arms(arms) => {
                for (i, arm) in arms.iter().enumerate() {
                    self.emit_expr(arm, ParentEdge::new(id, "arm", i));
                }
            }
            AnyBody::Block(block) => {
                self.emit_block(block, ParentEdge::new(id, "body", 0));
            }
        }
    }

    fn emit_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[spock_syntax::ast::Arm],
        span: Span,
        edge: ParentEdge<'_>,
    ) {
        let children = 1 + arms
            .iter()
            .map(|arm| 1 + usize::from(arm.guard.is_some()))
            .sum::<usize>();
        let id = self.push_node("match_expr", span, children, Some(edge));
        self.emit_expr(scrutinee, ParentEdge::new(id, "scrutinee", 0));
        let mut child = 1;
        for arm in arms {
            if let Some(guard) = &arm.guard {
                self.emit_expr(guard, ParentEdge::new(id, "guard", child));
                child += 1;
            }
            self.emit_expr(&arm.body, ParentEdge::new(id, "arm", child));
            child += 1;
        }
    }

    fn emit_compound_expr(&mut self, expr: &Expr, edge: ParentEdge<'_>) {
        match &expr.kind {
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let n = 2 + usize::from(otherwise.is_some());
                let id = self.push_node("if_expr", expr.span, n, Some(edge));
                self.emit_expr(cond, ParentEdge::new(id, "cond", 0));
                self.emit_block(then, ParentEdge::new(id, "then", 1));
                if let Some(alt) = otherwise {
                    self.emit_expr(alt, ParentEdge::new(id, "else", 2));
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.emit_match(scrutinee, arms, expr.span, edge);
            }
            ExprKind::Quant { quant, body, .. } => {
                let kind = match quant {
                    Quant::All => "quant_all",
                    Quant::Exists => "quant_exists",
                    Quant::Choose => "quant_choose",
                };
                let id = self.push_node(kind, expr.span, 1, Some(edge));
                self.emit_block(body, ParentEdge::new(id, "body", 0));
            }
            ExprKind::Call { callee, args } => {
                let id = self.push_node("call_expr", expr.span, args.len() + 1, Some(edge));
                self.emit_expr(callee, ParentEdge::new(id, "callee", 0));
                for (i, arg) in args.iter().enumerate() {
                    self.emit_expr(&arg.value, ParentEdge::new(id, "arg", i + 1));
                }
            }
            ExprKind::Method {
                receiver,
                method,
                args,
            } => {
                let id = self.push_node("method_expr", expr.span, args.len() + 2, Some(edge));
                self.emit_expr(receiver, ParentEdge::new(id, "receiver", 0));
                self.push_leaf(
                    "ident",
                    method.span,
                    &method.text,
                    ParentEdge::new(id, "method", 1),
                );
                for (i, arg) in args.iter().enumerate() {
                    self.emit_expr(&arg.value, ParentEdge::new(id, "arg", i + 2));
                }
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                let id = self.push_node("binary_expr", expr.span, 2, Some(edge));
                self.emit_expr(lhs, ParentEdge::new(id, "lhs", 0));
                self.emit_expr(rhs, ParentEdge::new(id, "rhs", 1));
            }
            ExprKind::Unary { operand, .. } => {
                let id = self.push_node("unary_expr", expr.span, 1, Some(edge));
                self.emit_expr(operand, ParentEdge::new(id, "operand", 0));
            }
            ExprKind::Any { body, .. } => self.emit_any(body, expr.span, edge),
            ExprKind::Within { body, .. } => {
                let id = self.push_node("within_expr", expr.span, 1, Some(edge));
                self.emit_block(body, ParentEdge::new(id, "body", 0));
            }
            ExprKind::Random { name, set, outcome } => {
                let id = self.push_node("random_expr", expr.span, 3, Some(edge));
                self.push_leaf(
                    "ident",
                    name.span,
                    &name.text,
                    ParentEdge::new(id, "name", 0),
                );
                self.emit_expr(set, ParentEdge::new(id, "set", 1));
                self.emit_block(outcome, ParentEdge::new(id, "outcome", 2));
            }
            ExprKind::Seq(items) | ExprKind::Set(items) | ExprKind::Tuple(items) => {
                let id = self.push_node("list_expr", expr.span, items.len(), Some(edge));
                for (i, item) in items.iter().enumerate() {
                    self.emit_expr(item, ParentEdge::new(id, "item", i));
                }
            }
            ExprKind::Closure { body, .. } => {
                let id = self.push_node("closure_expr", expr.span, 1, Some(edge));
                self.emit_expr(body, ParentEdge::new(id, "body", 0));
            }
            ExprKind::Try(inner) => {
                let id = self.push_node("try_expr", expr.span, 1, Some(edge));
                self.emit_expr(inner, ParentEdge::new(id, "expr", 0));
            }
            _ => {
                self.push_node("expr", expr.span, 0, Some(edge));
            }
        }
    }
}
