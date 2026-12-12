//! Expressions and types written the same way more than once in their file.
//!
//! - `ts:repeated(X, Key)`: `X` is an expression written, character for character, as
//!   another of its file, or a type written so but for whitespace; every one of them has
//!   the same `Key`. Names are left out, as `ts:names` says what each one is, and so are
//!   literals, `this`, `super`, keyword types and references without type arguments,
//!   whose kind and text say.

use oxc_span::Span;
use rustc_hash::FxHashMap;

use crate::cx::Cx;

/// The file's expressions, by how they're written.
#[derive(Default)]
pub(crate) struct Repeats<'a> {
    expressions: FxHashMap<&'a str, Vec<(u32, String)>>,
    types: FxHashMap<String, Vec<(u32, String)>>,
}

impl<'a> Repeats<'a> {
    /// Notes the expression `id`, a `kind`, written as `text` at `span`.
    pub(crate) fn note(&mut self, id: String, kind: &str, text: &'a str, span: Span) {
        let identified = matches!(
            kind,
            "name"
                | "boolean"
                | "null"
                | "number"
                | "bigint"
                | "regexp"
                | "string"
                | "this"
                | "super"
        );
        if !identified {
            self.expressions
                .entry(text)
                .or_default()
                .push((span.start, id));
        }
    }

    /// Notes the type `id`, written as `text` at `span`.
    pub(crate) fn note_type(&mut self, id: String, text: &str, span: Span) {
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        self.types.entry(text).or_default().push((span.start, id));
    }

    /// The facts of what's written more than once, each way of writing it keyed by the
    /// file and its first place in it: `src/a.ts~r3`.
    pub(crate) fn put(self, cx: &mut Cx<'_, '_>, offset: usize) -> usize {
        let mut repeated: Vec<Vec<(u32, String)>> = self
            .expressions
            .into_values()
            .chain(self.types.into_values())
            .filter(|written| written.len() > 1)
            .collect();
        repeated.sort_unstable_by_key(|written| written[0].0);
        let path = cx.ids.path().to_owned();
        let count = repeated.len();
        for (n, written) in repeated.iter().enumerate() {
            let key = format!("{path}~r{}", offset + n);
            for (_, id) in written {
                cx.put("ts:repeated", &[id, &key]);
            }
        }
        count
    }
}
