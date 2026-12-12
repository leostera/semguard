//! Expressions as facts: what each is (`ts:expr`), what it's made of (`ts:operand`,
//! `ts:argument`, `ts:property`, `ts:spread`), what a name refers to (`ts:names`), and
//! what an assertion says (`ts:expr_type`, `ts:comment_before`).
//!
//! Parentheses, `!` and `?.` are left out: an expression under them is the expression.

use oxc_ast::ast::{
    Argument, ArrayExpressionElement, AssignmentTarget, CallExpression, ChainElement,
    ComputedMemberExpression, Expression, NewExpression, ObjectExpression, ObjectPropertyKind,
    PrivateFieldExpression, PropertyKey, SimpleAssignmentTarget, StaticMemberExpression,
    TemplateLiteral,
};
use oxc_span::{GetSpan, Span};

use crate::cx::{Cx, expression_node};
use crate::ids::Kind;

/// An expression that has facts: its id, what it is, and where it's written.
pub(crate) struct Written {
    pub(crate) id: String,
    pub(crate) kind: &'static str,
    pub(crate) span: Span,
}

/// The facts of an expression written where an expression goes, and the expression, if
/// it has facts.
pub(crate) fn expression(cx: &mut Cx<'_, '_>, expression: &Expression<'_>) -> Option<Written> {
    let Some((kind, text)) = describe(cx, expression) else {
        return match expression {
            Expression::ChainExpression(chain) => element(cx, &chain.expression),
            _ => None,
        };
    };
    let node = expression_node(expression);
    let id = cx.expression(expression);
    let within = cx.within(node);
    cx.put_at("ts:expr", &[&id, &within, kind, &text], expression.span());
    cx.node_link("ts:expr_node", &id, node);
    parts(cx, &id, expression);
    Some(Written {
        id,
        kind,
        span: expression.span(),
    })
}

/// The head of a `?.` chain: a call or a member, as if it had no `?.`.
fn element(cx: &mut Cx<'_, '_>, element: &ChainElement<'_>) -> Option<Written> {
    let node = crate::cx::chain_node(element);
    let id = cx.id(node, Kind::Expression);
    let within = cx.within(node);
    let (kind, text, span) = match element {
        ChainElement::CallExpression(call) => ("call", callee_name(&call.callee), call.span),
        ChainElement::StaticMemberExpression(m) => ("member", m.property.name.to_string(), m.span),
        ChainElement::ComputedMemberExpression(m) => ("member", computed_name(m), m.span),
        ChainElement::PrivateFieldExpression(m) => ("member", private_name(m), m.span),
        ChainElement::TSNonNullExpression(_) => return None,
    };
    cx.put_at("ts:expr", &[&id, &within, kind, &text], span);
    cx.node_link("ts:expr_node", &id, node);
    match element {
        ChainElement::CallExpression(call) => call_parts(cx, &id, call),
        ChainElement::StaticMemberExpression(m) => static_member(cx, &id, m),
        ChainElement::ComputedMemberExpression(m) => computed_member(cx, &id, m),
        ChainElement::PrivateFieldExpression(m) => private_member(cx, &id, m),
        ChainElement::TSNonNullExpression(_) => {}
    }
    Some(Written { id, kind, span })
}

/// What an expression is, and its text where a rule wants one. None for what's left out.
fn describe(cx: &Cx<'_, '_>, expression: &Expression<'_>) -> Option<(&'static str, String)> {
    let text = |e: &Expression<'_>| cx.text(e.span()).to_owned();
    let described = match expression {
        Expression::ParenthesizedExpression(_)
        | Expression::TSNonNullExpression(_)
        | Expression::ChainExpression(_) => return None,
        Expression::BooleanLiteral(b) => ("boolean", b.value.to_string()),
        Expression::NullLiteral(_) => ("null", "null".to_owned()),
        Expression::NumericLiteral(_) => ("number", text(expression)),
        Expression::BigIntLiteral(_) => ("bigint", text(expression)),
        Expression::RegExpLiteral(_) => ("regexp", text(expression)),
        Expression::StringLiteral(s) => ("string", s.value.display().to_string()),
        Expression::TemplateLiteral(t) => ("template", template_text(t)),
        Expression::Identifier(name) => ("name", name.name.to_string()),
        Expression::ThisExpression(_) => ("this", String::new()),
        Expression::Super(_) => ("super", String::new()),
        Expression::ImportMeta(_) | Expression::NewTarget(_) => ("meta", text(expression)),
        Expression::ArrayExpression(_) => ("array", String::new()),
        Expression::ObjectExpression(_) => ("object", String::new()),
        Expression::ArrowFunctionExpression(_) => ("function", String::new()),
        Expression::FunctionExpression(f) => ("function", binding_name(f.id.as_ref())),
        Expression::ClassExpression(c) => ("class", binding_name(c.id.as_ref())),
        Expression::CallExpression(call) => ("call", callee_name(&call.callee)),
        Expression::NewExpression(new) => ("new", callee_name(&new.callee)),
        Expression::StaticMemberExpression(m) => ("member", m.property.name.to_string()),
        Expression::ComputedMemberExpression(m) => ("member", computed_name(m)),
        Expression::PrivateFieldExpression(m) => ("member", private_name(m)),
        Expression::UnaryExpression(u) => ("unary", u.operator.as_str().to_owned()),
        Expression::UpdateExpression(u) => ("update", u.operator.as_str().to_owned()),
        Expression::BinaryExpression(b) => ("binary", b.operator.as_str().to_owned()),
        Expression::PrivateInExpression(_) => ("binary", "in".to_owned()),
        Expression::LogicalExpression(l) => ("logical", l.operator.as_str().to_owned()),
        Expression::ConditionalExpression(_) => ("conditional", String::new()),
        Expression::AssignmentExpression(a) => ("assign", a.operator.as_str().to_owned()),
        Expression::SequenceExpression(_) => ("sequence", String::new()),
        Expression::AwaitExpression(_) => ("await", String::new()),
        Expression::YieldExpression(_) => ("yield", String::new()),
        Expression::TaggedTemplateExpression(_) => ("tagged_template", String::new()),
        Expression::ImportExpression(_) => ("import", String::new()),
        Expression::TSAsExpression(_) | Expression::TSTypeAssertion(_) => ("as", String::new()),
        Expression::TSSatisfiesExpression(_) => ("satisfies", String::new()),
        Expression::TSInstantiationExpression(_) => ("instantiation", String::new()),
        Expression::JSXElement(_) | Expression::JSXFragment(_) => ("jsx", String::new()),
        Expression::V8IntrinsicExpression(_) => ("other", String::new()),
    };
    Some(described)
}

/// The facts of what an expression is made of.
fn parts(cx: &mut Cx<'_, '_>, id: &str, expression: &Expression<'_>) {
    match expression {
        Expression::Identifier(name) => {
            let to = cx.ids.names(cx.scoping, name);
            cx.put("ts:names", &[id, &to]);
        }
        Expression::TemplateLiteral(t) => {
            operands(cx, id, t.expressions.iter());
            template_parts(cx, id, t);
        }
        Expression::ArrayExpression(array) => {
            for element in &array.elements {
                if let ArrayExpressionElement::SpreadElement(spread) = element {
                    let of = cx.expression(&spread.argument);
                    cx.put("ts:spread", &[id, &of]);
                }
            }
        }
        Expression::ObjectExpression(object) => properties(cx, id, object),
        Expression::CallExpression(call) => call_parts(cx, id, call),
        Expression::NewExpression(new) => new_parts(cx, id, new),
        Expression::StaticMemberExpression(m) => static_member(cx, id, m),
        Expression::ComputedMemberExpression(m) => computed_member(cx, id, m),
        Expression::PrivateFieldExpression(m) => private_member(cx, id, m),
        _ => operator_parts(cx, id, expression),
    }
}

/// The operands of operators, assertions and the rest.
fn operator_parts(cx: &mut Cx<'_, '_>, id: &str, expression: &Expression<'_>) {
    match expression {
        Expression::UnaryExpression(u) => operands(cx, id, [&u.argument]),
        Expression::BinaryExpression(b) => operands(cx, id, [&b.left, &b.right]),
        Expression::PrivateInExpression(p) => operands(cx, id, [&p.right]),
        Expression::LogicalExpression(l) => operands(cx, id, [&l.left, &l.right]),
        Expression::ConditionalExpression(c) => {
            operands(cx, id, [&c.test, &c.consequent, &c.alternate]);
        }
        Expression::AssignmentExpression(a) => {
            operands(cx, id, [&a.right]);
            assigned(cx, a.operator.as_str(), &a.left, &a.right);
        }
        Expression::SequenceExpression(s) => operands(cx, id, s.expressions.iter()),
        Expression::AwaitExpression(a) => operands(cx, id, [&a.argument]),
        Expression::YieldExpression(y) => operands(cx, id, y.argument.iter()),
        Expression::TaggedTemplateExpression(t) => {
            operands(cx, id, [&t.tag]);
            template_parts(cx, id, &t.quasi);
        }
        Expression::ImportExpression(i) => operands(cx, id, [&i.source]),
        Expression::TSAsExpression(a) => {
            assertion(cx, id, &a.expression, &a.type_annotation);
        }
        Expression::TSTypeAssertion(a) => {
            assertion(cx, id, &a.expression, &a.type_annotation);
        }
        Expression::TSSatisfiesExpression(s) => {
            operands(cx, id, [&s.expression]);
            let ty = cx.ty(&s.type_annotation);
            cx.put("ts:expr_type", &[id, &ty]);
        }
        Expression::TSInstantiationExpression(i) => operands(cx, id, [&i.expression]),
        _ => {}
    }
}

fn operands<'e, 'a: 'e>(
    cx: &mut Cx<'_, '_>,
    id: &str,
    of: impl IntoIterator<Item = &'e Expression<'a>>,
) {
    for (at, operand) in of.into_iter().enumerate() {
        let operand = cx.expression(operand);
        cx.number("ts:operand", id, at, &operand);
    }
}

/// An assertion assigned to, `(x as T) = v`: an `as` (or `satisfies`) expression, as one
/// that's read is.
pub(crate) fn assertion_target(cx: &mut Cx<'_, '_>, target: &SimpleAssignmentTarget<'_>) {
    let (node, kind, span) = match target {
        SimpleAssignmentTarget::TSAsExpression(a) => (a.node_id(), "as", a.span),
        SimpleAssignmentTarget::TSTypeAssertion(a) => (a.node_id(), "as", a.span),
        SimpleAssignmentTarget::TSSatisfiesExpression(s) => (s.node_id(), "satisfies", s.span),
        _ => return,
    };
    let id = cx.id(node, Kind::Expression);
    let within = cx.within(node);
    cx.put_at("ts:expr", &[&id, &within, kind, ""], span);
    cx.node_link("ts:expr_node", &id, node);
    match target {
        SimpleAssignmentTarget::TSAsExpression(a) => {
            assertion(cx, &id, &a.expression, &a.type_annotation);
        }
        SimpleAssignmentTarget::TSTypeAssertion(a) => {
            assertion(cx, &id, &a.expression, &a.type_annotation);
        }
        SimpleAssignmentTarget::TSSatisfiesExpression(s) => {
            operands(cx, &id, [&s.expression]);
            let ty = cx.ty(&s.type_annotation);
            cx.put("ts:expr_type", &[&id, &ty]);
        }
        _ => {}
    }
}

/// `x as T` and `<T>x`: what's asserted and the type.
fn assertion(cx: &mut Cx<'_, '_>, id: &str, of: &Expression<'_>, ty: &oxc_ast::ast::TSType<'_>) {
    operands(cx, id, [of]);
    let ty = cx.ty(ty);
    cx.put("ts:expr_type", &[id, &ty]);
}

/// `x = value`: what `x` is given, if it's a name.
fn assigned(
    cx: &mut Cx<'_, '_>,
    operator: &str,
    target: &AssignmentTarget<'_>,
    value: &Expression<'_>,
) {
    let AssignmentTarget::AssignmentTargetIdentifier(name) = target else {
        return;
    };
    if operator != "=" {
        return;
    }
    let binding = cx.ids.names(cx.scoping, name);
    let value = cx.expression(value);
    cx.put("ts:assigned", &[&binding, &value]);
}

fn properties(cx: &mut Cx<'_, '_>, id: &str, object: &ObjectExpression<'_>) {
    for property in &object.properties {
        match property {
            ObjectPropertyKind::ObjectProperty(property) => {
                let key = key_name(cx, &property.key);
                let value = cx.expression(&property.value);
                cx.put("ts:property", &[id, &key, &value]);
            }
            ObjectPropertyKind::SpreadProperty(spread) => {
                let of = cx.expression(&spread.argument);
                cx.put("ts:spread", &[id, &of]);
            }
        }
    }
}

fn call_parts(cx: &mut Cx<'_, '_>, id: &str, call: &CallExpression<'_>) {
    operands(cx, id, [&call.callee]);
    arguments(cx, id, &call.arguments);
}

fn new_parts(cx: &mut Cx<'_, '_>, id: &str, new: &NewExpression<'_>) {
    operands(cx, id, [&new.callee]);
    arguments(cx, id, &new.arguments);
}

/// A call's arguments; `...xs` is an expression of its own, a `spread`.
fn arguments(cx: &mut Cx<'_, '_>, id: &str, arguments: &[Argument<'_>]) {
    for (at, argument) in arguments.iter().enumerate() {
        let argument = match argument {
            Argument::SpreadElement(spread) => {
                let node = spread.node_id();
                let spread_id = cx.id(node, Kind::Expression);
                let within = cx.within(node);
                cx.put_at("ts:expr", &[&spread_id, &within, "spread", ""], spread.span);
                operands(cx, &spread_id, [&spread.argument]);
                spread_id
            }
            argument => cx.expression(argument.to_expression()),
        };
        cx.number("ts:argument", id, at, &argument);
    }
}

fn static_member(cx: &mut Cx<'_, '_>, id: &str, member: &StaticMemberExpression<'_>) {
    operands(cx, id, [&member.object]);
}

fn computed_member(cx: &mut Cx<'_, '_>, id: &str, member: &ComputedMemberExpression<'_>) {
    operands(cx, id, [&member.object, &member.expression]);
}

fn private_member(cx: &mut Cx<'_, '_>, id: &str, member: &PrivateFieldExpression<'_>) {
    operands(cx, id, [&member.object]);
}

/// The name a call calls by: its function's, or its method's.
fn callee_name(callee: &Expression<'_>) -> String {
    match callee.without_parentheses() {
        Expression::Identifier(name) => name.name.to_string(),
        Expression::StaticMemberExpression(m) => m.property.name.to_string(),
        Expression::ComputedMemberExpression(m) => computed_name(m),
        Expression::PrivateFieldExpression(m) => private_name(m),
        Expression::ChainExpression(chain) => match &chain.expression {
            ChainElement::StaticMemberExpression(m) => m.property.name.to_string(),
            ChainElement::ComputedMemberExpression(m) => computed_name(m),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// `x["name"]`'s name; empty for `x[key]`.
fn computed_name(member: &ComputedMemberExpression<'_>) -> String {
    match member.expression.without_parentheses() {
        Expression::StringLiteral(s) => s.value.display().to_string(),
        Expression::TemplateLiteral(t) if t.expressions.is_empty() => template_text(t),
        _ => String::new(),
    }
}

fn private_name(member: &PrivateFieldExpression<'_>) -> String {
    format!("#{}", member.field.name)
}

/// Ordered static segments of a template or tagged template literal, preserving empty
/// leading, trailing and intermediate segments so indices stay aligned with interpolations.
fn template_parts(cx: &mut Cx<'_, '_>, id: &str, template: &TemplateLiteral<'_>) {
    for (at, quasi) in template.quasis.iter().enumerate() {
        let raw = quasi.value.raw.as_str();
        let cooked = quasi
            .value
            .cooked
            .as_ref()
            .map_or_else(|| raw.to_owned(), |cooked| cooked.display().to_string());
        let at = u32::try_from(at).unwrap_or(u32::MAX);
        let tuple = vec![
            cx.out.str(id),
            at.into(),
            cx.out.str(&cooked),
            cx.out.str(raw),
        ];
        cx.out.row("ts:template_part", tuple);
    }
}

/// A template's text, if it has no expressions; else empty.
fn template_text(template: &TemplateLiteral<'_>) -> String {
    match (template.expressions.is_empty(), template.quasis.first()) {
        (true, Some(quasi)) => quasi.value.cooked.as_ref().map_or_else(
            || quasi.value.raw.to_string(),
            |cooked| cooked.display().to_string(),
        ),
        _ => String::new(),
    }
}

fn binding_name(id: Option<&oxc_ast::ast::BindingIdentifier<'_>>) -> String {
    id.map_or_else(String::new, |id| id.name.to_string())
}

/// A property's name: as written, or its string; a computed one is its text in brackets.
pub(crate) fn key_name(cx: &Cx<'_, '_>, key: &PropertyKey<'_>) -> String {
    match key {
        PropertyKey::PrivateIdentifier(private) => format!("#{}", private.name),
        key => key.static_name().map_or_else(
            || format!("[{}]", cx.text(key.span())),
            |name| name.display().to_string(),
        ),
    }
}
