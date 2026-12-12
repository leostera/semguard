//! What `extract` and `body` both read from `syn`'s trees.

use proc_macro2::Span;

use crate::summary::{RustPath, Visibility};

/// The line a span starts on.
pub fn line(span: Span) -> u32 {
    u32::try_from(span.start().line).unwrap_or(u32::MAX)
}

/// The line a span ends on.
pub fn line_end(span: Span) -> u32 {
    u32::try_from(span.end().line).unwrap_or(u32::MAX)
}

/// A path as written, without its generic arguments.
pub fn rust_path(path: &syn::Path) -> RustPath {
    RustPath {
        global: path.leading_colon.is_some(),
        segments: path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect(),
    }
}

/// A path as a `::`-joined string without generic arguments.
pub fn path_string(path: &syn::Path) -> String {
    rust_path(path).display()
}

/// Visibility of an item or field.
pub fn visibility(vis: &syn::Visibility) -> Visibility {
    match vis {
        syn::Visibility::Public(_) => Visibility::Public,
        syn::Visibility::Inherited => Visibility::Private,
        syn::Visibility::Restricted(restricted) => {
            let path = path_string(&restricted.path);
            match path.as_str() {
                "crate" => Visibility::Crate,
                "super" => Visibility::Super,
                "self" => Visibility::Private,
                _ => Visibility::In(path),
            }
        }
    }
}
