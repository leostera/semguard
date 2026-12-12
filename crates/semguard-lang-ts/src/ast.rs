//! Generic full-AST small facts for TypeScript/JavaScript from oxc's AST (RFD0024).
//!
//! Emits:
//! - `ts:file(File)`
//! - `ts:node(Id, Kind, Line, EndLine, Children)`
//! - `ts:parent(Id, Parent)`
//! - `ts:node_span(Id, Start, End)`
//! - `ts:node_comment(Id, C)` (when oxc attaches leading comment `C` to the node's start)

use oxc_ast::AstKind;
use oxc_span::GetSpan;
use rustc_hash::FxHashMap;
use semguard_graph::FactValue;

use crate::cx::Cx;

/// Emits every AST node of the file, its parent, its raw byte span, and any leading
/// comments attached to its start offset.
pub(crate) fn file(cx: &mut Cx<'_, '_>) {
    let file_val = cx.out.path();
    cx.out.row("ts:file", vec![file_val]);

    let path = cx.ids.path().to_owned();
    let comments = &cx.nodes.program().comments;
    let mut leading: FxHashMap<u32, Vec<FactValue>> = FxHashMap::default();
    for (n, comment) in comments.iter().enumerate() {
        if comment.is_leading() {
            let cid = cx.out.str(&format!("{path}~c{}", cx.comment_offset + n));
            leading.entry(comment.attached_to).or_default().push(cid);
        }
    }

    let node_count = cx.nodes.len();
    let mut children = vec![0u32; node_count];
    for (id, _) in cx.nodes.iter_enumerated() {
        let idx = id.index();
        if idx > 0 {
            let parent = cx.nodes.parent_id(id).index();
            if parent < node_count {
                children[parent] = children[parent].saturating_add(1);
            }
        }
    }

    let mut kind_cache: [Option<FactValue>; 256] = std::array::from_fn(|_| None);
    for (id, node) in cx.nodes.iter_enumerated() {
        let idx = id.index();
        let node_id = cx.node_id(id);
        let kind = node.kind();
        let ty = kind.ty();
        let ty_ix = ty as usize;
        let kind_val = if let Some(slot) = kind_cache.get_mut(ty_ix) {
            slot.get_or_insert_with(|| cx.out.str(&format!("{ty:?}")))
                .clone()
        } else {
            cx.out.str(&format!("{ty:?}"))
        };

        let span = kind.span();
        let line = cx.out.line_of(span.start);
        let end_line = cx.out.line_of(span.end.saturating_sub(1).max(span.start));
        let count = match kind {
            AstKind::BlockStatement(b) => u32::try_from(b.body.len()).unwrap_or(u32::MAX),
            AstKind::FunctionBody(b) => u32::try_from(b.statements.len()).unwrap_or(u32::MAX),
            _ => children[idx],
        };
        cx.out.row(
            "ts:node",
            vec![
                node_id.into(),
                kind_val,
                line.into(),
                end_line.into(),
                count.into(),
            ],
        );
        let start = cx.out.file_offset(span.start);
        let end = cx.out.file_offset(span.end);
        cx.out.row(
            "ts:node_span",
            vec![node_id.into(), start.into(), end.into()],
        );
        if idx > 0 {
            let parent_id = cx.node_id(cx.nodes.parent_id(id));
            cx.out
                .row("ts:parent", vec![node_id.into(), parent_id.into()]);
        }
        if let Some(attached) = leading.get(&span.start) {
            for cid in attached {
                cx.out
                    .row("ts:node_comment", vec![node_id.into(), cid.clone()]);
            }
        }
    }
}
