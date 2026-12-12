//! A file summary: what one Rust file declares and names, extracted by `syn`.
//!
//! A summary depends only on the file's bytes, not on where the file sits in the module
//! tree, so it is cached by content (RFD0001, "Extracting Rust"). Bump [`VERSION`] whenever
//! what [`crate::extract::summarize`] produces changes.

use serde::{Deserialize, Serialize};

/// The summary format's version: part of the cache key.
pub const VERSION: u32 = 18;

/// What one file declares and names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSummary {
    /// Every item, in source order; an item's scope is always an earlier item or the file.
    pub items: Vec<Item>,
    pub uses: Vec<Use>,
    pub paths: Vec<PathRef>,
    pub method_calls: Vec<MethodCall>,
    /// Scopes with an `unsafe` block in them.
    pub unsafe_blocks: Vec<Scope>,
    /// Every function's signature, and its body's if it has one, in item order.
    pub functions: Vec<Function>,
    /// The fields of every struct, union and variant, in item order.
    pub fields: Vec<Field>,
    /// Literals written in code, outside macro calls; strings only up to
    /// [`MAX_LITERAL`] characters.
    pub literals: Vec<Literal>,
    /// Why the file couldn't be parsed, if it couldn't.
    pub error: Option<String>,
    /// The digest of what it declares ([`crate::resolve::interface`]): what resolving
    /// another file reads of it.
    pub interface: Option<semguard_cache::Digest>,
}

/// An item's index in its file's [`FileSummary::items`].
pub type ItemIx = u32;

/// The innermost item something is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Scope {
    /// The file's own module, outside any item.
    File,
    Item(ItemIx),
}

/// A declared item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Its name; empty for an impl.
    pub name: String,
    pub kind: ItemKind,
    pub scope: Scope,
    pub visibility: Visibility,
    pub line: u32,
    /// Byte offset of this item's name (or `impl` keyword) in the file, for linking
    /// `rust:decl_node` during ephemeral AST emission.
    pub byte_start: u32,
    /// Its attributes' paths (`test`, `cfg`, `tokio::test`).
    pub attributes: Vec<String>,
    /// What it derives, as written (`Debug`, `serde::Serialize`).
    pub derives: Vec<String>,
    /// Under `#[cfg(test)]` (this item; its ancestors are known when assembling).
    pub cfg_test: bool,
    /// An `unsafe fn`.
    pub is_unsafe: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemKind {
    /// `mod name { ... }`: its items are in this file, scoped to it.
    InlineModule,
    /// `mod name;`: its items are in another file, found from `#[path]` or the name.
    FileModule {
        path: Option<String>,
    },
    Function,
    Struct,
    Enum,
    Variant,
    Union,
    Trait,
    /// A type alias, or a trait's or impl's associated type.
    Type,
    Const,
    Static,
    /// `macro_rules! name`.
    Macro,
    /// `impl Trait for SelfType`, or `impl SelfType`. `self_type` is `None` when the self
    /// type isn't a path (`impl Trait for (A, B)`).
    Impl {
        self_type: Option<RustPath>,
        trait_: Option<RustPath>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Visibility {
    Public,
    Crate,
    Super,
    In(String),
    Private,
}

impl Visibility {
    #[must_use]
    pub fn as_fact(&self) -> String {
        match self {
            Self::Public => "pub".to_owned(),
            Self::Crate => "pub(crate)".to_owned(),
            Self::Super => "pub(super)".to_owned(),
            Self::In(path) => format!("pub(in {path})"),
            Self::Private => "private".to_owned(),
        }
    }
}

/// A path as written, without generic arguments: `::std::env::var` or `crate::graph::Graph`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RustPath {
    /// Written with a leading `::`.
    pub global: bool,
    pub segments: Vec<String>,
}

impl RustPath {
    #[must_use]
    pub fn display(&self) -> String {
        let joined = self.segments.join("::");
        if self.global {
            format!("::{joined}")
        } else {
            joined
        }
    }
}

/// One name a `use` (or `extern crate`) brings into scope, or one glob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Use {
    pub scope: Scope,
    pub path: RustPath,
    pub kind: UseKind,
    pub visibility: Visibility,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UseKind {
    /// Brings the path's target in as `alias` (its own name, unless renamed).
    Named { alias: String },
    /// Brings in everything the path's target holds.
    Glob,
}

/// A path written in code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRef {
    pub scope: Scope,
    pub path: RustPath,
    pub kind: PathKind,
    pub line: u32,
}

/// Where a path is written, which says which namespace it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PathKind {
    Call,
    Type,
    Value,
    Macro,
    /// An impl's trait or self type.
    Impl,
}

/// `receiver.name(...)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodCall {
    pub scope: Scope,
    pub name: String,
    pub line: u32,
    /// Where `name` starts in its line, in bytes from 0: where a type checker's index
    /// (SCIP) says the call is.
    pub column: u32,
}

/// A function: its size and signature, and its body's shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Function {
    pub item: ItemIx,
    /// From `fn` to the closing brace (to the parameters' `)` without a body).
    pub lines: u32,
    /// Those of its lines with code on them: not blank, nor only a comment.
    pub code_lines: u32,
    /// `self` first, if it takes it.
    pub params: Vec<Param>,
    /// The return type as written; `()` when none is.
    pub returns: String,
    pub body: Option<Body>,
}

/// A parameter: its name (or pattern) and type, as written with a space only between two
/// words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub ty: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    /// The digest of its tokens.
    pub hash: String,
    /// The digest of its tokens with every name and literal the same.
    pub shape: String,
    /// What it passes its parameters on to, if that's all it does.
    pub forwards: Option<Forward>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Forward {
    /// A call of this path.
    Call(RustPath),
    /// A call of this method on `self` or a field of it.
    Method(String),
}

/// A field of a struct, union or variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub item: ItemIx,
    pub index: u32,
    /// Its name, or its index for a tuple field.
    pub name: String,
    pub ty: String,
    pub visibility: Visibility,
    /// Attribute paths on the field (e.g. `serde`, `debug`, `cfg`).
    pub attributes: Vec<String>,
}

/// Strings longer than this are fixtures or prose, not constants a rule asks about.
pub const MAX_LITERAL: usize = 100;

/// A literal written in code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Literal {
    pub scope: Scope,
    pub kind: LiteralKind,
    /// A string's value; a number's digits, without a suffix.
    pub text: String,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiteralKind {
    Str,
    Int,
    Float,
}

impl LiteralKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Str => "str",
            Self::Int => "int",
            Self::Float => "float",
        }
    }
}

pub use semguard_graph::comments::{CommentKind, Placement};
