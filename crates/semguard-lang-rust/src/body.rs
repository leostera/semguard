//! What a function is beyond the names it uses: its size, its signature's types as
//! written, hashes of its body's tokens and of their shape, and whether it only forwards.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use semguard_cache::Digest;

use crate::summary::{Body, Field, Forward, Function, ItemIx, Param};
use crate::syntax::{line, line_end, path_string, rust_path, visibility};

/// Summarizes function `item`.
pub fn function(item: ItemIx, sig: &syn::Signature, body: Option<&syn::Block>) -> Function {
    let start = line(sig.fn_token.span);
    let end = body.map_or_else(
        || line_end(sig.paren_token.span.close()),
        |body| line_end(body.brace_token.span.close()),
    );
    let mut code = rustc_hash::FxHashSet::default();
    code_lines(sig.to_token_stream(), &mut code);
    if let Some(body) = body {
        code_lines(body.to_token_stream(), &mut code);
    }
    Function {
        item,
        lines: end.saturating_sub(start) + 1,
        code_lines: u32::try_from(code.len()).unwrap_or(u32::MAX),
        params: sig.inputs.iter().map(param).collect(),
        returns: match &sig.output {
            syn::ReturnType::Default => "()".to_owned(),
            syn::ReturnType::Type(_, ty) => text(ty),
        },
        body: body.map(|body| Body {
            hash: digest(body, Tokens::AsWritten),
            shape: digest(body, Tokens::Shape),
            forwards: forwards(sig, body),
        }),
    }
}

/// Adds the lines `tokens` are written on to `lines`: each token's, from its first line to
/// its last (a string over lines), and each group's delimiters'. A comment isn't a token,
/// so a line with only a comment, or nothing, isn't one of them.
fn code_lines(tokens: TokenStream, lines: &mut rustc_hash::FxHashSet<usize>) {
    for tree in tokens {
        match tree {
            TokenTree::Group(group) => {
                lines.insert(group.span_open().start().line);
                lines.insert(group.span_close().end().line);
                code_lines(group.stream(), lines);
            }
            other => {
                let span = other.span();
                lines.extend(span.start().line..=span.end().line);
            }
        }
    }
}

/// The fields of struct, union or variant `item`: named ones by name, others by position.
pub fn fields<'a>(item: ItemIx, fields: impl IntoIterator<Item = &'a syn::Field>) -> Vec<Field> {
    fields
        .into_iter()
        .enumerate()
        .map(|(index, field)| Field {
            item,
            index: u32::try_from(index).unwrap_or(u32::MAX),
            name: field
                .ident
                .as_ref()
                .map_or_else(|| index.to_string(), ToString::to_string),
            ty: text(&field.ty),
            visibility: visibility(&field.vis),
            attributes: field
                .attrs
                .iter()
                .map(|attr| path_string(attr.path()))
                .collect(),
        })
        .collect()
}

fn param(arg: &syn::FnArg) -> Param {
    match arg {
        syn::FnArg::Receiver(receiver) => Param {
            name: "self".to_owned(),
            ty: text(&receiver.ty),
        },
        syn::FnArg::Typed(typed) => Param {
            name: match &*typed.pat {
                syn::Pat::Ident(ident) => ident.ident.to_string(),
                pattern => text(pattern),
            },
            ty: text(&typed.ty),
        },
    }
}

/// Code as written, with a space only between two words (`&'a mut T`, `Result<T,Error>`,
/// `impl Fn(u8)->u8`), so the same type reads the same however it's spaced.
pub fn text(code: &impl ToTokens) -> String {
    let mut out = String::new();
    write_text(code.to_token_stream(), &mut out);
    out
}

fn write_text(tokens: TokenStream, out: &mut String) {
    for tree in tokens {
        match tree {
            TokenTree::Group(group) => {
                let (open, close) = delimiters(group.delimiter());
                out.push_str(open);
                write_text(group.stream(), out);
                out.push_str(close);
            }
            TokenTree::Ident(ident) => word(&ident.to_string(), out),
            TokenTree::Literal(literal) => word(&literal.to_string(), out),
            TokenTree::Punct(punct) => out.push(punct.as_char()),
        }
    }
}

fn word(word: &str, out: &mut String) {
    if out
        .chars()
        .last()
        .is_some_and(|last| last.is_alphanumeric() || last == '_' || last == '"')
    {
        out.push(' ');
    }
    out.push_str(word);
}

const fn delimiters(delimiter: Delimiter) -> (&'static str, &'static str) {
    match delimiter {
        Delimiter::Parenthesis => ("(", ")"),
        Delimiter::Brace => ("{", "}"),
        Delimiter::Bracket => ("[", "]"),
        Delimiter::None => ("", ""),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tokens {
    AsWritten,
    /// Every name and literal the same: two bodies that differ only in what they're called
    /// or the constants they use have one shape.
    Shape,
}

/// The first 16 hex digits of the BLAKE3 digest of a body's tokens: the same tokens, the
/// same digest, however they're spaced or commented.
fn digest(body: &syn::Block, tokens: Tokens) -> String {
    let mut out = String::new();
    write_tokens(body.to_token_stream(), tokens, &mut out);
    Digest::of_bytes(out.as_bytes()).short(16)
}

fn write_tokens(stream: TokenStream, tokens: Tokens, out: &mut String) {
    for tree in stream {
        match tree {
            TokenTree::Group(group) => {
                let (open, close) = delimiters(group.delimiter());
                out.push_str(open);
                write_tokens(group.stream(), tokens, out);
                out.push_str(close);
            }
            TokenTree::Ident(ident) => {
                let name = ident.to_string();
                if tokens == Tokens::Shape && !is_keyword(&name) {
                    out.push_str("$i");
                } else {
                    out.push_str(&name);
                }
            }
            TokenTree::Literal(literal) => match tokens {
                Tokens::Shape => out.push_str("$l"),
                Tokens::AsWritten => out.push_str(&literal.to_string()),
            },
            TokenTree::Punct(punct) => out.push(punct.as_char()),
        }
        out.push(' ');
    }
}

fn is_keyword(name: &str) -> bool {
    matches!(
        name,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "yield"
    )
}

/// What a body that is one call, passing the function's own parameters in order, calls:
/// a path (`inner(a, b)`, `Self::f(self, a)`), or a method on `self` or a field of it
/// (`self.inner.f(a)`). `.await` on the call is allowed.
fn forwards(sig: &syn::Signature, body: &syn::Block) -> Option<Forward> {
    let [syn::Stmt::Expr(expr, _)] = body.stmts.as_slice() else {
        return None;
    };
    let expr = match expr {
        syn::Expr::Await(awaited) => &*awaited.base,
        expr => expr,
    };
    let mut params = Vec::new();
    for arg in &sig.inputs {
        match arg {
            syn::FnArg::Receiver(_) => {}
            syn::FnArg::Typed(typed) => match &*typed.pat {
                syn::Pat::Ident(ident) if ident.subpat.is_none() => {
                    params.push(ident.ident.to_string());
                }
                _ => return None,
            },
        }
    }
    match expr {
        syn::Expr::Call(call) => {
            let syn::Expr::Path(path) = &*call.func else {
                return None;
            };
            let args = names(&call.args)?;
            let passes_self = sig.receiver().is_some()
                && args.first().is_some_and(|first| first == "self")
                && args[1..] == params;
            (args == params || passes_self).then(|| Forward::Call(rust_path(&path.path)))
        }
        syn::Expr::MethodCall(call) if is_self_or_field(&call.receiver) => {
            let args = names(&call.args)?;
            (args == params).then(|| Forward::Method(call.method.to_string()))
        }
        _ => None,
    }
}

/// Each argument's name, if every argument is just a name.
fn names<'a>(args: impl IntoIterator<Item = &'a syn::Expr>) -> Option<Vec<String>> {
    args.into_iter()
        .map(|arg| match arg {
            syn::Expr::Path(path) if path.qself.is_none() => {
                path.path.get_ident().map(ToString::to_string)
            }
            _ => None,
        })
        .collect()
}

fn is_self_or_field(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Path(path) => path.path.is_ident("self"),
        syn::Expr::Field(field) => is_self_or_field(&field.base),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summarize(source: &str) -> Function {
        let item: syn::ItemFn = syn::parse_str(source).unwrap();
        function(0, &item.sig, Some(&item.block))
    }

    fn method(source: &str) -> Function {
        let item: syn::ImplItemFn = syn::parse_str(source).unwrap();
        function(0, &item.sig, Some(&item.block))
    }

    #[test]
    fn a_signature_is_its_parameters_and_return_type_as_written() {
        let f = method(
            "fn f<'a>(&mut self, mut x: &'a mut Vec<u8>, (a, b): (u8, u8)) -> Result<impl Fn(u8) -> u8, Error> { todo!() }",
        );
        let params: Vec<(&str, &str)> = f
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.ty.as_str()))
            .collect();
        assert_eq!(
            params,
            [
                ("self", "&mut Self"),
                ("x", "&'a mut Vec<u8>"),
                ("(a,b)", "(u8,u8)")
            ]
        );
        assert_eq!(f.returns, "Result<impl Fn(u8)->u8,Error>");
        assert_eq!(summarize("fn g() {}").returns, "()");
    }

    #[test]
    fn lines_run_from_fn_to_the_closing_brace() {
        let f = summarize("fn f() {\n    a();\n\n    b();\n}");
        assert_eq!(f.lines, 5);
    }

    #[test]
    fn a_shape_is_the_same_whatever_its_names_and_constants() {
        let a = summarize("fn a(x: u8) -> u8 {\n    // add one\n    x + 1\n}")
            .body
            .unwrap();
        let b = summarize("fn b(y: u8) -> u8 { y + 2 }").body.unwrap();
        let c = summarize("fn c(x: u8) -> u8 { x + 1 }").body.unwrap();
        assert_ne!(a.hash, b.hash);
        assert_eq!(a.shape, b.shape);
        assert_eq!(a.hash, c.hash, "comments and spacing aren't tokens");
        let d = summarize("fn d(x: u8) -> u8 { if x > 1 { x } else { 1 } }")
            .body
            .unwrap();
        assert_ne!(a.shape, d.shape);
    }

    #[test]
    fn a_body_that_only_passes_its_parameters_on_forwards() {
        let path = |f: Function| match f.body.unwrap().forwards {
            Some(Forward::Call(path)) => path.display(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            path(summarize("fn f(a: u8, b: u8) -> u8 { inner::g(a, b) }")),
            "inner::g"
        );
        assert_eq!(
            path(method("fn f(&self, a: u8) { Self::g(self, a); }")),
            "Self::g"
        );
        assert!(matches!(
            method("async fn f(&self, a: u8) -> u8 { self.inner.go(a).await }").body.unwrap().forwards,
            Some(Forward::Method(name)) if name == "go"
        ));
        for not_forwarding in [
            "fn f(a: u8, b: u8) -> u8 { g(b, a) }",
            "fn f(a: u8) -> u8 { g(a, 1) }",
            "fn f(a: u8) -> u8 { g(a) + 1 }",
            "fn f(a: u8) -> u8 { let b = a; g(b) }",
            "fn f(a: u8) -> u8 { other.g(a) }",
        ] {
            assert!(
                summarize(not_forwarding).body.unwrap().forwards.is_none(),
                "{not_forwarding}"
            );
        }
    }

    #[test]
    fn fields_are_named_or_numbered() {
        let item: syn::ItemStruct = syn::parse_str("struct S(u8, Vec<String>);").unwrap();
        let found: Vec<(String, String)> = fields(3, &item.fields)
            .into_iter()
            .map(|f| (f.name, f.ty))
            .collect();
        assert_eq!(
            found,
            [
                ("0".to_owned(), "u8".to_owned()),
                ("1".to_owned(), "Vec<String>".to_owned())
            ]
        );
    }
}
