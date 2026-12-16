//! Script regions of Astro components (`.astro`), located by byte offset in the file so
//! every extracted fact keeps its original line and byte span.
//!
//! An Astro component has an optional TypeScript frontmatter fenced by `---` at the start
//! of the file and zero or more `<script>` blocks in its markup. Frontmatter runs on the
//! server; processed `<script>` blocks are bundled as client TypeScript modules; `<script
//! is:inline>` and `<script define:vars={...}>` blocks run inline in the browser.

use std::path::Path;

use oxc_span::SourceType;

use crate::vue::{find_close_tag, read_tag_name, skip_after, source_type_for_lang};

/// Which kind of script region an Astro block is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptKind {
    Frontmatter,
    Client,
    Inline,
}

impl ScriptKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Frontmatter => "frontmatter",
            Self::Client => "client",
            Self::Inline => "inline",
        }
    }
}

/// One script region inside an `.astro` file.
pub(crate) struct Script<'a> {
    pub(crate) kind: ScriptKind,
    /// Byte offset of `text` from the start of the `.astro` file.
    pub(crate) offset: u32,
    /// The script block's source text.
    pub(crate) text: &'a str,
    /// The language oxc should parse `text` as.
    pub(crate) source_type: SourceType,
}

/// A malformed script region in an `.astro` file (unclosed fence or unclosed `<script>`).
pub(crate) struct RegionError {
    pub(crate) offset: u32,
    pub(crate) message: &'static str,
}

/// Extracted script regions and any structural region errors of an `.astro` file.
pub(crate) struct Parsed<'a> {
    pub(crate) scripts: Vec<Script<'a>>,
    pub(crate) errors: Vec<RegionError>,
}

/// Whether `path` names an Astro component.
pub(crate) fn is_astro(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("astro"))
}

/// Extracts frontmatter and executable `<script>` blocks from an `.astro` file in source order.
pub(crate) fn parse(text: &str) -> Parsed<'_> {
    let mut scripts = Vec::new();
    let mut errors = Vec::new();
    let template_start = match extract_frontmatter(text) {
        Frontmatter::None => 0,
        Frontmatter::Unclosed(offset) => {
            errors.push(RegionError {
                offset: u32::try_from(offset).unwrap_or(u32::MAX),
                message: "Unclosed Astro frontmatter fence",
            });
            return Parsed { scripts, errors };
        }
        Frontmatter::Closed {
            body_start,
            body_end,
            after_close,
        } => {
            let body = &text[body_start..body_end];
            if !body.trim().is_empty() {
                scripts.push(Script {
                    kind: ScriptKind::Frontmatter,
                    offset: u32::try_from(body_start).unwrap_or(u32::MAX),
                    text: body,
                    source_type: SourceType::ts(),
                });
            }
            after_close
        }
    };

    scan_template_scripts(text, template_start, &mut scripts, &mut errors);
    Parsed { scripts, errors }
}

enum Frontmatter {
    None,
    Unclosed(usize),
    Closed {
        body_start: usize,
        body_end: usize,
        after_close: usize,
    },
}

fn extract_frontmatter(text: &str) -> Frontmatter {
    let start = skip_leading_bom_and_ws(text);
    if !is_line_start(text, start) {
        return Frontmatter::None;
    }
    let Some(body_start) = match_fence_line(text, start) else {
        return Frontmatter::None;
    };
    let Some(fence) = find_closing_fence(text, body_start) else {
        return Frontmatter::Unclosed(start);
    };
    Frontmatter::Closed {
        body_start,
        body_end: fence.end,
        after_close: fence.after,
    }
}

fn skip_leading_bom_and_ws(text: &str) -> usize {
    let mut pos = usize::from(text.starts_with('\u{FEFF}')) * '\u{FEFF}'.len_utf8();
    let bytes = text.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

fn is_line_start(text: &str, pos: usize) -> bool {
    let bom = usize::from(text.starts_with('\u{FEFF}')) * '\u{FEFF}'.len_utf8();
    pos == bom || text.as_bytes().get(pos.wrapping_sub(1)) == Some(&b'\n')
}

/// If `text[pos..]` is a `---` fence line (only optional spaces/tabs before newline/EOF),
/// returns the byte offset immediately after that line.
fn match_fence_line(text: &str, pos: usize) -> Option<usize> {
    if !text.get(pos..)?.starts_with("---") {
        return None;
    }
    let bytes = text.as_bytes();
    let mut i = pos + 3;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    match bytes.get(i) {
        None => Some(i),
        Some(b'\r') if bytes.get(i + 1) == Some(&b'\n') => Some(i + 2),
        Some(b'\n' | b'\r') => Some(i + 1),
        _ => None,
    }
}

struct ClosingFence {
    end: usize,
    after: usize,
}

/// Finds the closing `---` fence line, skipping JS/TS comments and string/template literals.
fn find_closing_fence(text: &str, from: usize) -> Option<ClosingFence> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if is_line_start(text, i)
            && let Some(after) = match_fence_line(text, i)
        {
            return Some(ClosingFence { end: i, after });
        }
        i = advance_ts_token(bytes, i);
    }
    None
}

fn advance_ts_token(bytes: &[u8], i: usize) -> usize {
    match bytes[i] {
        b'/' if bytes.get(i + 1) == Some(&b'/') => skip_line_comment(bytes, i + 2),
        b'/' if bytes.get(i + 1) == Some(&b'*') => skip_block_comment(bytes, i + 2),
        quote @ (b'\'' | b'"') => skip_quoted(bytes, i + 1, quote),
        b'`' => skip_template_literal(bytes, i + 1),
        _ => i + 1,
    }
}

fn skip_line_comment(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    if i < bytes.len() { i + 1 } else { i }
}

fn skip_block_comment(bytes: &[u8], mut i: usize) -> usize {
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_quoted(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == quote || bytes[i] == b'\n' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_template_literal(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'`' {
            return i + 1;
        }
        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
            i = skip_braced_expr(bytes, i + 2);
            continue;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_braced_expr(bytes: &[u8], mut i: usize) -> usize {
    let mut depth = 1usize;
    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                i += 1;
            }
            _ => i = advance_ts_token(bytes, i),
        }
    }
    i
}

fn scan_template_scripts<'a>(
    text: &'a str,
    from: usize,
    scripts: &mut Vec<Script<'a>>,
    errors: &mut Vec<RegionError>,
) {
    let mut pos = from;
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
        let Some(open) = parse_astro_open_tag(text, after_name) else {
            pos = lt + 1;
            continue;
        };
        if open.self_closing {
            pos = open.end;
            continue;
        }
        if tag.eq_ignore_ascii_case("style")
            || tag.eq_ignore_ascii_case("textarea")
            || tag.eq_ignore_ascii_case("title")
        {
            pos = find_close_tag(text, open.end, tag).map_or(text.len(), |(_, end)| end);
            continue;
        }
        if !tag.eq_ignore_ascii_case("script") {
            pos = open.end;
            continue;
        }
        let Some((close_start, close_end)) = find_close_tag(text, open.end, "script") else {
            errors.push(RegionError {
                offset: u32::try_from(lt).unwrap_or(u32::MAX),
                message: "Unclosed <script> tag",
            });
            break;
        };
        let body = &text[open.end..close_start];
        if !body.trim().is_empty()
            && let Some(classified) = classify_script(&open)
        {
            scripts.push(Script {
                kind: classified.kind,
                offset: u32::try_from(open.end).unwrap_or(u32::MAX),
                text: body,
                source_type: classified.source_type,
            });
        }
        pos = close_end;
    }
}

struct AstroOpenTag<'a> {
    end: usize,
    self_closing: bool,
    lang: Option<&'a str>,
    mime_type: Option<&'a str>,
    is_inline: bool,
    has_define_vars: bool,
}

fn parse_astro_open_tag(text: &str, start: usize) -> Option<AstroOpenTag<'_>> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut tag = AstroOpenTag {
        end: start,
        self_closing: false,
        lang: None,
        mime_type: None,
        is_inline: false,
        has_define_vars: false,
    };

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        match bytes[i] {
            b'>' => {
                tag.end = i + 1;
                return Some(tag);
            }
            b'/' if bytes.get(i + 1) == Some(&b'>') => {
                tag.end = i + 2;
                tag.self_closing = true;
                return Some(tag);
            }
            b'/' => i += 1,
            b'<' => return None,
            _ => i = read_astro_attr(text, bytes, i, &mut tag)?,
        }
    }
    None
}

fn read_astro_attr<'a>(
    text: &'a str,
    bytes: &[u8],
    start: usize,
    tag: &mut AstroOpenTag<'a>,
) -> Option<usize> {
    let mut i = start;
    while i < bytes.len()
        && !bytes[i].is_ascii_whitespace()
        && !matches!(bytes[i], b'=' | b'>' | b'/' | b'<')
    {
        i += 1;
    }
    let attr_name = &text[start..i];
    if attr_name.is_empty() {
        return Some(i + 1);
    }
    if attr_name.eq_ignore_ascii_case("is:inline") {
        tag.is_inline = true;
    } else if attr_name.eq_ignore_ascii_case("define:vars") {
        tag.has_define_vars = true;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'=') {
        return Some(i);
    }
    i += 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let (value, next) = match bytes.get(i).copied()? {
        b'{' => (None, skip_braced_expr(bytes, i + 1)),
        quote @ (b'"' | b'\'') => {
            let val_start = i + 1;
            let mut end = val_start;
            while end < bytes.len() && bytes[end] != quote {
                end += 1;
            }
            let after = if end < bytes.len() { end + 1 } else { end };
            (Some(&text[val_start..end]), after)
        }
        _ => {
            let val_start = i;
            let mut end = val_start;
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_whitespace()
                    || matches!(b, b'>' | b'<')
                    || (b == b'/' && bytes.get(end + 1) == Some(&b'>'))
                {
                    break;
                }
                end += 1;
            }
            (Some(&text[val_start..end]), end)
        }
    };
    if let Some(value) = value {
        if attr_name.eq_ignore_ascii_case("lang") {
            tag.lang = Some(value);
        } else if attr_name.eq_ignore_ascii_case("type") {
            tag.mime_type = Some(value);
        }
    }
    Some(next)
}

struct ClassifiedScript {
    kind: ScriptKind,
    source_type: SourceType,
}

fn classify_script(open: &AstroOpenTag<'_>) -> Option<ClassifiedScript> {
    if let Some(mime) = open.mime_type {
        let normalized = mime.trim().to_ascii_lowercase();
        let js_mime = matches!(
            normalized.as_str(),
            "" | "module"
                | "text/javascript"
                | "application/javascript"
                | "text/ecmascript"
                | "application/ecmascript"
        );
        if !js_mime {
            return None;
        }
    }
    let inline = open.is_inline || open.has_define_vars;
    let kind = if inline {
        ScriptKind::Inline
    } else {
        ScriptKind::Client
    };
    let source_type = if open.lang.is_some() {
        source_type_for_lang(open.lang)?
    } else if inline {
        let is_module = open
            .mime_type
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("module"));
        if is_module {
            SourceType::mjs()
        } else {
            SourceType::script()
        }
    } else {
        // Processed Astro <script> tags are TypeScript modules by default.
        SourceType::ts()
    };
    Some(ClassifiedScript { kind, source_type })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_frontmatter_and_client_script_with_exact_offsets() {
        let src = "---\nconst mode: string = import.meta.env.MODE;\n---\n<p>{mode}</p>\n<script>\n  console.log(import.meta.env.MODE);\n</script>\n";
        let parsed = parse(src);
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.scripts.len(), 2);

        assert_eq!(parsed.scripts[0].kind, ScriptKind::Frontmatter);
        assert_eq!(
            parsed.scripts[0].text,
            "const mode: string = import.meta.env.MODE;\n"
        );
        assert_eq!(
            &src[parsed.scripts[0].offset as usize
                ..parsed.scripts[0].offset as usize + parsed.scripts[0].text.len()],
            parsed.scripts[0].text
        );
        assert!(parsed.scripts[0].source_type.is_typescript());

        assert_eq!(parsed.scripts[1].kind, ScriptKind::Client);
        assert_eq!(
            parsed.scripts[1].text,
            "\n  console.log(import.meta.env.MODE);\n"
        );
        assert_eq!(
            &src[parsed.scripts[1].offset as usize
                ..parsed.scripts[1].offset as usize + parsed.scripts[1].text.len()],
            parsed.scripts[1].text
        );
        assert!(parsed.scripts[1].source_type.is_typescript());
    }

    #[test]
    fn skips_json_scripts_comments_and_styles_and_handles_inline_scripts() {
        let src = "---\nconst s = `---\nnot a fence\n`;\n---\n\
                   <!-- <script>bad()</script> -->\n\
                   <style>/* <script>nope()</script> */</style>\n\
                   <script type=\"application/ld+json\">{\"@type\": \"Thing\"}</script>\n\
                   <script type=\"application/json\">{\"a\": 1}</script>\n\
                   <script is:inline define:vars={{ x: \">\" }}>window.x = x;</script>\n";
        let parsed = parse(src);
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.scripts.len(), 2);
        assert_eq!(parsed.scripts[0].kind, ScriptKind::Frontmatter);
        assert_eq!(parsed.scripts[1].kind, ScriptKind::Inline);
        assert_eq!(parsed.scripts[1].text, "window.x = x;");
    }

    #[test]
    fn reports_unclosed_frontmatter_and_unclosed_script() {
        let unclosed_fm = "---\nconst a = 1;\n<p>hi</p>\n";
        let parsed = parse(unclosed_fm);
        assert_eq!(parsed.errors.len(), 1);
        assert_eq!(parsed.errors[0].offset, 0);

        let unclosed_script = "<p>hi</p>\n<script>\nconst a = 1;\n";
        let parsed = parse(unclosed_script);
        assert_eq!(parsed.errors.len(), 1);
    }
}
