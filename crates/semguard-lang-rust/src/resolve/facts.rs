//! Phase 4: the `rust:*` facts of what was resolved, each relation written only if it's
//! wanted.

use std::sync::Arc;

use rustc_hash::FxHashSet;
use semguard_graph::{Atoms, FactValue, SymbolIx};

use super::{Builder, Ns, Origin, Target, TraitImpl, UseAt, ns_of};
use crate::summary::{Forward, Function, ItemKind, PathKind, UseKind, Visibility};

impl<'a> Builder<'a> {
    pub(super) fn item_facts(&mut self, test_only: &FxHashSet<SymbolIx>) {
        if !self.wanted.any(&ITEM_RELATIONS) {
            return;
        }
        let symbols: Vec<(SymbolIx, Origin)> = {
            let mut symbols: Vec<_> = self
                .origins
                .iter()
                .map(|(&ix, &origin)| (ix, origin))
                .collect();
            symbols.sort_unstable_by_key(|(ix, _)| *ix);
            symbols
        };
        let mut unsafe_scopes: FxHashSet<SymbolIx> = FxHashSet::default();
        for instance in 0..self.tree.instances.len() {
            for &scope in &self.summary(instance).unsafe_blocks {
                if let Some(symbol) = self.scope_symbol(instance, scope) {
                    unsafe_scopes.insert(symbol);
                }
            }
        }
        for (ix, origin) in symbols {
            let id: FactValue = Arc::clone(&self.graph.symbol(ix).id).into();
            // A crate has no item.
            let Some(item_ix) = origin.item else { continue };
            let item = self.item(origin.instance, item_ix);
            if test_only.contains(&ix) {
                self.fact("rust:test_only", || vec![id.clone()]);
            }
            if item.is_unsafe || unsafe_scopes.contains(&ix) {
                self.fact("rust:unsafe", || vec![id.clone()]);
            }
            if !matches!(item.kind, ItemKind::Impl { .. }) {
                self.fact("rust:visibility", || {
                    vec![id.clone(), item.visibility.as_fact().as_str().into()]
                });
            }
            for attribute in &item.attributes {
                self.fact("rust:attribute", || {
                    vec![id.clone(), attribute.as_str().into()]
                });
            }
            for derive in &item.derives {
                self.fact("rust:derive", || vec![id.clone(), derive.as_str().into()]);
            }
        }
        for file in &self.tree.files {
            if let Some(error) = &file.summary.error {
                self.fact("rust:parse_error", || {
                    vec![Arc::clone(&file.name).into(), error.as_str().into()]
                });
            }
        }
    }

    /// What functions, fields and literals are: sizes, signatures, bodies' shapes, and what
    /// a function passes its parameters on to.
    pub(super) fn body_facts(&mut self) {
        let functions = self.wanted.any(&FUNCTION_RELATIONS);
        let want_field = self.wanted.wants("rust:field");
        let want_field_attr = self.wanted.wants("rust:field_attribute");
        let want_field_vis = self.wanted.wants("rust:field_visibility");
        let fields = want_field || want_field_attr || want_field_vis;
        let literals = self.wanted.wants("rust:literal");
        let mut atoms = Atoms::default();
        for instance in 0..self.tree.instances.len() {
            let summary = self.summary(instance);
            for function in &summary.functions {
                if let Some(symbol) = self.item_symbols[instance][function.item as usize] {
                    if functions {
                        self.function_facts(symbol, function, &mut atoms);
                    } else {
                        self.forwards(symbol, function);
                    }
                }
            }
            let fields = if fields { &summary.fields[..] } else { &[] };
            for field in fields {
                let Some(symbol) = self.item_symbols[instance][field.item as usize] else {
                    continue;
                };
                let id: FactValue = Arc::clone(&self.graph.symbol(symbol).id).into();
                if want_field {
                    self.facts.insert(
                        "rust:field",
                        vec![
                            id.clone(),
                            field.index.into(),
                            atoms.get(&field.name),
                            atoms.get(&field.ty),
                        ],
                    );
                }
                if want_field_vis {
                    self.facts.insert(
                        "rust:field_visibility",
                        vec![
                            id.clone(),
                            field.index.into(),
                            field.visibility.as_fact().as_str().into(),
                        ],
                    );
                }
                if want_field_attr {
                    for attr in &field.attributes {
                        self.facts.insert(
                            "rust:field_attribute",
                            vec![id.clone(), field.index.into(), atoms.get(attr)],
                        );
                    }
                }
            }
            let file = self.file(instance);
            let literals = if literals { &summary.literals[..] } else { &[] };
            for literal in literals {
                let Some(symbol) = self.scope_symbol(instance, literal.scope) else {
                    continue;
                };
                self.facts.insert(
                    "rust:literal",
                    vec![
                        Arc::clone(&self.graph.symbol(symbol).id).into(),
                        literal.kind.as_str().into(),
                        atoms.get(&literal.text),
                        Arc::clone(&file).into(),
                        literal.line.into(),
                    ],
                );
            }
        }
    }

    fn function_facts(&mut self, symbol: SymbolIx, function: &'a Function, atoms: &mut Atoms<'a>) {
        let id: FactValue = Arc::clone(&self.graph.symbol(symbol).id).into();
        let count = u32::try_from(function.params.len()).unwrap_or(u32::MAX);
        self.fact("rust:lines", || vec![id.clone(), function.lines.into()]);
        self.fact("rust:code_lines", || {
            vec![id.clone(), function.code_lines.into()]
        });
        self.fact("rust:params", || vec![id.clone(), count.into()]);
        if self.wanted.wants("rust:param") {
            for (index, param) in (0u32..).zip(&function.params) {
                let row = vec![
                    id.clone(),
                    index.into(),
                    atoms.get(&param.name),
                    atoms.get(&param.ty),
                ];
                self.facts.insert("rust:param", row);
            }
        }
        if self.wanted.wants("rust:returns") {
            let row = vec![id.clone(), atoms.get(&function.returns)];
            self.facts.insert("rust:returns", row);
        }
        let Some(body) = &function.body else { return };
        self.fact("rust:body_hash", || {
            vec![id.clone(), body.hash.as_str().into()]
        });
        if self.wanted.wants("rust:body_shape") {
            let row = vec![id.clone(), atoms.get(&body.shape)];
            self.facts.insert("rust:body_shape", row);
        }
        if let Some(to) = self.forwards(symbol, function) {
            self.fact("rust:forwards", || vec![id.clone(), to.into()]);
        }
        if let Some(Forward::Method(name)) = &body.forwards
            && self.wanted.wants("rust:delegates")
        {
            let row = vec![id, atoms.get(name)];
            self.facts.insert("rust:delegates", row);
        }
    }

    /// What `function`'s body only calls, if it's a path: resolved whether or not
    /// `rust:forwards` is wanted, as resolving it may name an external symbol, and the
    /// graph is the same whatever is wanted.
    fn forwards(&mut self, symbol: SymbolIx, function: &Function) -> Option<Arc<str>> {
        let Some(Forward::Call(path)) = function.body.as_ref()?.forwards.as_ref() else {
            return None;
        };
        let to = match self.resolve_path(symbol, path, ns_of(PathKind::Call))? {
            Target::Symbol(to) => to,
            Target::External(segments) => self.graph.external(&segments),
        };
        Some(Arc::clone(&self.graph.symbol(to).id))
    }

    /// Adds the row `row` makes to `relation`, if it's wanted.
    fn fact(&mut self, relation: &'static str, row: impl FnOnce() -> Vec<FactValue>) {
        if self.wanted.wants(relation) {
            self.facts.insert(relation, row());
        }
    }

    pub(super) fn impl_facts(&mut self) {
        if !self.wanted.any(&["rust:trait_impl", "rust:inherent_impl"]) {
            return;
        }
        let trait_impls = std::mem::take(&mut self.trait_impls);
        for TraitImpl {
            symbol,
            self_type,
            trait_,
        } in &trait_impls
        {
            let row = vec![
                Arc::clone(&self.graph.symbol(*symbol).id).into(),
                self.target_id(self_type).as_str().into(),
                self.target_id(trait_).as_str().into(),
            ];
            self.fact("rust:trait_impl", || row);
        }
        let inherent = std::mem::take(&mut self.inherent_impls);
        for (impl_, ty) in &inherent {
            let row = vec![
                Arc::clone(&self.graph.symbol(*impl_).id).into(),
                self.target_id(ty).as_str().into(),
            ];
            self.fact("rust:inherent_impl", || row);
        }
    }

    pub(super) fn reexport_facts(&mut self) {
        if !self.wanted.wants("rust:reexport") {
            return;
        }
        let uses = self.uses.clone();
        for UseAt {
            instance,
            index,
            scope,
        } in uses
        {
            let use_item = &self.summary(instance).uses[index];
            if use_item.visibility != Visibility::Public {
                continue;
            }
            let path = use_item.path.clone();
            let scope_id: FactValue = Arc::clone(&self.graph.symbol(scope).id).into();
            match use_item.kind {
                UseKind::Named { .. } => {
                    for ns in [Ns::Type, Ns::Value, Ns::Macro] {
                        if let Some(Target::Symbol(target)) = self.resolve_path(scope, &path, ns) {
                            let target_id: FactValue =
                                Arc::clone(&self.graph.symbol(target).id).into();
                            self.facts.insert(
                                "rust:reexport",
                                vec![scope_id.clone(), target_id, "named".into()],
                            );
                        }
                    }
                }
                UseKind::Glob => {
                    if let Some(Target::Symbol(target)) = self.resolve_path(scope, &path, Ns::Type)
                    {
                        let target_id: FactValue = Arc::clone(&self.graph.symbol(target).id).into();
                        self.facts
                            .insert("rust:reexport", vec![scope_id, target_id, "glob".into()]);
                    }
                }
            }
        }
    }
}

/// The relations [`Builder::item_facts`] writes.
const ITEM_RELATIONS: [&str; 6] = [
    "rust:test_only",
    "rust:unsafe",
    "rust:visibility",
    "rust:attribute",
    "rust:derive",
    "rust:parse_error",
];

/// The relations [`Builder::function_facts`] writes.
const FUNCTION_RELATIONS: [&str; 9] = [
    "rust:lines",
    "rust:code_lines",
    "rust:params",
    "rust:param",
    "rust:returns",
    "rust:body_hash",
    "rust:body_shape",
    "rust:forwards",
    "rust:delegates",
];
