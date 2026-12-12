//! Comments as facts, for rules about what comments say.
//!
//! - `ts:comment(C, Kind, Text, File, Line)`: each comment, by its kind: `line` (`//`),
//!   `block` (`/* */`) or `doc` (`/** */`). Its text is without its delimiters, nor a
//!   block's leading `*`s, trimmed.
//! - `ts:comment_word(C, Word)`: the words of its text ([`semguard_graph::words`]).
//! - `ts:comment_beside(C, Side)`: something is written `before` it on its first line,
//!   or `after` it on its last.
//! - `ts:comment_run(C, Next)`: `Next` follows it with nothing but whitespace between.
//! - `ts:comment_code_word(C, Word)`: the words of the first line of the code right after
//!   it, outside strings ([`semguard_graph::code_words`]), if nothing but whitespace comes
//!   between and the code starts on a later line.
//!
//! Which code a comment speaks of is the rules' to say (RFD0023).

use std::ops::Range;

use oxc_ast::ast::Comment;

use crate::cx::Cx;

/// The facts of every comment of the file.
pub(crate) fn file(cx: &mut Cx<'_, '_>) {
    let path = cx.ids.path().to_owned();
    let source = cx.source();
    let comments = &cx.nodes.program().comments;
    let spans: Vec<Range<usize>> = comments
        .iter()
        .map(|comment| comment.span.start as usize..comment.span.end as usize)
        .collect();
    let ids: Vec<String> = (0..comments.len())
        .map(|n| format!("{path}~c{}", cx.comment_offset + n))
        .collect();
    for (comment, (n, id)) in comments.iter().zip(ids.iter().enumerate()) {
        let text = text(
            comment.content_span().source_text(source),
            comment.is_block(),
        );
        cx.put_at("ts:comment", &[id, kind(comment), &text], comment.span);
        for word in semguard_graph::words(&text) {
            cx.put("ts:comment_word", &[id, &word]);
        }
        let placement = semguard_graph::comments::placement(source, &spans, n);
        if placement.text_before {
            cx.put("ts:comment_beside", &[id, "before"]);
        }
        if placement.text_after {
            cx.put("ts:comment_beside", &[id, "after"]);
        }
        if placement.runs_on
            && let Some(next) = ids.get(n + 1)
        {
            cx.put("ts:comment_run", &[id, next]);
        }
        for word in placement
            .code
            .as_deref()
            .map_or_else(Vec::new, semguard_graph::code_words)
        {
            cx.put("ts:comment_code_word", &[id, &word]);
        }
    }
}

fn kind(comment: &Comment) -> &'static str {
    if comment.is_jsdoc() {
        "doc"
    } else if comment.is_block() {
        "block"
    } else {
        "line"
    }
}

/// A comment's text: a block's lines without the `*` that starts them, trimmed.
fn text(content: &str, block: bool) -> String {
    if !block {
        return content.trim().to_owned();
    }
    let lines: Vec<&str> = content
        .lines()
        .map(|line| line.trim().trim_start_matches('*').trim())
        .collect();
    lines.join("\n").trim().to_owned()
}
