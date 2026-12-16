//! Template blocks of Vue single-file components (`.vue`), parsed with `tree-sitter`
//! (`arborium-vue`).
//!
//! Emits:
//! - Project-level: `vue:tag(File, Tag, Line)` for each tag rendered inside a `<template>` block.
//! - Syntax (`vue_template`): `vue:node`, `vue:parent`, `vue:node_span`, `vue:text`.

use std::cell::RefCell;

use semguard_graph::FactValue;
use tree_sitter::{Node, Parser};

use crate::out::Out;

/// Maximum byte length of single-line leaf text emitted into `vue:text`.
const MAX_TEXT: usize = 200;

thread_local! {
    static PARSER: RefCell<Parser> = RefCell::new({
        let mut parser = Parser::new();
        let language: tree_sitter::Language = arborium_vue::language().into();
        let _ = parser.set_language(&language);
        parser
    });
}

/// Parses a `.vue` file with `tree-sitter` and emits facts for its top-level `<template>`
/// block(s).
pub(crate) fn extract(text: &str, emit_tag_facts: bool, emit_cst_facts: bool, out: &mut Out) {
    if !emit_tag_facts && !emit_cst_facts {
        return;
    }
    let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(text, None)) else {
        return;
    };
    out.set_offset(0);
    let root = tree.root_node();
    let mut next_id: u32 = 1;
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() != "template_element" {
            continue;
        }
        if non_html_template(child, text) {
            continue;
        }
        if emit_tag_facts {
            emit_tags(child, text, out, true);
        }
        if emit_cst_facts {
            emit_cst(child, None, text, out, &mut next_id);
        }
    }
}

/// Whether a `<template>` element declares a non-HTML template language (such as `lang="pug"`).
fn non_html_template(template: Node<'_>, text: &str) -> bool {
    let mut cursor = template.walk();
    let Some(start_tag) = template
        .children(&mut cursor)
        .find(|child| child.kind() == "start_tag")
    else {
        return false;
    };
    let mut attrs = start_tag.walk();
    for attr in start_tag.children(&mut attrs) {
        if attr.kind() != "attribute" {
            continue;
        }
        let mut parts = attr.walk();
        let mut name = None;
        let mut value = None;
        for part in attr.children(&mut parts) {
            match part.kind() {
                "attribute_name" => name = text.get(part.byte_range()),
                "attribute_value" => value = text.get(part.byte_range()),
                "quoted_attribute_value" => {
                    let mut inner = part.walk();
                    value = part
                        .children(&mut inner)
                        .find(|n| n.kind() == "attribute_value")
                        .and_then(|n| text.get(n.byte_range()));
                }
                _ => {}
            }
        }
        if name.is_some_and(|n| n.eq_ignore_ascii_case("lang"))
            && let Some(lang) = value
        {
            return !lang.trim().eq_ignore_ascii_case("html");
        }
    }
    false
}

/// Emits `vue:tag(File, Tag, Line)` for every element rendered inside a top-level `<template>`.
fn emit_tags(node: Node<'_>, text: &str, out: &mut Out, is_root_template: bool) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if is_root_template && matches!(child.kind(), "start_tag" | "end_tag") {
            continue;
        }
        match child.kind() {
            "start_tag" | "self_closing_tag" => {
                let mut parts = child.walk();
                if let Some(tag) = child
                    .children(&mut parts)
                    .find(|part| part.kind() == "tag_name")
                    && let Some(name) = text.get(tag.byte_range())
                {
                    let start = u32::try_from(tag.start_byte()).unwrap_or(u32::MAX);
                    let line = out.line_of(start);
                    let file = out.path();
                    let name = out.str(name);
                    out.row("vue:tag", vec![file, name, line.into()]);
                }
            }
            _ => emit_tags(child, text, out, false),
        }
    }
}

/// Walks a `<template>` CST, emitting `vue:node`, `vue:parent`, `vue:node_span`, and `vue:text`
/// for every named node, `ERROR` node, or directive shorthand sigil (`:`, `@`, `#`).
fn emit_cst(node: Node<'_>, parent: Option<u32>, text: &str, out: &mut Out, next_id: &mut u32) {
    let directive_sigil = !node.is_named()
        && matches!(node.kind(), ":" | "@" | "#")
        && node
            .parent()
            .is_some_and(|p| p.kind() == "directive_attribute");
    let keep = node.is_named() || node.is_error() || directive_sigil;
    let current_parent = if keep {
        let id = *next_id;
        *next_id = next_id.saturating_add(1);
        let start = u32::try_from(node.start_byte()).unwrap_or(u32::MAX);
        let end = u32::try_from(node.end_byte()).unwrap_or(u32::MAX);
        let line = out.line_of(start);
        let end_line = out.line_of(end.saturating_sub(1).max(start));
        let children = u32::try_from(node.named_child_count()).unwrap_or(u32::MAX);
        let kind = out.str(node.kind());
        out.row(
            "vue:node",
            vec![
                id.into(),
                kind,
                line.into(),
                end_line.into(),
                children.into(),
            ],
        );
        out.row("vue:node_span", vec![id.into(), start.into(), end.into()]);
        if let Some(parent_id) = parent {
            out.row("vue:parent", vec![id.into(), parent_id.into()]);
        }
        if (node.child_count() == 0 || node.is_error())
            && let Some(raw) = text.get(node.byte_range())
        {
            let trimmed = raw.trim_end();
            if !trimmed.is_empty() && !trimmed.contains('\n') && trimmed.len() <= MAX_TEXT {
                let value: FactValue = out.str(trimmed);
                out.row("vue:text", vec![id.into(), value]);
            }
        }
        Some(id)
    } else {
        parent
    };

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        emit_cst(child, current_parent, text, out, next_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vue_directives_shorthands_and_interpolations() {
        let src = "\
<template>
  <Tabs>
    <TabPanel v-for=\"item in items\" :key=\"item.id\" v-bind:title=\"item.title\" @click.prevent=\"select(item)\" #header=\"{ label }\">
      <span>{{ item.name }}</span>
    </TabPanel>
  </Tabs>
</template>
";
        let mut out = Out::new("src/Demo.vue", src);
        extract(src, true, true, &mut out);
        let facts = out.finish().facts;
        let tags: Vec<String> = facts
            .get("vue:tag")
            .iter()
            .map(|r| format!("{r:?}"))
            .collect();
        assert_eq!(tags.len(), 3, "{tags:#?}");

        let mut dir_tokens: Vec<String> = facts
            .get("vue:node")
            .iter()
            .filter_map(|row| match row.as_slice() {
                [FactValue::Int(id), FactValue::Str(kind), ..]
                    if matches!(kind.as_ref(), "directive_name" | ":" | "@" | "#") =>
                {
                    facts
                        .get("vue:text")
                        .iter()
                        .find_map(|t| match t.as_slice() {
                            [FactValue::Int(tid), FactValue::Str(txt)] if tid == id => {
                                Some(txt.to_string())
                            }
                            _ => None,
                        })
                }
                _ => None,
            })
            .collect();
        dir_tokens.sort();
        // `v-bind:title` contributes both `v-bind` and `:`, plus `:key`, `@click`, `#header`, `v-for`.
        assert_eq!(dir_tokens, ["#", ":", ":", "@", "v-bind", "v-for"]);

        let mut dir_values: Vec<String> = facts
            .get("vue:node")
            .iter()
            .filter_map(|row| match row.as_slice() {
                [FactValue::Int(id), FactValue::Str(kind), ..]
                    if matches!(kind.as_ref(), "directive_value" | "directive_modifier") =>
                {
                    facts
                        .get("vue:text")
                        .iter()
                        .find_map(|t| match t.as_slice() {
                            [FactValue::Int(tid), FactValue::Str(txt)] if tid == id => {
                                Some(txt.to_string())
                            }
                            _ => None,
                        })
                }
                _ => None,
            })
            .collect();
        dir_values.sort();
        assert_eq!(dir_values, ["click", "header", "key", "prevent", "title"]);
    }

    #[test]
    fn skips_non_html_template_blocks() {
        let src = "<template lang=\"pug\">\ndiv.hello\n</template>\n";
        let mut out = Out::new("src/Pug.vue", src);
        extract(src, true, true, &mut out);
        let facts = out.finish().facts;
        assert_eq!(facts.get("vue:tag").len(), 0);
        assert_eq!(facts.get("vue:node").len(), 0);
    }
}
