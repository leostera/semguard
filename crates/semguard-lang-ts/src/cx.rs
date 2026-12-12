//! What reading a file's syntax into facts needs: where to write them, the names of
//! what's in it, and its semantic model.

use oxc_ast::ast::{ChainElement, Expression, TSType};
use oxc_semantic::{AstNodes, Scoping};
use oxc_span::Span;
use oxc_syntax::node::NodeId;
use semguard_graph::FactValue;

use crate::ids::{Ids, Kind, is_function};
use crate::out::Out;

pub(crate) struct Cx<'s, 'a> {
    pub(crate) out: &'s mut Out,
    pub(crate) ids: Ids,
    pub(crate) scoping: &'s Scoping,
    pub(crate) nodes: &'s AstNodes<'a>,
    pub(crate) node_offset: u32,
    pub(crate) comment_offset: usize,
    source: &'a str,
    source_spans: bool,
}

impl<'s, 'a> Cx<'s, 'a> {
    pub(crate) fn new(
        out: &'s mut Out,
        ids: Ids,
        scoping: &'s Scoping,
        nodes: &'s AstNodes<'a>,
        node_offset: u32,
        comment_offset: usize,
        source_spans: bool,
    ) -> Self {
        let source = nodes.program().source_text;
        Self {
            out,
            ids,
            scoping,
            nodes,
            node_offset,
            comment_offset,
            source,
            source_spans,
        }
    }

    pub(crate) fn node_id(&self, node: NodeId) -> u32 {
        self.node_offset
            .saturating_add(u32::try_from(node.index()).unwrap_or(u32::MAX))
    }

    pub(crate) fn id(&mut self, node: NodeId, kind: Kind) -> String {
        self.ids.node(self.nodes, node, kind)
    }

    /// The name of an expression, through parentheses, `!` and `?.`, which change
    /// nothing a rule asks of it.
    pub(crate) fn expression(&mut self, expression: &Expression<'_>) -> String {
        let node = expression_node(expression);
        let kind = if is_function(self.nodes.kind(node)) {
            Kind::Function
        } else {
            Kind::Expression
        };
        self.id(node, kind)
    }

    /// The name of a type, through parentheses.
    pub(crate) fn ty(&mut self, ty: &TSType<'_>) -> String {
        self.id(type_node(ty), Kind::Type)
    }

    /// The function a node is written in, or the file.
    pub(crate) fn within(&mut self, node: NodeId) -> String {
        self.ids.within(self.nodes, node)
    }

    pub(crate) fn line(&self, span: Span) -> u32 {
        self.out.line_of(span.start)
    }

    pub(crate) fn text(&self, span: Span) -> &'a str {
        span.source_text(self.source)
    }

    pub(crate) fn source(&self) -> &'a str {
        self.source
    }

    /// A row of strings.
    pub(crate) fn put(&mut self, relation: &'static str, columns: &[&str]) {
        let tuple = columns.iter().map(|c| self.out.str(c)).collect();
        self.out.row(relation, tuple);
    }

    /// A row of strings, then the file and line of `span`.
    pub(crate) fn put_at(&mut self, relation: &'static str, columns: &[&str], span: Span) {
        if self.source_spans
            && crate::has_source_span(relation)
            && let Some(subject) = columns.first()
        {
            let subject = self.out.str(subject);
            let kind = self.out.str(relation);
            let start = self.out.file_offset(span.start);
            let end = self.out.file_offset(span.end);
            self.out.row(
                "ts:source_span",
                vec![kind, subject, start.into(), end.into()],
            );
        }
        let line = self.line(span);
        self.put_line(relation, columns, line);
    }

    /// A row of strings, then the file and `line`.
    pub(crate) fn put_line(&mut self, relation: &'static str, columns: &[&str], line: u32) {
        let mut tuple: Vec<FactValue> = columns.iter().map(|c| self.out.str(c)).collect();
        tuple.push(self.out.path());
        tuple.push(line.into());
        self.out.row(relation, tuple);
    }

    pub(crate) fn number(&mut self, relation: &'static str, a: &str, n: usize, b: &str) {
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        let tuple = vec![self.out.str(a), n.into(), self.out.str(b)];
        self.out.row(relation, tuple);
    }

    pub(crate) fn node_link(&mut self, relation: &'static str, id: &str, node: NodeId) {
        let node_id = self.node_id(node);
        let tuple = vec![self.out.str(id), node_id.into()];
        self.out.row(relation, tuple);
    }
}

pub(crate) fn expression_node(expression: &Expression<'_>) -> NodeId {
    match expression {
        Expression::ParenthesizedExpression(inner) => expression_node(&inner.expression),
        Expression::TSNonNullExpression(inner) => expression_node(&inner.expression),
        Expression::ChainExpression(chain) => chain_node(&chain.expression),
        expression => expression.node_id(),
    }
}

pub(crate) fn chain_node(element: &ChainElement<'_>) -> NodeId {
    match element {
        ChainElement::CallExpression(call) => call.node_id(),
        ChainElement::TSNonNullExpression(inner) => expression_node(&inner.expression),
        ChainElement::ComputedMemberExpression(member) => member.node_id(),
        ChainElement::StaticMemberExpression(member) => member.node_id(),
        ChainElement::PrivateFieldExpression(member) => member.node_id(),
    }
}

pub(crate) fn type_node(ty: &TSType<'_>) -> NodeId {
    match ty {
        TSType::TSParenthesizedType(inner) => type_node(&inner.type_annotation),
        ty => ty.node_id(),
    }
}
