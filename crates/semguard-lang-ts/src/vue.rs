//! Script blocks of Vue single-file components (`.vue`), located by byte offset in the
//! SFC so every extracted fact keeps its real line and byte span.

use std::path::Path;

use oxc_span::SourceType;

/// One `<script>` or `<script setup>` block inside a `.vue` file.
pub(crate) struct Script<'a> {
    /// Byte offset of `text` from the start of the `.vue` file.
    pub(crate) offset: u32,
    /// The script block's body, between `<script ...>` and `</script>`.
    pub(crate) text: &'a str,
    /// The script language declared by `lang="..."`, or ES module JavaScript by default.
    pub(crate) source_type: SourceType,
}

/// Whether `path` names a Vue single-file component.
pub(crate) fn is_vue(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("vue"))
}

/// Extracts every top-level JS/TS `<script>` block from a `.vue` file, in source order.
///
/// Template-only components and blocks with an unrecognized `lang` produce none.
pub(crate) fn scripts(text: &str) -> Vec<Script<'_>> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut pos = 0;

    while let Some(rel) = text[pos..].find('<') {
        let lt = pos + rel;
        if text[lt..].starts_with("<!--") {
            pos = skip_after(text, lt + 4, "-->");
            continue;
        }
        if text[lt..].starts_with("<![CDATA[") {
            pos = skip_after(text, lt + 9, "]]>");
            continue;
        }
        if text[lt..].starts_with("<!") || text[lt..].starts_with("</") {
            pos = skip_after(text, lt + 2, ">");
            continue;
        }
        let Some((tag, after_name)) = read_tag_name(text, lt + 1) else {
            pos = lt + 1;
            continue;
        };
        let Some(open) = parse_open_tag(text, after_name) else {
            pos = lt + 1;
            continue;
        };
        if open.self_closing {
            pos = open.end;
            continue;
        }
        if tag.eq_ignore_ascii_case("script") {
            let Some((close_start, close_end)) = find_close_tag(text, open.end, "script") else {
                break;
            };
            let body = &text[open.end..close_start];
            if !body.trim().is_empty()
                && let Some(source_type) = source_type_for_lang(open.lang)
            {
                found.push(Script {
                    offset: u32::try_from(open.end).unwrap_or(u32::MAX),
                    text: body,
                    source_type,
                });
            }
            pos = close_end;
        } else if tag.eq_ignore_ascii_case("template") {
            pos = skip_template(text, open.end);
        } else {
            pos = find_close_tag(text, open.end, tag).map_or(bytes.len(), |(_, end)| end);
        }
    }

    found
}

struct OpenTag<'a> {
    end: usize,
    self_closing: bool,
    lang: Option<&'a str>,
}

pub(crate) fn read_tag_name(text: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if !bytes.get(start).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
    {
        i += 1;
    }
    Some((&text[start..i], i))
}

fn parse_open_tag(text: &str, start: usize) -> Option<OpenTag<'_>> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut lang = None;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'>' => {
                return Some(OpenTag {
                    end: i + 1,
                    self_closing: false,
                    lang,
                });
            }
            b'/' if bytes.get(i + 1) == Some(&b'>') => {
                return Some(OpenTag {
                    end: i + 2,
                    self_closing: true,
                    lang,
                });
            }
            b'/' => {
                i += 1;
            }
            b'<' => return None,
            _ => {
                let name_start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'=' | b'>' | b'/' | b'<')
                {
                    i += 1;
                }
                let attr_name = &text[name_start..i];
                if attr_name.is_empty() {
                    i += 1;
                    continue;
                }
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if bytes.get(i) != Some(&b'=') {
                    continue;
                }
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let value = match bytes.get(i).copied() {
                    Some(quote @ (b'"' | b'\'')) => {
                        i += 1;
                        let val_start = i;
                        while i < bytes.len() && bytes[i] != quote {
                            i += 1;
                        }
                        let val = &text[val_start..i];
                        if i < bytes.len() {
                            i += 1;
                        }
                        val
                    }
                    Some(_) => {
                        let val_start = i;
                        while i < bytes.len() {
                            if bytes[i].is_ascii_whitespace()
                                || matches!(bytes[i], b'>' | b'<')
                                || (bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'>'))
                            {
                                break;
                            }
                            i += 1;
                        }
                        &text[val_start..i]
                    }
                    None => return None,
                };
                if attr_name.eq_ignore_ascii_case("lang") {
                    lang = Some(value);
                }
            }
        }
    }
    None
}

pub(crate) fn find_close_tag(text: &str, from: usize, tag: &str) -> Option<(usize, usize)> {
    let mut cursor = from;
    while let Some(rel) = text[cursor..].find("</") {
        let start = cursor + rel;
        if let Some(end) = match_close_tag(text, start, tag) {
            return Some((start, end));
        }
        cursor = start + 2;
    }
    None
}

fn match_close_tag(text: &str, start: usize, tag: &str) -> Option<usize> {
    let after = start + 2;
    let name_end = after + tag.len();
    let candidate = text.get(after..name_end)?;
    if !candidate.eq_ignore_ascii_case(tag) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut i = name_end;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    (bytes.get(i) == Some(&b'>')).then_some(i + 1)
}

/// Skips a top-level `<template>` block, counting nested `<template>` tags and skipping
/// HTML comments and quoted attributes.
fn skip_template(text: &str, from: usize) -> usize {
    let mut depth = 1usize;
    let mut pos = from;
    while depth > 0 {
        let Some(rel) = text[pos..].find('<') else {
            return text.len();
        };
        let lt = pos + rel;
        if text[lt..].starts_with("<!--") {
            pos = skip_after(text, lt + 4, "-->");
            continue;
        }
        if text[lt..].starts_with("</") {
            if let Some(end) = match_close_tag(text, lt, "template") {
                depth -= 1;
                pos = end;
            } else {
                pos = skip_after(text, lt + 2, ">");
            }
            continue;
        }
        if let Some((tag, after_name)) = read_tag_name(text, lt + 1)
            && let Some(open) = parse_open_tag(text, after_name)
        {
            if tag.eq_ignore_ascii_case("template") && !open.self_closing {
                depth += 1;
            }
            pos = open.end;
            continue;
        }
        pos = lt + 1;
    }
    pos
}

pub(crate) fn skip_after(text: &str, from: usize, needle: &str) -> usize {
    text.get(from..)
        .and_then(|rest| rest.find(needle))
        .map_or(text.len(), |rel| from + rel + needle.len())
}

pub(crate) fn source_type_for_lang(lang: Option<&str>) -> Option<SourceType> {
    let Some(lang) = lang else {
        return Some(SourceType::mjs());
    };
    match lang.trim().to_ascii_lowercase().as_str() {
        "ts" | "mts" | "cts" => Some(SourceType::ts()),
        "tsx" => Some(SourceType::tsx()),
        "js" | "mjs" | "cjs" => Some(SourceType::mjs()),
        "jsx" => Some(SourceType::mjs().with_jsx(true)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_script_setup_and_regular_script_with_offsets() {
        let src = "<template>\n  <template v-if=\"ok\"><div>hi</div></template>\n</template>\n\n<script lang=\"ts\">\nexport interface Props { label: string }\n</script>\n\n<script setup lang=\"ts\" generic=\"T extends Record<string, number>\">\nimport { x } from './x';\n</script>\n";
        let found = scripts(src);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0].text,
            "\nexport interface Props { label: string }\n"
        );
        assert_eq!(
            &src[found[0].offset as usize..found[0].offset as usize + found[0].text.len()],
            found[0].text
        );
        assert!(found[0].source_type.is_typescript());
        assert_eq!(found[1].text, "\nimport { x } from './x';\n");
        assert_eq!(
            &src[found[1].offset as usize..found[1].offset as usize + found[1].text.len()],
            found[1].text
        );
        assert!(found[1].source_type.is_typescript());
    }

    #[test]
    fn ignores_comments_template_scripts_and_unknown_langs() {
        let src = "<!-- <script lang=\"ts\">import a from './a'</script> -->\n\
                   <template><script>import b from './b'</script></template>\n\
                   <script lang=\"coffee\">x = 1</script>\n\
                   <script src=\"./external.ts\" />\n\
                   <script lang=\"tsx\">export const C = () => <div />;</script>\n";
        let found = scripts(src);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text, "export const C = () => <div />;");
        assert!(found[0].source_type.is_typescript());
        assert!(found[0].source_type.is_jsx());
    }

    #[test]
    fn template_only_and_empty_scripts_yield_nothing() {
        assert!(scripts("<template><div /></template>\n<style>.a {}</style>\n").is_empty());
        assert!(scripts("<script setup lang=\"ts\">   \n</script>").is_empty());
    }
}
