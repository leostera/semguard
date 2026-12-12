//! Types as facts.
//!
//! - `ts:type(T, Kind, Name, File, Line)`: every type written, but parentheses: a keyword
//!   (`unknown`, `string`, ...), a `reference` (its name as written), a `union`, a
//!   `type_literal` (`{ ... }`), a `mapped` type, a `function` type, and the rest.
//! - `ts:type_part(T, I, U)`: a union's or intersection's members, a reference's type
//!   arguments, an array's element, and so on, in order.
//! - `ts:type_member(T, Name, U, Optional)` and `ts:type_index(T, Key, Value)`: what a type
//!   literal or interface has; a mapped type's keys and values are its index.
//! - `ts:type_names(T, B)`: what a reference names: a binding, an import, or a global.
//! - `ts:alias(A, T)`, `ts:type_param(Owner, I, P)`, `ts:type_bound(P, T)`,
//!   `ts:type_default(P, T)`, `ts:type_extends(I, Name)`.
//! - `ts:expands(T, U)`: a reference to a type alias of the file stands for `U`: the
//!   alias's type, or, for a generic one, a copy of it with its parameters replaced by
//!   the reference's arguments (or their defaults). A copy's types are `ts:expanded`, and
//!   written where the reference is.

use oxc_ast::AstKind;
use oxc_ast::ast::{
    TSSignature, TSTupleElement, TSType, TSTypeAliasDeclaration, TSTypeName,
    TSTypeParameterDeclaration, TSTypePredicateName, TSTypeReference,
};
use oxc_span::GetSpan;
use oxc_syntax::node::NodeId;
use oxc_syntax::symbol::{SymbolFlags, SymbolId};
use rustc_hash::FxHashMap;

use crate::cx::Cx;
use crate::ids::{Ids, Kind};
use crate::values::key_name;

/// How deep an expansion goes, through aliases expanding to aliases.
const DEPTH: u8 = 8;
/// How many types a file's expansions may copy, in all. Past it, nothing more is.
const BUDGET: u32 = 20_000;

/// The file's expansions so far, each once.
#[derive(Default)]
pub(crate) struct Expansions {
    done: FxHashMap<(NodeId, Vec<String>), Option<String>>,
    copied: u32,
}

/// A copy being made: what it's named after, and where it's written.
struct Copying {
    root: String,
    line: u32,
    count: u32,
}

/// The facts of a type written where a type goes.
/// The facts of a type; and its name, if it's made of others (not a keyword, a literal,
/// nor a reference without type arguments): what's compared by how it's written.
pub(crate) fn ty(
    cx: &mut Cx<'_, '_>,
    expansions: &mut Expansions,
    ty: &TSType<'_>,
    expand_aliases: bool,
) -> Option<String> {
    if let TSType::TSParenthesizedType(_) = ty {
        return None;
    }
    let id = cx.ty(ty);
    let (kind, name) = describe(cx, ty);
    cx.put_at("ts:type", &[&id, kind, &name], ty.span());
    let parts = structure(cx, &id, ty, &mut |cx, part| cx.ty(part));
    let composite = match ty {
        TSType::TSTypeReference(r) => r.type_arguments.is_some() && !is_const(r),
        _ => !matches!(kind, "literal" | "this" | "other" | "const") && keyword(ty).is_none(),
    };
    let composite = composite.then(|| id.clone());
    let TSType::TSTypeReference(reference) = ty else {
        return composite;
    };
    names(cx, &id, reference);
    if expand_aliases && let Some(alias) = alias_of(cx, reference) {
        let line = cx.line(ty.span());
        let mut copying = Copying {
            root: id.clone(),
            line,
            count: 0,
        };
        if let Some(to) = expand(cx, expansions, &mut copying, alias, &parts, 0) {
            cx.put("ts:expands", &[&id, &to]);
        }
    }
    composite
}

/// The facts of a node that declares types.
pub(crate) fn node(cx: &mut Cx<'_, '_>, kind: AstKind<'_>) {
    match kind {
        AstKind::TSTypeAliasDeclaration(alias) => {
            if let Some(binding) = binding(cx, alias.id.symbol_id.get()) {
                let ty = cx.ty(&alias.type_annotation);
                cx.put("ts:alias", &[&binding, &ty]);
            }
        }
        AstKind::TSInterfaceDeclaration(interface) => {
            let Some(binding) = binding(cx, interface.id.symbol_id.get()) else {
                return;
            };
            members(cx, &binding, &interface.body.body, &mut |cx, part| {
                cx.ty(part)
            });
            for heritage in &interface.extends {
                let name = cx.text(heritage.type_name.span());
                cx.put("ts:type_extends", &[&binding, name]);
            }
        }
        AstKind::TSTypeParameterDeclaration(declaration) => parameters(cx, declaration),
        AstKind::TSMethodSignature(method) => {
            let id = cx.id(method.node_id(), Kind::Function);
            let name = key_name(cx, &method.key);
            cx.put_at("ts:type", &[&id, "function", &name], method.span);
        }
        _ => {}
    }
}

fn binding(cx: &Cx<'_, '_>, symbol: Option<SymbolId>) -> Option<String> {
    cx.ids.binding(symbol?).map(str::to_owned)
}

/// `<T extends U = V, ...>`: each parameter of what declares them.
fn parameters(cx: &mut Cx<'_, '_>, declaration: &TSTypeParameterDeclaration<'_>) {
    let owner_node = cx.nodes.parent_id(declaration.node_id());
    let own = match cx.nodes.kind(owner_node) {
        AstKind::TSTypeAliasDeclaration(alias) => alias.id.symbol_id.get(),
        AstKind::TSInterfaceDeclaration(interface) => interface.id.symbol_id.get(),
        AstKind::Class(class) => class.id.as_ref().and_then(|id| id.symbol_id.get()),
        _ => None,
    };
    let owner = match binding(cx, own) {
        Some(owner) => owner,
        None => cx.id(owner_node, Kind::Function),
    };
    for (at, parameter) in declaration.params.iter().enumerate() {
        let Some(binding) = binding(cx, parameter.name.symbol_id.get()) else {
            continue;
        };
        cx.number("ts:type_param", &owner, at, &binding);
        if let Some(bound) = &parameter.constraint {
            let bound = cx.ty(bound);
            cx.put("ts:type_bound", &[&binding, &bound]);
        }
        if let Some(default) = &parameter.default {
            let default = cx.ty(default);
            cx.put("ts:type_default", &[&binding, &default]);
        }
    }
}

/// What a type is, and its name, where it has one.
fn describe(cx: &Cx<'_, '_>, ty: &TSType<'_>) -> (&'static str, String) {
    let text = || cx.text(ty.span()).to_owned();
    let none = String::new;
    match ty {
        TSType::TSTypeReference(r) if is_const(r) => ("const", "const".to_owned()),
        TSType::TSTypeReference(r) => ("reference", cx.text(r.type_name.span()).to_owned()),
        TSType::TSUnionType(_) => ("union", none()),
        TSType::TSIntersectionType(_) => ("intersection", none()),
        TSType::TSArrayType(_) => ("array", none()),
        TSType::TSTupleType(_) => ("tuple", none()),
        TSType::TSTypeLiteral(_) => ("type_literal", none()),
        TSType::TSMappedType(m) => ("mapped", m.key.name.to_string()),
        TSType::TSFunctionType(_) | TSType::TSConstructorType(_) => ("function", none()),
        TSType::TSConditionalType(_) => ("conditional", none()),
        TSType::TSInferType(i) => ("infer", i.type_parameter.name.name.to_string()),
        TSType::TSIndexedAccessType(_) => ("indexed", none()),
        TSType::TSTypeOperatorType(o) => ("operator", o.operator.to_str().to_owned()),
        TSType::TSTypeQuery(_) => ("query", text()),
        TSType::TSTemplateLiteralType(_) => ("template", text()),
        TSType::TSLiteralType(_) => ("literal", text()),
        TSType::TSTypePredicate(p) => ("predicate", predicate_name(&p.parameter_name)),
        TSType::TSThisType(_) => ("this", none()),
        TSType::TSImportType(_) => ("import", text()),
        TSType::TSNamedTupleMember(m) => ("named_member", m.label.name.to_string()),
        ty => (keyword(ty).unwrap_or("other"), none()),
    }
}

fn keyword(ty: &TSType<'_>) -> Option<&'static str> {
    Some(match ty {
        TSType::TSAnyKeyword(_) => "any",
        TSType::TSBigIntKeyword(_) => "bigint",
        TSType::TSBooleanKeyword(_) => "boolean",
        TSType::TSIntrinsicKeyword(_) => "intrinsic",
        TSType::TSNeverKeyword(_) => "never",
        TSType::TSNullKeyword(_) => "null",
        TSType::TSNumberKeyword(_) => "number",
        TSType::TSObjectKeyword(_) => "object",
        TSType::TSStringKeyword(_) => "string",
        TSType::TSSymbolKeyword(_) => "symbol",
        TSType::TSUndefinedKeyword(_) => "undefined",
        TSType::TSUnknownKeyword(_) => "unknown",
        TSType::TSVoidKeyword(_) => "void",
        _ => return None,
    })
}

/// `as const`: written as a reference to `const`, which isn't a type.
fn is_const(reference: &TSTypeReference<'_>) -> bool {
    matches!(&reference.type_name, TSTypeName::IdentifierReference(name) if name.name == "const")
        && reference.type_arguments.is_none()
}

fn predicate_name(name: &TSTypePredicateName<'_>) -> String {
    match name {
        TSTypePredicateName::Identifier(name) => name.name.to_string(),
        TSTypePredicateName::This(_) => "this".to_owned(),
    }
}

/// The facts of what a type is made of, each part named by `part`; its parts' names.
fn structure(
    cx: &mut Cx<'_, '_>,
    id: &str,
    ty: &TSType<'_>,
    part: &mut dyn FnMut(&mut Cx<'_, '_>, &TSType<'_>) -> String,
) -> Vec<String> {
    let mut of: Vec<&TSType<'_>> = Vec::new();
    match ty {
        TSType::TSTypeReference(r) => of.extend(r.type_arguments.iter().flat_map(|a| &a.params)),
        TSType::TSUnionType(u) => of.extend(&u.types),
        TSType::TSIntersectionType(i) => of.extend(&i.types),
        TSType::TSArrayType(a) => of.push(&a.element_type),
        TSType::TSTupleType(t) => of.extend(t.element_types.iter().map(element)),
        TSType::TSTypeOperatorType(o) => of.push(&o.type_annotation),
        TSType::TSIndexedAccessType(i) => of.extend([&i.object_type, &i.index_type]),
        TSType::TSConditionalType(c) => {
            of.extend([&c.check_type, &c.extends_type, &c.true_type, &c.false_type]);
        }
        TSType::TSTypePredicate(p) => {
            of.extend(p.type_annotation.iter().map(|a| &a.type_annotation));
        }
        TSType::TSNamedTupleMember(m) => of.push(element(&m.element_type)),
        TSType::TSTypeLiteral(literal) => members(cx, id, &literal.members, part),
        TSType::TSMappedType(mapped) => {
            if let Some(value) = &mapped.type_annotation {
                let (key, value) = (part(cx, &mapped.constraint), part(cx, value));
                cx.put("ts:type_index", &[id, &key, &value]);
            }
        }
        _ => {}
    }
    let mut parts = Vec::with_capacity(of.len());
    for (at, ty) in of.into_iter().enumerate() {
        let named = part(cx, ty);
        cx.number("ts:type_part", id, at, &named);
        parts.push(named);
    }
    parts
}

fn element<'t, 'a>(element: &'t TSTupleElement<'a>) -> &'t TSType<'a> {
    match element {
        TSTupleElement::TSOptionalType(optional) => &optional.type_annotation,
        TSTupleElement::TSRestType(rest) => &rest.type_annotation,
        element => element.to_ts_type(),
    }
}

/// A type literal's or interface's members: properties, methods and index signatures.
fn members(
    cx: &mut Cx<'_, '_>,
    owner: &str,
    members: &[TSSignature<'_>],
    part: &mut dyn FnMut(&mut Cx<'_, '_>, &TSType<'_>) -> String,
) {
    for member in members {
        match member {
            TSSignature::TSPropertySignature(property) => {
                let name = key_name(cx, &property.key);
                let ty = property
                    .type_annotation
                    .as_ref()
                    .map_or_else(String::new, |ty| part(cx, &ty.type_annotation));
                let optional = if property.optional {
                    "optional"
                } else {
                    "required"
                };
                cx.put("ts:type_member", &[owner, &name, &ty, optional]);
            }
            TSSignature::TSMethodSignature(method) => {
                let name = key_name(cx, &method.key);
                let id = cx.id(method.node_id(), Kind::Function);
                let optional = if method.optional {
                    "optional"
                } else {
                    "required"
                };
                cx.put("ts:type_member", &[owner, &name, &id, optional]);
            }
            TSSignature::TSIndexSignature(index) => {
                let key = part(cx, &index.parameter.type_annotation.type_annotation);
                let value = part(cx, &index.type_annotation.type_annotation);
                cx.put("ts:type_index", &[owner, &key, &value]);
            }
            _ => {}
        }
    }
}

fn names(cx: &mut Cx<'_, '_>, id: &str, reference: &TSTypeReference<'_>) {
    if let TSTypeName::IdentifierReference(name) = &reference.type_name {
        let to = cx.ids.names(cx.scoping, name);
        cx.put("ts:type_names", &[id, &to]);
    }
}

/// The type alias of the file a reference names, if it names one.
fn alias_of<'a>(
    cx: &Cx<'_, 'a>,
    reference: &TSTypeReference<'_>,
) -> Option<&'a TSTypeAliasDeclaration<'a>> {
    let TSTypeName::IdentifierReference(name) = &reference.type_name else {
        return None;
    };
    let symbol = Ids::symbol(cx.scoping, name)?;
    if !cx
        .scoping
        .symbol_flags(symbol)
        .contains(SymbolFlags::TypeAlias)
    {
        return None;
    }
    match cx.nodes.kind(cx.scoping.symbol_declaration(symbol)) {
        AstKind::TSTypeAliasDeclaration(alias) => Some(alias),
        _ => None,
    }
}

/// What a reference to `alias` with `arguments` stands for.
fn expand(
    cx: &mut Cx<'_, '_>,
    expansions: &mut Expansions,
    copying: &mut Copying,
    alias: &TSTypeAliasDeclaration<'_>,
    arguments: &[String],
    depth: u8,
) -> Option<String> {
    let parameters = alias
        .type_parameters
        .as_ref()
        .map_or(&[][..], |p| &p.params[..]);
    if parameters.is_empty() {
        return Some(cx.ty(&alias.type_annotation));
    }
    let key = (alias.node_id(), arguments.to_vec());
    if let Some(done) = expansions.done.get(&key) {
        return done.clone();
    }
    if depth >= DEPTH || expansions.copied >= BUDGET {
        return None;
    }
    let mut replaced: FxHashMap<SymbolId, String> = FxHashMap::default();
    for (at, parameter) in parameters.iter().enumerate() {
        let argument = match (arguments.get(at), &parameter.default) {
            (Some(argument), _) => argument.clone(),
            (None, Some(default)) => copy(cx, expansions, copying, &replaced, default, depth + 1),
            (None, None) => return None,
        };
        replaced.insert(parameter.name.symbol_id.get()?, argument);
    }
    let body = &alias.type_annotation;
    let copied = copy(cx, expansions, copying, &replaced, body, depth + 1);
    expansions.done.insert(key, Some(copied.clone()));
    Some(copied)
}

/// A copy of `ty`, with the parameters `replaced` names replaced.
fn copy(
    cx: &mut Cx<'_, '_>,
    expansions: &mut Expansions,
    copying: &mut Copying,
    replaced: &FxHashMap<SymbolId, String>,
    ty: &TSType<'_>,
    depth: u8,
) -> String {
    let ty = match ty {
        TSType::TSParenthesizedType(inner) => {
            return copy(
                cx,
                expansions,
                copying,
                replaced,
                &inner.type_annotation,
                depth,
            );
        }
        ty => ty,
    };
    if let Some(argument) = parameter_of(cx, ty).and_then(|p| replaced.get(&p)) {
        return argument.clone();
    }
    let id = format!("{}^{}", copying.root, copying.count);
    copying.count += 1;
    expansions.copied += 1;
    let (kind, name) = describe(cx, ty);
    cx.put_line("ts:type", &[&id, kind, &name], copying.line);
    cx.put("ts:expanded", &[&id]);
    let parts = structure(cx, &id, ty, &mut |cx, part| {
        copy(cx, expansions, copying, replaced, part, depth)
    });
    if let TSType::TSTypeReference(reference) = ty {
        names(cx, &id, reference);
        if let Some(alias) = alias_of(cx, reference)
            && let Some(to) = expand(cx, expansions, copying, alias, &parts, depth + 1)
        {
            cx.put("ts:expands", &[&id, &to]);
        }
    }
    id
}

/// The type parameter a type is a reference to, if it is one.
fn parameter_of(cx: &Cx<'_, '_>, ty: &TSType<'_>) -> Option<SymbolId> {
    let TSType::TSTypeReference(reference) = ty else {
        return None;
    };
    let TSTypeName::IdentifierReference(name) = &reference.type_name else {
        return None;
    };
    Ids::symbol(cx.scoping, name)
}
