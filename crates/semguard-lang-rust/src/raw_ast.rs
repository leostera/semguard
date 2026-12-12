//! `Send + Sync` raw `syn` AST snapshot for a freshly parsed Rust file, kept in RAM
//! from Step 1 to Step 3 so changed files are never parsed twice (RFD0024). Never written
//! to disk.

use std::sync::Arc;

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use syn::parse::Parser as _;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;

use crate::syntax::{line, line_end, visibility};

/// Maximum byte length of atomic node text emitted into `rust:text`.
const MAX_TEXT: usize = 200;

/// One AST node's raw metadata.
#[derive(Debug, Clone, Copy)]
pub struct RawNode {
    pub id: u32,
    pub tag: &'static str,
    pub start_line: u32,
    pub end_line: u32,
    pub children: u32,
}

/// One parent-child AST link.
#[derive(Debug, Clone, Copy)]
pub struct RawParent {
    pub id: u32,
    pub parent: u32,
    pub field: &'static str,
    pub index: u32,
}

/// Single-line source text attached to an atomic AST node (byte slice into [`RawAst::text_buf`]).
#[derive(Debug, Clone, Copy)]
pub struct RawText {
    pub id: u32,
    pub start: u32,
    pub end: u32,
}

/// Candidate declaration byte-start recorded for a node (matched against resolved items).
#[derive(Debug, Clone, Copy)]
pub struct DeclByte {
    pub node_id: u32,
    pub byte_start: u32,
}

/// First non-whitespace byte offset immediately after a braced node's opening `{`.
#[derive(Debug, Clone, Copy)]
pub struct OpenComment {
    pub node_id: u32,
    pub first_byte: usize,
}

/// Complete, `Send + Sync` AST snapshot of one Rust file, together with its source text.
#[derive(Debug)]
pub struct RawAst {
    pub root_id: Option<u32>,
    pub nodes: Vec<RawNode>,
    pub parents: Vec<RawParent>,
    pub texts: Vec<RawText>,
    pub text_buf: String,
    pub decl_bytes: Vec<DeclByte>,
    pub open_comments: Vec<OpenComment>,
    pub text: Arc<str>,
}

/// Extracts a [`RawAst`] from an already-parsed [`syn::File`] and its source `text`.
#[must_use]
pub fn extract(file: &syn::File, text: &str) -> RawAst {
    let est = (text.len() / 16).max(16);
    let mut emitter = RawEmitter {
        text,
        nodes: Vec::with_capacity(est),
        parents: Vec::with_capacity(est),
        texts: Vec::with_capacity(est / 3),
        text_buf: String::with_capacity(est * 4),
        decl_bytes: Vec::with_capacity(est / 4),
        open_comments: Vec::new(),
        next_id: 1,
    };
    let total_lines = u32::try_from(text.lines().count().max(1)).unwrap_or(u32::MAX);
    let root_id = emitter.push_raw("File", 1, total_lines, file.items.len(), None);
    emitter.emit_attrs(&file.attrs, root_id);
    emitter.emit_items(&file.items, root_id, "items");
    RawAst {
        root_id: Some(root_id),
        nodes: emitter.nodes,
        parents: emitter.parents,
        texts: emitter.texts,
        text_buf: emitter.text_buf,
        decl_bytes: emitter.decl_bytes,
        open_comments: emitter.open_comments,
        text: Arc::from(text),
    }
}

/// Parses `text` with `syn` and extracts its [`RawAst`], or an empty AST on parse error.
#[must_use]
pub fn parse(text: &str) -> RawAst {
    match syn::parse_file(text) {
        Ok(file) => extract(&file, text),
        Err(_) => RawAst {
            root_id: None,
            nodes: Vec::new(),
            parents: Vec::new(),
            texts: Vec::new(),
            text_buf: String::new(),
            decl_bytes: Vec::new(),
            open_comments: Vec::new(),
            text: Arc::from(text),
        },
    }
}

struct RawEmitter<'a> {
    text: &'a str,
    nodes: Vec<RawNode>,
    parents: Vec<RawParent>,
    texts: Vec<RawText>,
    text_buf: String,
    decl_bytes: Vec<DeclByte>,
    open_comments: Vec<OpenComment>,
    next_id: u32,
}

impl RawEmitter<'_> {
    fn push_raw(
        &mut self,
        kind: &'static str,
        start_line: u32,
        end_line: u32,
        children: usize,
        parent: Option<(u32, &'static str, u32)>,
    ) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        let children_u32 = u32::try_from(children).unwrap_or(u32::MAX);
        self.nodes.push(RawNode {
            id,
            tag: kind,
            start_line,
            end_line,
            children: children_u32,
        });
        if let Some((parent_id, field, index)) = parent {
            self.parents.push(RawParent {
                id,
                parent: parent_id,
                field,
                index,
            });
        }
        id
    }

    fn link_decl(&mut self, id: u32, span: Span) {
        let byte_start = u32::try_from(span.byte_range().start).unwrap_or(u32::MAX);
        self.decl_bytes.push(DeclByte {
            node_id: id,
            byte_start,
        });
    }

    fn push_span(
        &mut self,
        kind: &'static str,
        start: Span,
        end: Span,
        children: usize,
        parent: Option<(u32, &'static str, u32)>,
    ) -> u32 {
        let id = self.push_raw(kind, line(start), line_end(end), children, parent);
        self.link_decl(id, start);
        id
    }

    fn push_text(&mut self, id: u32, value: &str) {
        if value.len() <= MAX_TEXT && !value.contains('\n') {
            let start = u32::try_from(self.text_buf.len()).unwrap_or(u32::MAX);
            self.text_buf.push_str(value);
            let end = u32::try_from(self.text_buf.len()).unwrap_or(u32::MAX);
            self.texts.push(RawText { id, start, end });
        }
    }

    fn check_open_comment(&mut self, id: u32, open_brace: Span) {
        let opens = open_brace.byte_range().end;
        let Some(rest) = self.text.get(opens..) else {
            return;
        };
        let first = opens + (rest.len() - rest.trim_start().len());
        self.open_comments.push(OpenComment {
            node_id: id,
            first_byte: first,
        });
    }

    fn push_span_text(&mut self, id: u32, start: Span, end: Span) {
        let range = start.byte_range().start..end.byte_range().end;
        if let Some(slice) = self.text.get(range) {
            self.push_text(id, slice.trim());
        }
    }

    fn emit_attrs(&mut self, attrs: &[syn::Attribute], parent: u32) {
        for (ix, attr) in attrs.iter().enumerate() {
            let ix = u32::try_from(ix).unwrap_or(u32::MAX);
            let close = attr.bracket_token.span.close();
            let id = self.push_span(
                "Attribute",
                attr.pound_token.span,
                close,
                0,
                Some((parent, "attrs", ix)),
            );
            self.push_span_text(id, attr.pound_token.span, close);
        }
    }

    fn emit_fields(&mut self, fields: &syn::Fields, parent: u32) {
        self.emit_fields_iter(fields.iter(), parent);
    }

    fn emit_fields_iter<'f>(&mut self, fields: impl Iterator<Item = &'f syn::Field>, parent: u32) {
        for (ix, f) in fields.enumerate() {
            let start = f
                .ident
                .as_ref()
                .map_or_else(|| f.ty.span(), syn::Ident::span);
            let end = f.ty.span();
            let fid = self.push_span(
                "Field",
                start,
                end,
                0,
                Some((parent, "fields", u32::try_from(ix).unwrap_or(u32::MAX))),
            );
            let name = f
                .ident
                .as_ref()
                .map_or_else(|| ix.to_string(), ToString::to_string);
            self.push_text(fid, &name);
            self.emit_attrs(&f.attrs, fid);
            if !matches!(f.vis, syn::Visibility::Inherited) {
                let vis_span = f.vis.span();
                let vid =
                    self.push_span("Visibility", vis_span, vis_span, 0, Some((fid, "vis", 0)));
                self.push_text(vid, &visibility(&f.vis).as_fact());
            }
        }
    }

    fn emit_items(&mut self, items: &[syn::Item], parent: u32, field: &'static str) {
        for (ix, item) in items.iter().enumerate() {
            self.emit_item(item, parent, field, u32::try_from(ix).unwrap_or(u32::MAX));
        }
    }

    fn emit_item(&mut self, item: &syn::Item, parent: u32, field: &'static str, ix: u32) {
        match item {
            syn::Item::Fn(f) => {
                let id = self.push_span(
                    "ItemFn",
                    f.sig.fn_token.span,
                    f.block.brace_token.span.close(),
                    f.block.stmts.len(),
                    Some((parent, field, ix)),
                );
                self.link_decl(id, f.sig.ident.span());
                self.emit_attrs(&f.attrs, id);
                self.emit_block(&f.block, id, "body", 0);
            }
            syn::Item::Impl(imp) => {
                let id = self.push_span(
                    "ItemImpl",
                    imp.impl_token.span,
                    imp.brace_token.span.close(),
                    imp.items.len(),
                    Some((parent, field, ix)),
                );
                self.emit_attrs(&imp.attrs, id);
                if let Some(tok) = imp.unsafety {
                    self.push_span("Token", tok.span, tok.span, 0, Some((id, "unsafe", 0)));
                }
                for (i, sub) in imp.items.iter().enumerate() {
                    self.emit_impl_item(sub, id, u32::try_from(i).unwrap_or(u32::MAX));
                }
            }
            syn::Item::Trait(tr) => {
                let id = self.push_span(
                    "ItemTrait",
                    tr.trait_token.span,
                    tr.brace_token.span.close(),
                    tr.items.len(),
                    Some((parent, field, ix)),
                );
                self.link_decl(id, tr.ident.span());
                self.emit_attrs(&tr.attrs, id);
                for (i, sub) in tr.items.iter().enumerate() {
                    self.emit_trait_item(sub, id, u32::try_from(i).unwrap_or(u32::MAX));
                }
            }
            syn::Item::Mod(_) | syn::Item::Const(_) | syn::Item::Static(_) | syn::Item::Use(_) => {
                self.emit_value_item(item, parent, field, ix);
            }
            syn::Item::Macro(m) => self.emit_item_macro(m, parent, field, ix),
            other => self.emit_other_item(other, parent, field, ix),
        }
    }

    fn emit_value_item(&mut self, item: &syn::Item, parent: u32, field: &'static str, ix: u32) {
        match item {
            syn::Item::Mod(m) => {
                let end = match (&m.content, m.semi) {
                    (Some((brace, _)), _) => brace.span.close(),
                    (None, Some(semi)) => semi.spans[0],
                    (None, None) => m.ident.span(),
                };
                let count = m.content.as_ref().map_or(0, |(_, items)| items.len());
                let id = self.push_span(
                    "ItemMod",
                    m.mod_token.span,
                    end,
                    count,
                    Some((parent, field, ix)),
                );
                self.link_decl(id, m.ident.span());
                self.emit_attrs(&m.attrs, id);
                if let Some((_, items)) = &m.content {
                    self.emit_items(items, id, "items");
                }
            }
            syn::Item::Const(c) => {
                let id = self.push_span(
                    "ItemConst",
                    c.const_token.span,
                    c.semi_token.spans[0],
                    1,
                    Some((parent, field, ix)),
                );
                self.link_decl(id, c.ident.span());
                self.emit_attrs(&c.attrs, id);
                self.emit_expr(&c.expr, id, "expr", 0);
            }
            syn::Item::Static(s) => {
                let id = self.push_span(
                    "ItemStatic",
                    s.static_token.span,
                    s.semi_token.spans[0],
                    1,
                    Some((parent, field, ix)),
                );
                self.link_decl(id, s.ident.span());
                self.emit_attrs(&s.attrs, id);
                if let syn::StaticMutability::Mut(tok) = &s.mutability {
                    self.push_span("Token", tok.span, tok.span, 0, Some((id, "mut", 0)));
                }
                self.emit_expr(&s.expr, id, "expr", 0);
            }
            syn::Item::Use(u) => {
                let id = self.push_span(
                    "ItemUse",
                    u.use_token.span,
                    u.semi_token.spans[0],
                    1,
                    Some((parent, field, ix)),
                );
                self.emit_attrs(&u.attrs, id);
                self.emit_use_tree(&u.tree, id, "tree", 0);
            }
            _ => {}
        }
    }

    fn emit_item_macro(&mut self, m: &syn::ItemMacro, parent: u32, field: &'static str, ix: u32) {
        let end = m
            .semi_token
            .map_or_else(|| m.mac.delimiter.span().close(), |s| s.spans[0]);
        if let Some(ident) = &m.ident {
            let id = self.push_span(
                "ItemMacro",
                m.mac.path.span(),
                end,
                0,
                Some((parent, field, ix)),
            );
            self.link_decl(id, ident.span());
            self.emit_attrs(&m.attrs, id);
            self.emit_macro_transcribers(m.mac.tokens.clone(), id);
        } else if let Some(items) = written_as::<syn::Item>(&m.mac) {
            let id = self.push_span(
                "MacroItems",
                m.mac.path.span(),
                end,
                items.len(),
                Some((parent, field, ix)),
            );
            self.emit_items(&items, id, "items");
        } else {
            self.emit_macro(&m.mac, parent, field, ix);
        }
    }

    fn emit_other_item(&mut self, item: &syn::Item, parent: u32, field: &'static str, ix: u32) {
        let (kind, start, end, children) = match item {
            syn::Item::Struct(s) => {
                let end = match (&s.fields, s.semi_token) {
                    (syn::Fields::Named(f), _) => f.brace_token.span.close(),
                    (_, Some(semi)) => semi.spans[0],
                    _ => s.ident.span(),
                };
                ("ItemStruct", s.struct_token.span, end, s.fields.len())
            }
            syn::Item::Enum(e) => (
                "ItemEnum",
                e.enum_token.span,
                e.brace_token.span.close(),
                e.variants.len(),
            ),
            syn::Item::Union(u) => (
                "ItemUnion",
                u.union_token.span,
                u.fields.brace_token.span.close(),
                u.fields.named.len(),
            ),
            syn::Item::Type(t) => ("ItemType", t.type_token.span, t.semi_token.spans[0], 0),
            syn::Item::ExternCrate(e) => (
                "ItemExternCrate",
                e.extern_token.span,
                e.semi_token.spans[0],
                0,
            ),
            syn::Item::ForeignMod(f) => (
                "ItemForeignMod",
                f.abi.extern_token.span,
                f.brace_token.span.close(),
                0,
            ),
            syn::Item::TraitAlias(t) => (
                "ItemTraitAlias",
                t.trait_token.span,
                t.semi_token.spans[0],
                0,
            ),
            _ => return,
        };
        let id = self.push_span(kind, start, end, children, Some((parent, field, ix)));
        // Link named declarations whose `Item.byte_start` is their ident's start.
        if let Some(ident) = item_ident(item) {
            self.link_decl(id, ident.span());
        }
        match item {
            syn::Item::Struct(s) => {
                self.emit_attrs(&s.attrs, id);
                self.emit_fields(&s.fields, id);
            }
            syn::Item::Enum(e) => {
                self.emit_attrs(&e.attrs, id);
                for (vix, v) in e.variants.iter().enumerate() {
                    let vid = self.push_span(
                        "Variant",
                        v.ident.span(),
                        v.span(),
                        v.fields.len(),
                        Some((id, "variants", u32::try_from(vix).unwrap_or(u32::MAX))),
                    );
                    self.link_decl(vid, v.ident.span());
                    self.push_text(vid, &v.ident.to_string());
                    self.emit_attrs(&v.attrs, vid);
                    self.emit_fields(&v.fields, vid);
                }
            }
            syn::Item::Union(u) => {
                self.emit_attrs(&u.attrs, id);
                self.emit_fields_iter(u.fields.named.iter(), id);
            }
            syn::Item::Type(t) => self.emit_attrs(&t.attrs, id),
            syn::Item::ExternCrate(e) => self.emit_attrs(&e.attrs, id),
            syn::Item::ForeignMod(f) => self.emit_attrs(&f.attrs, id),
            syn::Item::TraitAlias(t) => self.emit_attrs(&t.attrs, id),
            _ => {}
        }
    }

    fn emit_impl_item(&mut self, item: &syn::ImplItem, parent: u32, ix: u32) {
        match item {
            syn::ImplItem::Fn(f) => {
                let id = self.push_span(
                    "ImplItemFn",
                    f.sig.fn_token.span,
                    f.block.brace_token.span.close(),
                    f.block.stmts.len(),
                    Some((parent, "items", ix)),
                );
                self.link_decl(id, f.sig.ident.span());
                self.emit_attrs(&f.attrs, id);
                self.emit_block(&f.block, id, "body", 0);
            }
            syn::ImplItem::Const(c) => {
                let id = self.push_span(
                    "ImplItemConst",
                    c.const_token.span,
                    c.semi_token.spans[0],
                    1,
                    Some((parent, "items", ix)),
                );
                self.link_decl(id, c.ident.span());
                self.emit_attrs(&c.attrs, id);
                self.emit_expr(&c.expr, id, "expr", 0);
            }
            syn::ImplItem::Macro(m) => {
                if let Some(items) = written_as::<syn::ImplItem>(&m.mac) {
                    let id = self.push_span(
                        "MacroItems",
                        m.mac.path.span(),
                        m.mac.delimiter.span().close(),
                        items.len(),
                        Some((parent, "items", ix)),
                    );
                    for (i, sub) in items.iter().enumerate() {
                        self.emit_impl_item(sub, id, u32::try_from(i).unwrap_or(u32::MAX));
                    }
                } else {
                    self.emit_macro(&m.mac, parent, "items", ix);
                }
            }
            _ => {}
        }
    }

    fn emit_trait_item(&mut self, item: &syn::TraitItem, parent: u32, ix: u32) {
        match item {
            syn::TraitItem::Fn(f) => {
                let end = f.default.as_ref().map_or_else(
                    || f.sig.paren_token.span.close(),
                    |b| b.brace_token.span.close(),
                );
                let id = self.push_span(
                    "TraitItemFn",
                    f.sig.fn_token.span,
                    end,
                    f.default.as_ref().map_or(0, |b| b.stmts.len()),
                    Some((parent, "items", ix)),
                );
                self.link_decl(id, f.sig.ident.span());
                self.emit_attrs(&f.attrs, id);
                if let Some(body) = &f.default {
                    self.emit_block(body, id, "body", 0);
                }
            }
            syn::TraitItem::Const(c) => {
                let id = self.push_span(
                    "TraitItemConst",
                    c.const_token.span,
                    c.semi_token.spans[0],
                    usize::from(c.default.is_some()),
                    Some((parent, "items", ix)),
                );
                self.link_decl(id, c.ident.span());
                self.emit_attrs(&c.attrs, id);
                if let Some((_, expr)) = &c.default {
                    self.emit_expr(expr, id, "expr", 0);
                }
            }
            syn::TraitItem::Macro(m) => {
                if let Some(items) = written_as::<syn::TraitItem>(&m.mac) {
                    let id = self.push_span(
                        "MacroItems",
                        m.mac.path.span(),
                        m.mac.delimiter.span().close(),
                        items.len(),
                        Some((parent, "items", ix)),
                    );
                    for (i, sub) in items.iter().enumerate() {
                        self.emit_trait_item(sub, id, u32::try_from(i).unwrap_or(u32::MAX));
                    }
                } else {
                    self.emit_macro(&m.mac, parent, "items", ix);
                }
            }
            _ => {}
        }
    }

    fn emit_block(&mut self, block: &syn::Block, parent: u32, field: &'static str, ix: u32) -> u32 {
        let id = self.push_span(
            "Block",
            block.brace_token.span.open(),
            block.brace_token.span.close(),
            block.stmts.len(),
            Some((parent, field, ix)),
        );
        self.emit_stmts(&block.stmts, id);
        id
    }

    fn emit_stmts(&mut self, stmts: &[syn::Stmt], parent: u32) {
        for (ix, stmt) in stmts.iter().enumerate() {
            let ix = u32::try_from(ix).unwrap_or(u32::MAX);
            match stmt {
                syn::Stmt::Local(local) => {
                    let id = self.push_span(
                        "Local",
                        local.let_token.span,
                        local.semi_token.spans[0],
                        0,
                        Some((parent, "stmts", ix)),
                    );
                    self.emit_attrs(&local.attrs, id);
                    self.emit_pat(&local.pat, id, "pat", 0);
                    if let Some(init) = &local.init {
                        self.emit_expr(&init.expr, id, "init", 0);
                        if let Some((_, diverge)) = &init.diverge {
                            self.emit_expr(diverge, id, "diverge", 0);
                        }
                    }
                }
                syn::Stmt::Item(item) => self.emit_item(item, parent, "stmts", ix),
                syn::Stmt::Expr(expr, _) => self.emit_expr(expr, parent, "stmts", ix),
                syn::Stmt::Macro(m) => self.emit_macro(&m.mac, parent, "stmts", ix),
            }
        }
    }

    fn emit_use_tree(&mut self, tree: &syn::UseTree, parent: u32, field: &'static str, ix: u32) {
        match tree {
            syn::UseTree::Path(p) => {
                let id = self.push_span(
                    "UsePath",
                    p.ident.span(),
                    p.ident.span(),
                    1,
                    Some((parent, field, ix)),
                );
                self.push_text(id, &p.ident.to_string());
                self.emit_use_tree(&p.tree, id, "tree", 0);
            }
            syn::UseTree::Group(g) => {
                let id = self.push_span(
                    "UseGroup",
                    g.brace_token.span.open(),
                    g.brace_token.span.close(),
                    g.items.len(),
                    Some((parent, field, ix)),
                );
                for (i, sub) in g.items.iter().enumerate() {
                    self.emit_use_tree(sub, id, "items", u32::try_from(i).unwrap_or(u32::MAX));
                }
            }
            syn::UseTree::Glob(g) => {
                self.push_span(
                    "UseGlob",
                    g.star_token.span,
                    g.star_token.span,
                    0,
                    Some((parent, field, ix)),
                );
            }
            syn::UseTree::Name(n) => {
                let id = self.push_span(
                    "UseName",
                    n.ident.span(),
                    n.ident.span(),
                    0,
                    Some((parent, field, ix)),
                );
                self.push_text(id, &n.ident.to_string());
            }
            syn::UseTree::Rename(r) => {
                let id = self.push_span(
                    "UseRename",
                    r.ident.span(),
                    r.rename.span(),
                    2,
                    Some((parent, field, ix)),
                );
                self.push_text(id, &format!("{} as {}", r.ident, r.rename));
                let orig = self.push_span(
                    "UseName",
                    r.ident.span(),
                    r.ident.span(),
                    0,
                    Some((id, "ident", 0)),
                );
                self.push_text(orig, &r.ident.to_string());
                let alias = self.push_span(
                    "UseAlias",
                    r.rename.span(),
                    r.rename.span(),
                    0,
                    Some((id, "rename", 0)),
                );
                self.push_text(alias, &r.rename.to_string());
            }
        }
    }

    fn emit_expr(&mut self, expr: &syn::Expr, parent: u32, field: &'static str, ix: u32) {
        match expr {
            syn::Expr::Unsafe(e) => {
                let id = self.push_span(
                    "ExprUnsafe",
                    e.unsafe_token.span,
                    e.block.brace_token.span.close(),
                    e.block.stmts.len(),
                    Some((parent, field, ix)),
                );
                self.check_open_comment(id, e.block.brace_token.span.open());
                self.emit_stmts(&e.block.stmts, id);
            }
            syn::Expr::Block(e) => {
                let id = self.push_span(
                    "ExprBlock",
                    e.block.brace_token.span.open(),
                    e.block.brace_token.span.close(),
                    e.block.stmts.len(),
                    Some((parent, field, ix)),
                );
                if let Some(label) = &e.label {
                    self.push_span(
                        "Label",
                        label.name.apostrophe,
                        label.name.ident.span(),
                        0,
                        Some((id, "label", 0)),
                    );
                }
                self.emit_stmts(&e.block.stmts, id);
            }
            syn::Expr::If(e) => {
                let id = self.push_span(
                    "ExprIf",
                    e.if_token.span,
                    e.then_branch.brace_token.span.close(),
                    0,
                    Some((parent, field, ix)),
                );
                self.emit_expr(&e.cond, id, "cond", 0);
                self.emit_block(&e.then_branch, id, "then", 0);
                if let Some((_, alt)) = &e.else_branch {
                    self.emit_expr(alt, id, "else", 0);
                }
            }
            syn::Expr::Match(e) => self.emit_match_expr(e, parent, field, ix),
            syn::Expr::Loop(_)
            | syn::Expr::While(_)
            | syn::Expr::ForLoop(_)
            | syn::Expr::Closure(_)
            | syn::Expr::Async(_)
            | syn::Expr::Const(_)
            | syn::Expr::TryBlock(_) => self.emit_control_expr(expr, parent, field, ix),
            syn::Expr::Macro(m) => self.emit_macro(&m.mac, parent, field, ix),
            other => self.emit_value_expr(other, parent, field, ix),
        }
    }

    fn emit_match_expr(&mut self, e: &syn::ExprMatch, parent: u32, field: &'static str, ix: u32) {
        let id = self.push_span(
            "ExprMatch",
            e.match_token.span,
            e.brace_token.span.close(),
            e.arms.len(),
            Some((parent, field, ix)),
        );
        self.emit_expr(&e.expr, id, "expr", 0);
        for (i, arm) in e.arms.iter().enumerate() {
            let aid = self.push_span(
                "Arm",
                arm.pat.span(),
                arm.pat.span(),
                0,
                Some((id, "arm", u32::try_from(i).unwrap_or(u32::MAX))),
            );
            self.emit_pat(&arm.pat, aid, "pat", 0);
            if let Some((_, guard)) = &arm.guard {
                self.emit_expr(guard, aid, "guard", 0);
            }
            self.emit_expr(&arm.body, aid, "body", 0);
        }
    }

    fn emit_control_expr(&mut self, expr: &syn::Expr, parent: u32, field: &'static str, ix: u32) {
        match expr {
            syn::Expr::Loop(e) => {
                let start = e
                    .label
                    .as_ref()
                    .map_or(e.loop_token.span, |l| l.name.apostrophe);
                self.emit_block_expr("ExprLoop", start, &e.body, (parent, field, ix));
            }
            syn::Expr::While(e) => {
                let start = e
                    .label
                    .as_ref()
                    .map_or(e.while_token.span, |l| l.name.apostrophe);
                let id = self.push_span(
                    "ExprWhile",
                    start,
                    e.body.brace_token.span.close(),
                    e.body.stmts.len(),
                    Some((parent, field, ix)),
                );
                self.emit_expr(&e.cond, id, "cond", 0);
                self.emit_stmts(&e.body.stmts, id);
            }
            syn::Expr::ForLoop(e) => {
                let start = e
                    .label
                    .as_ref()
                    .map_or(e.for_token.span, |l| l.name.apostrophe);
                let id = self.push_span(
                    "ExprForLoop",
                    start,
                    e.body.brace_token.span.close(),
                    e.body.stmts.len(),
                    Some((parent, field, ix)),
                );
                self.emit_pat(&e.pat, id, "pat", 0);
                self.emit_expr(&e.expr, id, "expr", 0);
                self.emit_stmts(&e.body.stmts, id);
            }
            syn::Expr::Closure(e) => {
                let id = self.push_span(
                    "ExprClosure",
                    e.or1_token.span,
                    e.or2_token.span,
                    e.inputs.len(),
                    Some((parent, field, ix)),
                );
                for (i, inp) in e.inputs.iter().enumerate() {
                    self.emit_pat(inp, id, "inputs", u32::try_from(i).unwrap_or(u32::MAX));
                }
                self.emit_expr(&e.body, id, "body", 0);
            }
            syn::Expr::Async(e) => {
                self.emit_block_expr(
                    "ExprAsync",
                    e.async_token.span,
                    &e.block,
                    (parent, field, ix),
                );
            }
            syn::Expr::Const(e) => {
                self.emit_block_expr(
                    "ExprConst",
                    e.const_token.span,
                    &e.block,
                    (parent, field, ix),
                );
            }
            syn::Expr::TryBlock(e) => {
                self.emit_block_expr(
                    "ExprTryBlock",
                    e.try_token.span,
                    &e.block,
                    (parent, field, ix),
                );
            }
            _ => {}
        }
    }

    fn emit_block_expr(
        &mut self,
        kind: &'static str,
        start: Span,
        block: &syn::Block,
        parent: (u32, &'static str, u32),
    ) {
        let id = self.push_span(
            kind,
            start,
            block.brace_token.span.close(),
            block.stmts.len(),
            Some(parent),
        );
        self.emit_stmts(&block.stmts, id);
    }

    fn emit_value_expr(&mut self, expr: &syn::Expr, parent: u32, field: &'static str, ix: u32) {
        let start = first_token(expr);
        match expr {
            syn::Expr::Struct(e) => {
                let id = self.push_span(
                    "ExprStruct",
                    e.brace_token.span.open(),
                    e.brace_token.span.close(),
                    e.fields.len(),
                    Some((parent, field, ix)),
                );
                for (i, f) in e.fields.iter().enumerate() {
                    let fid = self.push_span(
                        "FieldValue",
                        f.member.span(),
                        f.member.span(),
                        1,
                        Some((id, "fields", u32::try_from(i).unwrap_or(u32::MAX))),
                    );
                    self.emit_expr(&f.expr, fid, "expr", 0);
                }
                if let Some(rest) = &e.rest {
                    self.emit_expr(rest, id, "rest", 0);
                }
            }
            syn::Expr::Call(e) => {
                let id = self.push_span(
                    "ExprCall",
                    start,
                    e.paren_token.span.close(),
                    e.args.len(),
                    Some((parent, field, ix)),
                );
                self.emit_expr(&e.func, id, "func", 0);
                self.emit_exprs(e.args.iter(), id, "args");
            }
            syn::Expr::MethodCall(e) => {
                let id = self.push_span(
                    "ExprMethodCall",
                    start,
                    e.paren_token.span.close(),
                    e.args.len(),
                    Some((parent, field, ix)),
                );
                self.push_text(id, &e.method.to_string());
                self.emit_expr(&e.receiver, id, "receiver", 0);
                self.emit_exprs(e.args.iter(), id, "args");
            }
            syn::Expr::Assign(e) => {
                let id = self.push_span(
                    "ExprAssign",
                    start,
                    e.eq_token.spans[0],
                    2,
                    Some((parent, field, ix)),
                );
                self.push_span(
                    "Token",
                    e.eq_token.spans[0],
                    e.eq_token.spans[0],
                    0,
                    Some((id, "op", 0)),
                );
                self.emit_expr(&e.left, id, "left", 0);
                self.emit_expr(&e.right, id, "right", 0);
            }
            syn::Expr::Path(e) => {
                let id = self.push_span("ExprPath", start, start, 0, Some((parent, field, ix)));
                let path = path_text(&e.path);
                self.push_text(id, &path);
            }
            other => self.emit_simple_expr(other, start, parent, field, ix),
        }
    }

    fn emit_simple_expr(
        &mut self,
        expr: &syn::Expr,
        start: Span,
        parent: u32,
        field: &'static str,
        ix: u32,
    ) {
        let id = self.push_span(
            expr_kind_name(expr),
            start,
            start,
            0,
            Some((parent, field, ix)),
        );
        match expr {
            syn::Expr::Paren(e) => self.emit_expr(&e.expr, id, "expr", 0),
            syn::Expr::Group(e) => self.emit_expr(&e.expr, id, "expr", 0),
            syn::Expr::Try(e) => self.emit_expr(&e.expr, id, "expr", 0),
            syn::Expr::Await(e) => self.emit_expr(&e.base, id, "base", 0),
            syn::Expr::Binary(e) => {
                self.emit_expr(&e.left, id, "left", 0);
                self.emit_expr(&e.right, id, "right", 0);
            }
            syn::Expr::Unary(e) => self.emit_expr(&e.expr, id, "expr", 0),
            syn::Expr::Reference(e) => self.emit_expr(&e.expr, id, "expr", 0),
            syn::Expr::RawAddr(e) => self.emit_expr(&e.expr, id, "expr", 0),
            syn::Expr::Cast(e) => self.emit_expr(&e.expr, id, "expr", 0),
            syn::Expr::Field(e) => {
                let member = match &e.member {
                    syn::Member::Named(ident) => ident.to_string(),
                    syn::Member::Unnamed(index) => index.index.to_string(),
                };
                self.push_text(id, &member);
                self.emit_expr(&e.base, id, "base", 0);
            }
            syn::Expr::Lit(e) => {
                let span = e.lit.span();
                self.push_span_text(id, span, span);
            }
            syn::Expr::Index(e) => {
                self.emit_expr(&e.expr, id, "expr", 0);
                self.emit_expr(&e.index, id, "index", 0);
            }
            syn::Expr::Array(e) => self.emit_exprs(e.elems.iter(), id, "elems"),
            syn::Expr::Repeat(e) => {
                self.emit_expr(&e.expr, id, "expr", 0);
                self.emit_expr(&e.len, id, "len", 0);
            }
            syn::Expr::Tuple(e) => self.emit_exprs(e.elems.iter(), id, "elems"),
            syn::Expr::Range(e) => {
                if let Some(s) = &e.start {
                    self.emit_expr(s, id, "start", 0);
                }
                if let Some(en) = &e.end {
                    self.emit_expr(en, id, "end", 0);
                }
            }
            syn::Expr::Return(e) => {
                if let Some(v) = &e.expr {
                    self.emit_expr(v, id, "expr", 0);
                }
            }
            syn::Expr::Break(e) => {
                if let Some(v) = &e.expr {
                    self.emit_expr(v, id, "expr", 0);
                }
            }
            syn::Expr::Yield(e) => {
                if let Some(v) = &e.expr {
                    self.emit_expr(v, id, "expr", 0);
                }
            }
            syn::Expr::Let(e) => {
                self.emit_pat(&e.pat, id, "pat", 0);
                self.emit_expr(&e.expr, id, "expr", 0);
            }
            _ => {}
        }
    }

    fn emit_exprs<'e>(
        &mut self,
        exprs: impl Iterator<Item = &'e syn::Expr>,
        parent: u32,
        field: &'static str,
    ) {
        for (i, expr) in exprs.enumerate() {
            self.emit_expr(expr, parent, field, u32::try_from(i).unwrap_or(u32::MAX));
        }
    }

    fn emit_pat(&mut self, pat: &syn::Pat, parent: u32, field: &'static str, ix: u32) {
        match pat {
            syn::Pat::Wild(p) => {
                self.push_span(
                    "PatWild",
                    p.underscore_token.span,
                    p.underscore_token.span,
                    0,
                    Some((parent, field, ix)),
                );
            }
            syn::Pat::Ident(p) => {
                let id = self.push_span(
                    "PatIdent",
                    p.ident.span(),
                    p.ident.span(),
                    usize::from(p.subpat.is_some()),
                    Some((parent, field, ix)),
                );
                self.push_text(id, &p.ident.to_string());
                if let Some(by_ref) = &p.by_ref {
                    self.push_span(
                        "Token",
                        by_ref.span,
                        by_ref.span,
                        0,
                        Some((id, "by_ref", 0)),
                    );
                }
                if let Some(mutability) = &p.mutability {
                    self.push_span(
                        "Token",
                        mutability.span,
                        mutability.span,
                        0,
                        Some((id, "mut", 0)),
                    );
                }
                if let Some((_, sub)) = &p.subpat {
                    self.emit_pat(sub, id, "subpat", 0);
                }
            }
            syn::Pat::Struct(_)
            | syn::Pat::Tuple(_)
            | syn::Pat::TupleStruct(_)
            | syn::Pat::Slice(_)
            | syn::Pat::Or(_) => self.emit_compound_pat(pat, parent, field, ix),
            other => self.emit_leaf_pat(other, parent, field, ix),
        }
    }

    fn emit_compound_pat(&mut self, pat: &syn::Pat, parent: u32, field: &'static str, ix: u32) {
        match pat {
            syn::Pat::Struct(p) => {
                let start = p
                    .path
                    .segments
                    .first()
                    .map_or_else(|| p.brace_token.span.open(), |s| s.ident.span());
                let id = self.push_span(
                    "PatStruct",
                    start,
                    p.brace_token.span.close(),
                    p.fields.len(),
                    Some((parent, field, ix)),
                );
                self.push_text(id, &path_text(&p.path));
                for (i, f) in p.fields.iter().enumerate() {
                    self.emit_pat(&f.pat, id, "fields", u32::try_from(i).unwrap_or(u32::MAX));
                }
                if let Some(rest) = &p.rest {
                    self.push_span(
                        "PatRest",
                        rest.dot2_token.spans[0],
                        rest.dot2_token.spans[1],
                        0,
                        Some((id, "rest", 0)),
                    );
                }
            }
            syn::Pat::Tuple(p) => {
                let id = self.push_span(
                    "PatTuple",
                    p.paren_token.span.open(),
                    p.paren_token.span.close(),
                    p.elems.len(),
                    Some((parent, field, ix)),
                );
                self.emit_pats(p.elems.iter(), id, "elems");
            }
            syn::Pat::TupleStruct(p) => {
                let start = p
                    .path
                    .segments
                    .first()
                    .map_or_else(|| p.paren_token.span.open(), |s| s.ident.span());
                let id = self.push_span(
                    "PatTupleStruct",
                    start,
                    p.paren_token.span.close(),
                    p.elems.len(),
                    Some((parent, field, ix)),
                );
                self.push_text(id, &path_text(&p.path));
                self.emit_pats(p.elems.iter(), id, "elems");
            }
            syn::Pat::Slice(p) => {
                let id = self.push_span(
                    "PatSlice",
                    p.bracket_token.span.open(),
                    p.bracket_token.span.close(),
                    p.elems.len(),
                    Some((parent, field, ix)),
                );
                self.emit_pats(p.elems.iter(), id, "elems");
            }
            syn::Pat::Or(p) => {
                let span = p.cases.first().map_or_else(Span::call_site, Spanned::span);
                let id = self.push_span(
                    "PatOr",
                    span,
                    span,
                    p.cases.len(),
                    Some((parent, field, ix)),
                );
                self.emit_pats(p.cases.iter(), id, "cases");
            }
            _ => {}
        }
    }

    fn emit_leaf_pat(&mut self, pat: &syn::Pat, parent: u32, field: &'static str, ix: u32) {
        match pat {
            syn::Pat::Reference(p) => {
                let id = self.push_span(
                    "PatReference",
                    p.and_token.span,
                    p.and_token.span,
                    1,
                    Some((parent, field, ix)),
                );
                self.emit_pat(&p.pat, id, "pat", 0);
            }
            syn::Pat::Paren(p) => {
                let id = self.push_span(
                    "PatParen",
                    p.paren_token.span.open(),
                    p.paren_token.span.close(),
                    1,
                    Some((parent, field, ix)),
                );
                self.emit_pat(&p.pat, id, "pat", 0);
            }
            syn::Pat::Lit(p) => {
                let span = p.lit.span();
                self.push_span("PatLit", span, span, 0, Some((parent, field, ix)));
            }
            syn::Pat::Range(p) => {
                let span = p.span();
                self.push_span("PatRange", span, span, 0, Some((parent, field, ix)));
            }
            syn::Pat::Type(p) => {
                let id = self.push_span(
                    "PatType",
                    p.colon_token.span,
                    p.colon_token.span,
                    1,
                    Some((parent, field, ix)),
                );
                self.emit_pat(&p.pat, id, "pat", 0);
            }
            syn::Pat::Path(p) => {
                let span = path_token(&p.path);
                let id = self.push_span("PatPath", span, span, 0, Some((parent, field, ix)));
                self.push_text(id, &path_text(&p.path));
            }
            syn::Pat::Rest(p) => {
                self.push_span(
                    "PatRest",
                    p.dot2_token.spans[0],
                    p.dot2_token.spans[1],
                    0,
                    Some((parent, field, ix)),
                );
            }
            syn::Pat::Const(p) => {
                let id = self.push_span(
                    "PatConst",
                    p.const_token.span,
                    p.block.brace_token.span.close(),
                    p.block.stmts.len(),
                    Some((parent, field, ix)),
                );
                self.emit_stmts(&p.block.stmts, id);
            }
            syn::Pat::Macro(p) => self.emit_macro(&p.mac, parent, field, ix),
            _ => {}
        }
    }

    fn emit_pats<'p>(
        &mut self,
        pats: impl Iterator<Item = &'p syn::Pat>,
        parent: u32,
        field: &'static str,
    ) {
        for (i, pat) in pats.enumerate() {
            self.emit_pat(pat, parent, field, u32::try_from(i).unwrap_or(u32::MAX));
        }
    }

    fn emit_macro(&mut self, mac: &syn::Macro, parent: u32, field: &'static str, ix: u32) {
        let id = self.push_span(
            "ExprMacro",
            mac.bang_token.span,
            mac.delimiter.span().close(),
            0,
            Some((parent, field, ix)),
        );
        let parsed =
            Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated.parse2(mac.tokens.clone());
        if let Ok(args) = parsed {
            self.emit_exprs(args.iter(), id, "args");
        } else {
            self.emit_token_stream(mac.tokens.clone(), id);
        }
    }

    fn emit_macro_transcribers(&mut self, tokens: TokenStream, parent: u32) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        for (at, tree) in trees.iter().enumerate().skip(2) {
            let arrow = matches!(
                (&trees[at - 2], &trees[at - 1]),
                (TokenTree::Punct(eq), TokenTree::Punct(gt))
                    if eq.as_char() == '=' && gt.as_char() == '>'
            );
            if let (true, TokenTree::Group(transcriber)) = (arrow, tree) {
                self.emit_token_stream(transcriber.stream(), parent);
            }
        }
    }

    fn emit_token_stream(&mut self, tokens: TokenStream, parent: u32) {
        for (ix, tree) in tokens.into_iter().enumerate() {
            let ix_u32 = u32::try_from(ix).unwrap_or(u32::MAX);
            match tree {
                TokenTree::Group(group) => {
                    let delim = match group.delimiter() {
                        Delimiter::Brace => "{",
                        Delimiter::Parenthesis => "(",
                        Delimiter::Bracket => "[",
                        Delimiter::None => "",
                    };
                    let id = self.push_span(
                        "TokenGroup",
                        group.span_open(),
                        group.span_close(),
                        0,
                        Some((parent, "tokens", ix_u32)),
                    );
                    if !delim.is_empty() {
                        self.push_text(id, delim);
                    }
                    if group.delimiter() == Delimiter::Brace {
                        self.check_open_comment(id, group.span_open());
                    }
                    self.emit_token_stream(group.stream(), id);
                }
                TokenTree::Ident(ident) => {
                    let s = ident.to_string();
                    let id = self.push_span(
                        "TokenIdent",
                        ident.span(),
                        ident.span(),
                        0,
                        Some((parent, "tokens", ix_u32)),
                    );
                    self.push_text(id, &s);
                }
                _ => {}
            }
        }
    }
}

fn written_as<T: syn::parse::Parse>(mac: &syn::Macro) -> Option<Vec<T>> {
    let parse = |input: syn::parse::ParseStream<'_>| {
        let mut items = Vec::new();
        while !input.is_empty() {
            items.push(input.parse::<T>()?);
        }
        Ok(items)
    };
    parse.parse2(mac.tokens.clone()).ok()
}

fn item_ident(item: &syn::Item) -> Option<&syn::Ident> {
    match item {
        syn::Item::Struct(s) => Some(&s.ident),
        syn::Item::Enum(e) => Some(&e.ident),
        syn::Item::Union(u) => Some(&u.ident),
        syn::Item::Type(t) => Some(&t.ident),
        syn::Item::TraitAlias(t) => Some(&t.ident),
        _ => None,
    }
}

fn path_text(path: &syn::Path) -> String {
    let mut out = String::new();
    if path.leading_colon.is_some() {
        out.push_str("::");
    }
    for (i, seg) in path.segments.iter().enumerate() {
        if i > 0 {
            out.push_str("::");
        }
        out.push_str(&seg.ident.to_string());
    }
    out
}

fn expr_kind_name(expr: &syn::Expr) -> &'static str {
    match expr {
        syn::Expr::Paren(_) => "ExprParen",
        syn::Expr::Group(_) => "ExprGroup",
        syn::Expr::Try(_) => "ExprTry",
        syn::Expr::Await(_) => "ExprAwait",
        syn::Expr::Binary(_) => "ExprBinary",
        syn::Expr::Unary(_) => "ExprUnary",
        syn::Expr::Reference(_) => "ExprReference",
        syn::Expr::RawAddr(_) => "ExprRawAddr",
        syn::Expr::Cast(_) => "ExprCast",
        syn::Expr::Field(_) => "ExprField",
        syn::Expr::Index(_) => "ExprIndex",
        syn::Expr::Array(_) => "ExprArray",
        syn::Expr::Repeat(_) => "ExprRepeat",
        syn::Expr::Tuple(_) => "ExprTuple",
        syn::Expr::Range(_) => "ExprRange",
        syn::Expr::Return(_) => "ExprReturn",
        syn::Expr::Break(_) => "ExprBreak",
        syn::Expr::Continue(_) => "ExprContinue",
        syn::Expr::Yield(_) => "ExprYield",
        syn::Expr::Let(_) => "ExprLet",
        syn::Expr::Lit(_) => "ExprLit",
        syn::Expr::Infer(_) => "ExprInfer",
        _ => "ExprOther",
    }
}

fn first_token(expr: &syn::Expr) -> Span {
    match expr {
        syn::Expr::Assign(e) => first_token(&e.left),
        syn::Expr::Await(e) => first_token(&e.base),
        syn::Expr::Binary(e) => first_token(&e.left),
        syn::Expr::Call(e) => first_token(&e.func),
        syn::Expr::Cast(e) => first_token(&e.expr),
        syn::Expr::Field(e) => first_token(&e.base),
        syn::Expr::Group(e) => first_token(&e.expr),
        syn::Expr::Index(e) => first_token(&e.expr),
        syn::Expr::MethodCall(e) => first_token(&e.receiver),
        syn::Expr::Try(e) => first_token(&e.expr),
        syn::Expr::Range(syn::ExprRange {
            start: Some(start), ..
        }) => first_token(start),
        syn::Expr::Array(e) => e.bracket_token.span.open(),
        syn::Expr::Repeat(e) => e.bracket_token.span.open(),
        syn::Expr::Paren(e) => e.paren_token.span.open(),
        syn::Expr::Tuple(e) => e.paren_token.span.open(),
        syn::Expr::Async(e) => e.async_token.span,
        syn::Expr::Break(e) => e.break_token.span,
        syn::Expr::Const(e) => e.const_token.span,
        syn::Expr::Continue(e) => e.continue_token.span,
        syn::Expr::If(e) => e.if_token.span,
        syn::Expr::Infer(e) => e.underscore_token.span,
        syn::Expr::Let(e) => e.let_token.span,
        syn::Expr::Lit(e) => e.lit.span(),
        syn::Expr::Match(e) => e.match_token.span,
        syn::Expr::RawAddr(e) => e.and_token.span,
        syn::Expr::Reference(e) => e.and_token.span,
        syn::Expr::Return(e) => e.return_token.span,
        syn::Expr::TryBlock(e) => e.try_token.span,
        syn::Expr::Unsafe(e) => e.unsafe_token.span,
        syn::Expr::Yield(e) => e.yield_token.span,
        syn::Expr::Macro(e) => path_token(&e.mac.path),
        syn::Expr::Unary(syn::ExprUnary {
            op: syn::UnOp::Deref(star),
            ..
        }) => star.spans[0],
        syn::Expr::Unary(syn::ExprUnary {
            op: syn::UnOp::Not(not),
            ..
        }) => not.spans[0],
        syn::Expr::Unary(syn::ExprUnary {
            op: syn::UnOp::Neg(minus),
            ..
        }) => minus.spans[0],
        syn::Expr::Path(syn::ExprPath {
            qself: None, path, ..
        })
        | syn::Expr::Struct(syn::ExprStruct {
            qself: None, path, ..
        }) => path_token(path),
        syn::Expr::Block(syn::ExprBlock { label, block, .. }) => label
            .as_ref()
            .map_or_else(|| block.brace_token.span.open(), |l| l.name.apostrophe),
        syn::Expr::ForLoop(e) => e
            .label
            .as_ref()
            .map_or(e.for_token.span, |l| l.name.apostrophe),
        syn::Expr::Loop(e) => e
            .label
            .as_ref()
            .map_or(e.loop_token.span, |l| l.name.apostrophe),
        syn::Expr::While(e) => e
            .label
            .as_ref()
            .map_or(e.while_token.span, |l| l.name.apostrophe),
        other => other.span(),
    }
}

fn path_token(path: &syn::Path) -> Span {
    match (&path.leading_colon, path.segments.first()) {
        (Some(colon), _) => colon.spans[0],
        (None, Some(segment)) => segment.ident.span(),
        (None, None) => path.span(),
    }
}
