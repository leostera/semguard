//! The facts of one file being written, each string once.

use std::sync::Arc;

use rustc_hash::FxHashMap;
use semguard_graph::{FactSet, FactValue};

use crate::id;

/// What a reference names.
#[derive(Clone)]
pub(crate) enum To {
    /// A symbol of the project: a declaration, a file, or an export of a file.
    Project(String),
    /// Something outside it: an export of a package, or a global.
    Outside(String),
}

/// The facts being written, interned.
pub(crate) struct Out {
    pub(crate) path: Arc<str>,
    lines: Vec<u32>,
    offset: u32,
    strings: FxHashMap<String, Arc<str>>,
    facts: FactSet,
    deps: rustc_hash::FxHashSet<id::Lifted<String>>,
    method_calls: Vec<crate::MethodCallSite>,
}

impl Out {
    pub(crate) fn new(path: &str, text: &str) -> Self {
        let lines = std::iter::once(0)
            .chain(
                text.match_indices('\n')
                    .map(|(at, _)| u32::try_from(at + 1).unwrap_or(u32::MAX)),
            )
            .collect();
        Self {
            path: Arc::from(path),
            lines,
            offset: 0,
            strings: FxHashMap::default(),
            facts: FactSet::new(),
            deps: rustc_hash::FxHashSet::default(),
            method_calls: Vec::new(),
        }
    }

    /// Sets the byte offset of the current parsed slice inside the file (0 for standalone
    /// JS/TS files, the `<script>` body's byte offset for Vue SFCs).
    pub(crate) fn set_offset(&mut self, offset: u32) {
        self.offset = offset;
    }

    /// Maps a byte offset inside the current parsed slice to its byte offset in the file.
    pub(crate) fn file_offset(&self, offset: u32) -> u32 {
        self.offset.saturating_add(offset)
    }

    pub(crate) fn path(&self) -> FactValue {
        FactValue::Str(Arc::clone(&self.path))
    }

    pub(crate) fn str(&mut self, text: &str) -> FactValue {
        if let Some(interned) = self.strings.get(text) {
            return FactValue::Str(Arc::clone(interned));
        }
        let interned: Arc<str> = Arc::from(text);
        self.strings.insert(text.to_owned(), Arc::clone(&interned));
        FactValue::Str(interned)
    }

    /// The 1-based line of a byte offset in the current parsed slice.
    pub(crate) fn line_of(&self, offset: u32) -> u32 {
        let offset = self.file_offset(offset);
        let index = self.lines.partition_point(|&start| start <= offset);
        u32::try_from(index).unwrap_or(u32::MAX)
    }

    /// The 0-based UTF-16 code-unit column of a byte offset in the current parsed slice,
    /// matching TypeScript's and `scip-typescript`'s column positions even after non-ASCII.
    pub(crate) fn utf16_column_of(&self, full_text: &str, offset: u32) -> u32 {
        let file_offset = self.file_offset(offset);
        let index = self.lines.partition_point(|&start| start <= file_offset);
        let line_start = index
            .checked_sub(1)
            .and_then(|i| self.lines.get(i))
            .copied()
            .unwrap_or(0) as usize;
        let end = (file_offset as usize).min(full_text.len());
        let prefix = full_text.get(line_start..end).unwrap_or_default();
        u32::try_from(prefix.encode_utf16().count()).unwrap_or(u32::MAX)
    }

    pub(crate) fn method_call(&mut self, site: crate::MethodCallSite) {
        self.method_calls.push(site);
    }

    pub(crate) fn row(&mut self, relation: &'static str, tuple: Vec<FactValue>) {
        self.facts.insert(relation, tuple);
    }

    /// The file's own facts: it's a module in its directory.
    pub(crate) fn file(&mut self) {
        let path = Arc::clone(&self.path);
        let file = self.path();
        let name = self.str(id::base_name(&path));
        self.row("symbol", vec![file.clone(), "module".into(), name]);
        let directory = self.str(id::parent_directory(&path));
        self.row("parent", vec![file.clone(), directory]);
        self.row("defined_at", vec![file.clone(), file.clone(), 1u32.into()]);
        self.row("within", vec![file.clone(), file.clone()]);
        for directory in id::directories(&path) {
            let directory = self.str(directory);
            self.row("within", vec![file.clone(), directory]);
        }
    }

    /// A symbol written in the file, under `parent` (a declaration of it or the file).
    pub(crate) fn symbol(&mut self, symbol: &str, kind: &str, name: &str, parent: &str, line: u32) {
        let path = Arc::clone(&self.path);
        let s = self.str(symbol);
        let kind = self.str(kind);
        let name = self.str(name);
        let parent_value = self.str(parent);
        self.row("symbol", vec![s.clone(), kind, name]);
        self.row("parent", vec![s.clone(), parent_value]);
        self.row("module_of", vec![s.clone(), self.path()]);
        self.row("defined_at", vec![s.clone(), self.path(), line.into()]);
        for ancestor in id::chain(symbol).into_iter().rev() {
            let ancestor = self.str(ancestor);
            self.row("within", vec![s.clone(), ancestor]);
        }
        debug_assert!(symbol.starts_with(&*path));
    }

    /// A reference from `from` (a symbol of the file) to `to`, and the edge it lifts to.
    pub(crate) fn reference(&mut self, from: &str, to: &To, kind: &str, line: u32) {
        let target = match to {
            To::Project(target) | To::Outside(target) => target,
        };
        if from == target {
            return;
        }
        let from_value = self.str(from);
        let to_value = self.str(target);
        let kind_value = self.str(kind);
        self.row(
            "ref",
            vec![from_value, to_value, kind_value, self.path(), line.into()],
        );
        if let To::Project(target) = to {
            let (from_chain, to_chain) = (id::chain(from), id::chain(target));
            if let Some(lifted) = id::lift(&from_chain, &to_chain) {
                self.deps.insert(id::Lifted {
                    parent: lifted.parent.to_owned(),
                    from: lifted.from.to_owned(),
                    to: lifted.to.to_owned(),
                });
            }
        }
    }

    /// The file's facts and method call sites, each once.
    pub(crate) fn finish(mut self) -> crate::ExtractedFile {
        let mut deps: Vec<_> = std::mem::take(&mut self.deps).into_iter().collect();
        deps.sort_unstable();
        for dep in deps {
            let tuple = vec![
                self.str(&dep.parent),
                self.str(&dep.from),
                self.str(&dep.to),
            ];
            self.row("dep", tuple);
        }
        self.facts.dedup();
        self.method_calls.sort();
        self.method_calls.dedup();
        crate::ExtractedFile {
            facts: self.facts,
            method_calls: self.method_calls,
        }
    }
}
