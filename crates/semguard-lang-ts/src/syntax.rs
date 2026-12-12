//! A file's syntax as facts: its expressions (`values`, `repeated`), what it declares
//! and its functions (`bindings`), its types (`types`), its statements (`statements`)
//! its identifiers (`identifiers`) and its comments (`comments`), each named as `ids`
//! has it.

use oxc_ast::AstKind;
use oxc_ast::ast::{Expression, Program, SimpleAssignmentTarget, TSType};
use oxc_ast_visit::Visit;
use oxc_ast_visit::walk::{walk_expression, walk_simple_assignment_target, walk_ts_type};
use oxc_semantic::{AstNodes, Scoping};
use oxc_span::GetSpan;

use crate::cx::Cx;
use crate::ids::{Ids, Known};
use crate::out::Out;
use crate::repeated::Repeats;
use crate::types::Expansions;
use crate::{SyntaxGroups, ast, bindings, comments, identifiers, statements, types, values};

/// The syntax facts of the file at `path`, given what its extraction already named.
pub(crate) fn extract(
    out: &mut Out,
    known: Known,
    scoping: &Scoping,
    nodes: &AstNodes<'_>,
    program: &Program<'_>,
    groups: SyntaxGroups,
) {
    let path = out.path.to_string();
    let ids = if groups.needs_ids() {
        Ids::new(known, &path, nodes, scoping)
    } else {
        Ids::empty(&path)
    };
    let mut cx = Cx::new(out, ids, scoping, nodes, groups.source_spans);
    if groups.ast {
        ast::file(&mut cx);
    }
    if groups.bindings {
        bindings::symbols(&mut cx);
    }
    if groups.comments {
        comments::file(&mut cx);
    }
    let needs_walk =
        groups.bindings || groups.values || groups.types || groups.statements || groups.identifiers;
    if needs_walk {
        let mut walker = Walker {
            cx,
            groups,
            expansions: Expansions::default(),
            repeats: Repeats::default(),
        };
        walker.visit_program(program);
        let Walker {
            mut cx, repeats, ..
        } = walker;
        if groups.repeated {
            repeats.put(&mut cx);
        }
    }
}

struct Walker<'s, 'a> {
    cx: Cx<'s, 'a>,
    groups: SyntaxGroups,
    expansions: Expansions,
    repeats: Repeats<'a>,
}

impl<'a> Visit<'a> for Walker<'_, '_> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        if self.groups.bindings {
            bindings::node(&mut self.cx, kind);
        }
        if self.groups.types {
            types::node(&mut self.cx, kind);
        }
        if self.groups.statements {
            statements::node(&mut self.cx, kind);
        }
        if self.groups.identifiers {
            identifiers::node(&mut self.cx, kind);
        }
    }

    fn visit_expression(&mut self, expression: &Expression<'a>) {
        if self.groups.values
            && let Some(written) = values::expression(&mut self.cx, expression)
            && self.groups.repeated
        {
            let text = self.cx.text(written.span);
            self.repeats
                .note(written.id, written.kind, text, written.span);
        }
        walk_expression(self, expression);
    }

    fn visit_simple_assignment_target(&mut self, target: &SimpleAssignmentTarget<'a>) {
        if self.groups.values {
            values::assertion_target(&mut self.cx, target);
        }
        walk_simple_assignment_target(self, target);
    }

    fn visit_ts_type(&mut self, ty: &TSType<'a>) {
        if self.groups.types
            && let Some(id) = types::ty(
                &mut self.cx,
                &mut self.expansions,
                ty,
                self.groups.type_expansions,
            )
            && self.groups.repeated
        {
            let text = self.cx.text(ty.span());
            self.repeats.note_type(id, text, ty.span());
        }
        walk_ts_type(self, ty);
    }
}
