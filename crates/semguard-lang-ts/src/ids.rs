//! Names for what has none of its own: expressions, types, local bindings and anonymous
//! functions.
//!
//! Each is named after its owner (the innermost declaration or function it's written
//! in), with a letter for what it is and its place among its owner's others of the kind:
//! `src/a.ts#load~e3` is the fourth expression of `load`, and `src/a.ts#load~f0~e1` is
//! the second expression of the first function written in it. An edit moves only the
//! names in the declaration it's in. A local binding is named after its owner and its
//! own name: `src/a.ts#load~user`, then `src/a.ts#load~user'2` for a second `user`. So is
//! a second declaration of a name, an overload or a merged interface: `src/a.ts#load'2`.

use oxc_ast::AstKind;
use oxc_ast::ast::IdentifierReference;
use oxc_semantic::{AstNodes, Scoping};
use oxc_syntax::node::NodeId;
use oxc_syntax::symbol::{SymbolFlags, SymbolId};
use rustc_hash::FxHashMap;

/// What the file's extraction already named: its declarations and imports.
#[derive(Default)]
pub(crate) struct Known {
    /// The declaration each declaring node declares.
    pub(crate) declared: FxHashMap<NodeId, String>,
    /// The declaration each top-level symbol is.
    pub(crate) symbols: FxHashMap<SymbolId, String>,
    /// What each imported local name refers to.
    pub(crate) imported: FxHashMap<String, String>,
}

/// The kinds of names, each with its letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Expression,
    Type,
    Function,
    Statement,
}

impl Kind {
    fn letter(self) -> char {
        match self {
            Self::Expression => 'e',
            Self::Type => 't',
            Self::Function => 'f',
            Self::Statement => 's',
        }
    }
}

pub(crate) struct Ids {
    known: Known,
    path: String,
    /// Each node's nearest ancestor, or itself, that's a function.
    functions: FxHashMap<NodeId, NodeId>,
    /// Each node's nearest ancestor, or itself, that owns names: a declaration or a
    /// function.
    owners: FxHashMap<NodeId, NodeId>,
    named: FxHashMap<NodeId, String>,
    /// How many names of each kind each owner's name has given: by name, not node, as a
    /// declaration and the function that's its value share theirs.
    counts: FxHashMap<(String, Kind), u32>,
    bindings: FxHashMap<SymbolId, String>,
    /// Each declaring node's name, its own: of a declaration of the extraction's, or a
    /// local function's or class's.
    declarations: FxHashMap<NodeId, String>,
    /// How many declarations and bindings were given each name.
    given: FxHashMap<String, u32>,
}

/// Per-file naming counters carried across script blocks in a single file.
#[derive(Default)]
pub(crate) struct Counters {
    pub(crate) counts: FxHashMap<(String, Kind), u32>,
    pub(crate) given: FxHashMap<String, u32>,
}

impl Ids {
    pub(crate) fn empty(path: &str, counters: Counters) -> Self {
        Self {
            known: Known::default(),
            path: path.to_owned(),
            functions: FxHashMap::default(),
            owners: FxHashMap::default(),
            named: FxHashMap::default(),
            counts: counters.counts,
            bindings: FxHashMap::default(),
            declarations: FxHashMap::default(),
            given: counters.given,
        }
    }

    pub(crate) fn new(
        known: Known,
        path: &str,
        nodes: &AstNodes<'_>,
        scoping: &Scoping,
        counters: Counters,
    ) -> Self {
        let mut ids = Self {
            known,
            path: path.to_owned(),
            functions: FxHashMap::default(),
            owners: FxHashMap::default(),
            named: FxHashMap::default(),
            counts: counters.counts,
            bindings: FxHashMap::default(),
            declarations: FxHashMap::default(),
            given: counters.given,
        };
        for (id, node) in nodes.iter_enumerated() {
            let parent = nodes.parent_id(id);
            let function = is_function(node.kind());
            let inherited = |map: &FxHashMap<NodeId, NodeId>| map.get(&parent).copied();
            if let Some(f) = if function {
                Some(id)
            } else {
                inherited(&ids.functions)
            } {
                ids.functions.insert(id, f);
            }
            let owns = function || ids.known.declared.contains_key(&id);
            if let Some(o) = if owns {
                Some(id)
            } else {
                inherited(&ids.owners)
            } {
                ids.owners.insert(id, o);
            }
        }
        ids.name_declarations(nodes);
        ids.name_bindings(nodes, scoping);
        ids
    }

    pub(crate) fn into_counters(self) -> Counters {
        Counters {
            counts: self.counts,
            given: self.given,
        }
    }

    /// Names, in the order they're written, each declaration of the extraction's and each
    /// function or class declaring a top-level name.
    fn name_declarations(&mut self, nodes: &AstNodes<'_>) {
        for (id, node) in nodes.iter_enumerated() {
            let name = self.known.declared.get(&id).cloned().or_else(|| {
                let symbol = own_symbol(node.kind())?;
                self.known.symbols.get(&symbol).cloned()
            });
            if let Some(name) = name {
                let name = self.unique(name);
                self.declarations.insert(id, name);
            }
        }
    }

    /// `name` the first time it's given, then `name'2`, `name'3`, ...: names never have a
    /// `'` of their own.
    fn unique(&mut self, name: String) -> String {
        let given = self.given.entry(name.clone()).or_insert(0);
        *given += 1;
        match *given {
            1 => name,
            n => format!("{name}'{n}"),
        }
    }

    /// Names every local binding: a symbol that's neither a declaration nor an import.
    fn name_bindings(&mut self, nodes: &AstNodes<'_>, scoping: &Scoping) {
        let mut symbols: Vec<SymbolId> = scoping
            .symbol_ids()
            .filter(|s| !self.known.symbols.contains_key(s) && !is_import(scoping, *s))
            .collect();
        symbols.sort_by_key(|&s| scoping.symbol_span(s).start);
        for symbol in symbols {
            let owner = self.owner_of(nodes, scoping.symbol_declaration(symbol));
            // A scope's second binding of a name is `name'2`, its third `name'3`, ...
            let name = self.unique(format!("{owner}~{}", scoping.symbol_name(symbol)));
            // A local function or class is its binding; a second declaration of it, an
            // overload, is named so too.
            let declaration = scoping.symbol_declaration(symbol);
            if own_symbol(nodes.kind(declaration)) == Some(symbol) {
                self.declarations.insert(declaration, name.clone());
            }
            self.bindings.insert(symbol, name);
        }
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// The name of the node `id`, a `kind`: its declaration's, if it declares one.
    pub(crate) fn node(&mut self, nodes: &AstNodes<'_>, id: NodeId, kind: Kind) -> String {
        if let Some(name) = self.named.get(&id) {
            return name.clone();
        }
        let name = match self.declared(nodes, id) {
            Some(declared) => declared,
            None => self.counted(nodes, id, kind),
        };
        self.named.insert(id, name.clone());
        name
    }

    /// A new name for `id`: its owner's, then its kind's letter and its count.
    fn counted(&mut self, nodes: &AstNodes<'_>, id: NodeId, kind: Kind) -> String {
        let prefix = self.owner_of(nodes, id);
        let count = self.counts.entry((prefix.clone(), kind)).or_insert(0);
        let name = format!("{prefix}~{}{count}", kind.letter());
        *count += 1;
        name
    }

    /// What `id` declares: its own declaration; for a local function or class, its
    /// binding; for a function, the variable, method or property it's the value of.
    fn declared(&mut self, nodes: &AstNodes<'_>, id: NodeId) -> Option<String> {
        if let Some(declared) = self.declarations.get(&id) {
            return Some(declared.clone());
        }
        if let Some(symbol) = own_symbol(nodes.kind(id)) {
            // Another declaration of a local function: an overload.
            let binding = self.binding(symbol)?.to_owned();
            return Some(self.unique(binding));
        }
        if !is_function(nodes.kind(id)) {
            return None;
        }
        let parent = nodes.parent_id(id);
        let holds = matches!(
            nodes.kind(parent),
            AstKind::VariableDeclarator(_)
                | AstKind::MethodDefinition(_)
                | AstKind::PropertyDefinition(_)
                | AstKind::AccessorProperty(_)
        );
        holds
            .then(|| self.declarations.get(&parent).cloned())
            .flatten()
    }

    /// The name of what owns the names written at `id`: its nearest owning ancestor, or
    /// the file.
    fn owner_of(&mut self, nodes: &AstNodes<'_>, id: NodeId) -> String {
        match self.owners.get(&nodes.parent_id(id)).copied() {
            Some(owner) if owner != id => self.node(nodes, owner, Kind::Function),
            _ => self.path.clone(),
        }
    }

    /// The function `id` is written in (its nearest function ancestor), or the file.
    pub(crate) fn within(&mut self, nodes: &AstNodes<'_>, id: NodeId) -> String {
        match self.functions.get(&nodes.parent_id(id)).copied() {
            Some(function) if function != id => self.node(nodes, function, Kind::Function),
            _ => self.path.clone(),
        }
    }

    /// A symbol's binding: the declaration it is, or its local name. None for an import.
    pub(crate) fn binding(&self, symbol: SymbolId) -> Option<&str> {
        self.known
            .symbols
            .get(&symbol)
            .or_else(|| self.bindings.get(&symbol))
            .map(String::as_str)
    }

    /// What a name refers to: a binding, what an import names, or a global by its name.
    pub(crate) fn names(&self, scoping: &Scoping, reference: &IdentifierReference<'_>) -> String {
        let name = reference.name.as_str();
        let symbol = reference
            .reference_id
            .get()
            .and_then(|r| scoping.get_reference(r).symbol_id());
        let Some(symbol) = symbol else {
            return name.to_owned();
        };
        if is_import(scoping, symbol) {
            return self
                .known
                .imported
                .get(name)
                .cloned()
                .unwrap_or_else(|| name.to_owned());
        }
        self.binding(symbol).unwrap_or(name).to_owned()
    }

    /// The symbol a name refers to, if it's declared in the file.
    pub(crate) fn symbol(
        scoping: &Scoping,
        reference: &IdentifierReference<'_>,
    ) -> Option<SymbolId> {
        let reference = scoping.get_reference(reference.reference_id.get()?);
        reference.symbol_id()
    }
}

/// The symbol a function or class declares by its own name, if it has one.
fn own_symbol(kind: AstKind<'_>) -> Option<SymbolId> {
    let own = match kind {
        AstKind::Function(function) => function.id.as_ref(),
        AstKind::Class(class) => class.id.as_ref(),
        _ => None,
    };
    own?.symbol_id.get()
}

fn is_import(scoping: &Scoping, symbol: SymbolId) -> bool {
    scoping
        .symbol_flags(symbol)
        .intersects(SymbolFlags::Import | SymbolFlags::TypeImport)
}

/// Whether a node is a function: a body with parameters, or a signature, or a function
/// type.
pub(crate) fn is_function(kind: AstKind<'_>) -> bool {
    matches!(
        kind,
        AstKind::Function(_)
            | AstKind::ArrowFunctionExpression(_)
            | AstKind::TSMethodSignature(_)
            | AstKind::TSCallSignatureDeclaration(_)
            | AstKind::TSConstructSignatureDeclaration(_)
            | AstKind::TSFunctionType(_)
            | AstKind::TSConstructorType(_)
    )
}
