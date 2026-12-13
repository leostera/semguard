//! Symbols, what contains what, and what refers to what.

use std::fmt;
use std::sync::Arc;

use rustc_hash::FxHashMap;

/// A symbol's index in its [`Graph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolIx(u32);

impl SymbolIx {
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// What a symbol is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Crate,
    Module,
    Function,
    Struct,
    Enum,
    Variant,
    Union,
    Trait,
    Impl,
    /// A type alias, or a trait's associated type.
    Type,
    Const,
    Static,
    Macro,
    /// Anything outside the project, known only by its path.
    External,
    /// A kind in a frontend's own words (`class`, `protocol`): one Rust doesn't have.
    Other(&'static str),
    /// A kind in a frontend's own words that holds a namespace of items, as a module
    /// does: a Swift module, a C# project, a file.
    Namespace(&'static str),
}

impl SymbolKind {
    /// The name rules see, as in `symbol(S, module, _)`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Crate => "crate",
            Self::Module => "module",
            Self::Function => "function",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Variant => "variant",
            Self::Union => "union",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::Type => "type",
            Self::Const => "const",
            Self::Static => "static",
            Self::Macro => "macro",
            Self::External => "external",
            Self::Other(kind) | Self::Namespace(kind) => kind,
        }
    }

    /// Whether symbols of this kind hold a namespace of items: a crate's root or a module.
    #[must_use]
    pub const fn is_module(self) -> bool {
        matches!(self, Self::Crate | Self::Module | Self::Namespace(_))
    }
}

impl fmt::Display for SymbolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where something is written: a file relative to the project root, and a 1-based line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Location {
    pub file: Arc<str>,
    pub line: u32,
}

/// A node of the program's graph.
#[derive(Debug, Clone)]
pub struct Symbol {
    /// Its path, unique in the graph: `semguard_graph::Graph::lift`. Shared with every fact
    /// about the symbol.
    pub id: Arc<str>,
    pub kind: SymbolKind,
    /// The name it's declared with; empty for an impl.
    pub name: String,
    /// The symbol it's written in. `None` for a crate and for the root of an external path.
    pub parent: Option<SymbolIx>,
    /// Where it's defined; `None` for an external symbol.
    pub location: Option<Location>,
}

/// How a reference uses what it refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefKind {
    /// Imported by name or by glob.
    Use,
    /// Called: `f(...)`, `Type::new(...)`.
    Call,
    /// Named as a type.
    Type,
    /// Named as a value: a constant, a unit struct, a function passed along.
    Value,
    /// Invoked as a macro.
    Macro,
    /// Implemented, or implemented for: an impl's trait and self type.
    Impl,
    /// Possibly called as a method: `x.name(...)`, resolved by name only, so an
    /// over-approximation. Lifting ignores it.
    Method,
}

impl RefKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Use => "use",
            Self::Call => "call",
            Self::Type => "type",
            Self::Value => "value",
            Self::Macro => "macro",
            Self::Impl => "impl",
            Self::Method => "method",
        }
    }
}

/// A name written in `from` that resolves to `to`, at `site`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Reference {
    pub from: SymbolIx,
    pub to: SymbolIx,
    pub kind: RefKind,
    pub site: Location,
}

/// A program's symbols, their containment tree, and the references between them.
///
/// Invariants: every id is unique; a symbol's parent is added before it, so parents
/// always have smaller indexes; only crates and external roots have no parent.
#[derive(Debug, Default)]
pub struct Graph {
    symbols: Vec<Symbol>,
    by_id: FxHashMap<Arc<str>, SymbolIx>,
    /// Next candidate `#N` suffix per base symbol id, avoiding O(K^2) scans on collisions.
    next_suffix: FxHashMap<Arc<str>, usize>,
    refs: Vec<Reference>,
}

/// A new symbol, for [`Graph::add`].
#[derive(Debug, Clone)]
pub struct NewSymbol {
    pub id: Arc<str>,
    pub kind: SymbolKind,
    pub name: String,
    pub parent: Option<SymbolIx>,
    pub location: Option<Location>,
}

impl Graph {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes room for `additional` more symbols, so adding them doesn't grow the graph's
    /// tables one doubling at a time.
    pub fn reserve(&mut self, additional: usize) {
        self.symbols.reserve(additional);
        self.by_id.reserve(additional);
    }

    /// Adds a symbol. An id already taken gets ` #2`, ` #3`... appended, so two items
    /// the frontend can't tell apart (`cfg` variants of one function) both stay.
    pub fn add(&mut self, symbol: NewSymbol) -> SymbolIx {
        let ix = SymbolIx(u32::try_from(self.symbols.len()).expect("fewer than 2^32 symbols"));
        // One lookup for an id not taken yet, as nearly every one is.
        let id: Arc<str> = match self.by_id.entry(symbol.id) {
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let id = Arc::clone(vacant.key());
                vacant.insert(ix);
                id
            }
            std::collections::hash_map::Entry::Occupied(taken) => {
                let base = Arc::clone(taken.key());
                let id: Arc<str> = self.unique_id(&base).into();
                self.by_id.insert(Arc::clone(&id), ix);
                id
            }
        };
        self.symbols.push(Symbol {
            id,
            kind: symbol.kind,
            name: symbol.name,
            parent: symbol.parent,
            location: symbol.location,
        });
        ix
    }

    fn unique_id(&mut self, base: &Arc<str>) -> String {
        let mut n = self.next_suffix.get(base).copied().unwrap_or(2);
        loop {
            let candidate = format!("{base} #{n}");
            n += 1;
            if !self.by_id.contains_key(candidate.as_str()) {
                self.next_suffix.insert(Arc::clone(base), n);
                return candidate;
            }
        }
    }

    /// The external symbol at `path` (`["std", "env", "var"]`), with every prefix of it
    /// as its ancestors, added if it isn't there yet. An external path that names a
    /// project symbol's id is that symbol.
    ///
    /// # Panics
    /// If `path` is empty.
    pub fn external(&mut self, path: &[String]) -> SymbolIx {
        self.external_in(path, "::")
    }

    /// The external symbol at `path`, as [`Self::external`], with its segments joined by
    /// `separator`: `.` for a language that writes `Foundation.URL`.
    ///
    /// # Panics
    /// If `path` is empty.
    pub fn external_in(&mut self, path: &[String], separator: &str) -> SymbolIx {
        assert!(!path.is_empty(), "an external path has a segment");
        let mut parent = None;
        let mut id = String::new();
        for segment in path {
            if !id.is_empty() {
                id.push_str(separator);
            }
            id.push_str(segment);
            parent = Some(match self.by_id.get(id.as_str()) {
                Some(&ix) => ix,
                None => self.add(NewSymbol {
                    id: id.as_str().into(),
                    kind: SymbolKind::External,
                    name: segment.clone(),
                    parent,
                    location: None,
                }),
            });
        }
        parent.expect("path is not empty")
    }

    pub fn add_ref(&mut self, reference: Reference) {
        self.refs.push(reference);
    }

    /// Removes duplicate references, keeping the first of each.
    pub fn dedup_refs(&mut self) {
        // A file is one `Arc` shared by every reference in it, so its address stands for its
        // name: hashing and cloning each reference, name and all, was 8% of a cached check.
        // Were one file ever two `Arc`s, its duplicates would be kept; a distinct reference
        // is never dropped.
        let mut seen = rustc_hash::FxHashSet::with_capacity_and_hasher(
            self.refs.len(),
            rustc_hash::FxBuildHasher,
        );
        self.refs.retain(|reference| {
            let file = Arc::as_ptr(&reference.site.file).cast::<u8>().addr();
            seen.insert((
                reference.from,
                reference.to,
                reference.kind,
                reference.site.line,
                file,
            ))
        });
    }

    #[must_use]
    pub fn symbol(&self, ix: SymbolIx) -> &Symbol {
        &self.symbols[ix.index()]
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<SymbolIx> {
        self.by_id.get(id).copied()
    }

    pub fn symbols(&self) -> impl ExactSizeIterator<Item = (SymbolIx, &Symbol)> {
        self.symbols.iter().enumerate().map(|(index, symbol)| {
            (
                SymbolIx(u32::try_from(index).expect("checked in add")),
                symbol,
            )
        })
    }

    #[must_use]
    pub fn refs(&self) -> &[Reference] {
        &self.refs
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    /// The symbol at `index` in the order they were added, if there's one.
    #[must_use]
    pub fn symbol_at(&self, index: usize) -> Option<SymbolIx> {
        (index < self.symbols.len())
            .then(|| u32::try_from(index).ok().map(SymbolIx))
            .flatten()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }

    /// `ix` and its ancestors, innermost first.
    pub fn ancestors(&self, ix: SymbolIx) -> impl Iterator<Item = SymbolIx> + '_ {
        std::iter::successors(Some(ix), |&ix| self.symbol(ix).parent)
    }

    /// The innermost module or crate strictly containing `ix`.
    #[must_use]
    pub fn module_of(&self, ix: SymbolIx) -> Option<SymbolIx> {
        self.ancestors(ix)
            .skip(1)
            .find(|&ancestor| self.symbol(ancestor).kind.is_module())
    }

    /// Whether `ix` is outside the project.
    #[must_use]
    pub fn is_external(&self, ix: SymbolIx) -> bool {
        self.symbol(ix).kind == SymbolKind::External
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    /// A symbol index made up by a test that only needs its identity.
    pub(crate) fn ix(index: u32) -> super::SymbolIx {
        super::SymbolIx(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(graph: &mut Graph, id: &str, parent: Option<SymbolIx>) -> SymbolIx {
        graph.add(NewSymbol {
            id: id.into(),
            kind: if parent.is_some() {
                SymbolKind::Module
            } else {
                SymbolKind::Crate
            },
            name: id.rsplit("::").next().unwrap().to_owned(),
            parent,
            location: None,
        })
    }

    #[test]
    fn a_taken_id_gets_a_suffix() {
        let mut graph = Graph::new();
        let a = module(&mut graph, "a", None);
        let again = module(&mut graph, "a", None);
        assert_eq!(&*graph.symbol(a).id, "a");
        assert_eq!(&*graph.symbol(again).id, "a #2");
    }

    #[test]
    fn external_paths_share_their_prefixes() {
        let mut graph = Graph::new();
        let path = |p: &str| p.split("::").map(str::to_owned).collect::<Vec<_>>();
        let var = graph.external(&path("std::env::var"));
        let var_os = graph.external(&path("std::env::var_os"));
        let env = graph.get("std::env").unwrap();
        assert_eq!(graph.symbol(var).parent, Some(env));
        assert_eq!(graph.symbol(var_os).parent, Some(env));
        assert_eq!(graph.external(&path("std::env::var")), var);
        assert_eq!(graph.len(), 4);
    }

    #[test]
    fn module_of_is_the_innermost_strict_module() {
        let mut graph = Graph::new();
        let root = module(&mut graph, "app", None);
        let inner = module(&mut graph, "app::inner", Some(root));
        let f = graph.add(NewSymbol {
            id: "app::inner::f".into(),
            kind: SymbolKind::Function,
            name: "f".to_owned(),
            parent: Some(inner),
            location: None,
        });
        assert_eq!(graph.module_of(f), Some(inner));
        assert_eq!(graph.module_of(inner), Some(root));
        assert_eq!(graph.module_of(root), None);
    }
}
