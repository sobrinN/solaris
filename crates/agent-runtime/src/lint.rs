use std::collections::{HashMap, HashSet};

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GfxLintSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GfxLintFinding {
    pub code: String,
    pub severity: GfxLintSeverity,
    pub message: String,
    pub fix_hint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GfxLintReport {
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<GfxLintFinding>,
    #[serde(skip)]
    pub descendant_svg_trap: bool,
}

const BRAND_CSS_VARS: &[&str] = &[
    "--brand-bg",
    "--brand-surface",
    "--brand-ink",
    "--brand-accent",
    "--brand-accent-secondary",
    "--brand-font-display",
    "--brand-font-body",
];

const LAYOUT_REFLOW_PROPS: &[&str] = &[
    "left",
    "right",
    "top",
    "bottom",
    "margin",
    "margintop",
    "marginright",
    "marginbottom",
    "marginleft",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "width",
    "height",
    "letterspacing",
    "letter-spacing",
    "wordspacing",
    "word-spacing",
    "fontsize",
    "font-size",
    "roundprops",
];

const GSAP_CONFIG_KEYS: &[&str] = &[
    "duration",
    "delay",
    "ease",
    "stagger",
    "repeat",
    "repeatDelay",
    "yoyo",
    "yoyoEase",
    "immediateRender",
    "overwrite",
    "paused",
    "id",
    "onStart",
    "onUpdate",
    "onComplete",
    "onRepeat",
    "onReverseComplete",
    "callbackScope",
    "data",
    "inherit",
    "lazy",
    "runBackwards",
    "startAt",
    "keyframes",
    "repeatRefresh",
    "reversed",
    "svgOrigin",
    "transformOrigin",
    "smoothOrigin",
    "clearProps",
];

struct LineIndex {
    newlines: Vec<usize>,
    len: usize,
}

impl LineIndex {
    fn new(src: &str) -> Self {
        let bytes = src.as_bytes();
        let mut newlines = Vec::new();
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                newlines.push(i);
            }
        }
        Self {
            newlines,
            len: bytes.len(),
        }
    }

    fn line_at(&self, byte_offset: usize) -> usize {
        let clamped = byte_offset.min(self.len);
        1 + self.newlines.partition_point(|&nl| nl < clamped)
    }
}

/// Matches JS regex `\w` (`[A-Za-z0-9_]`), intentionally excluding `$` so `$fetch()` matches `\bfetch\s*\(`.
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_js_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Checks for `<word><optional whitespace>(` with a non-word boundary before `<word>`.
fn has_call_pattern(source: &str, name: &str) -> bool {
    let bytes = source.as_bytes();
    let needle = name.as_bytes();
    let mut start = 0;
    while start + needle.len() <= bytes.len() {
        let Some(rel) = source[start..].find(name) else {
            break;
        };
        let pos = start + rel;
        let prev_ok = pos == 0 || !is_word_byte(bytes[pos - 1]);
        let mut after = pos + needle.len();
        while after < bytes.len() && bytes[after].is_ascii_whitespace() {
            after += 1;
        }
        if prev_ok && after < bytes.len() && bytes[after] == b'(' {
            return true;
        }
        start = pos + needle.len();
    }
    false
}

/// Checks for `new <whitespace> Date <optional whitespace>(`.
fn has_new_date_call(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut start = 0;
    while start + 3 <= bytes.len() {
        let Some(rel) = source[start..].find("new") else {
            break;
        };
        let pos = start + rel;
        let prev_ok = pos == 0 || !is_word_byte(bytes[pos - 1]);
        let mut i = pos + 3;
        let ws_start = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if prev_ok && i > ws_start && source[i..].starts_with("Date") {
            let mut after = i + 4;
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if after < bytes.len() && bytes[after] == b'(' {
                return true;
            }
        }
        start = pos + 3;
    }
    false
}

/// Checks for an exact identifier token (JS `\b` word boundary before and after).
fn has_word_token(source: &str, name: &str) -> bool {
    let bytes = source.as_bytes();
    let needle = name.as_bytes();
    let mut start = 0;
    while start + needle.len() <= bytes.len() {
        let Some(rel) = source[start..].find(name) else {
            break;
        };
        let pos = start + rel;
        let prev_ok = pos == 0 || !is_word_byte(bytes[pos - 1]);
        let after = pos + needle.len();
        let next_ok = after >= bytes.len() || !is_word_byte(bytes[after]);
        if prev_ok && next_ok {
            return true;
        }
        start = pos + needle.len();
    }
    false
}

/// Checks for `<obj>.<prop>` (with optional whitespace around `.`) bounded by word boundaries.
fn has_dotted_token(source: &str, obj: &str, prop: &str) -> bool {
    let bytes = source.as_bytes();
    let mut start = 0;
    while start + obj.len() <= bytes.len() {
        let Some(rel) = source[start..].find(obj) else {
            break;
        };
        let pos = start + rel;
        let prev_ok = pos == 0 || !is_word_byte(bytes[pos - 1]);
        let mut i = pos + obj.len();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if prev_ok && i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if source[i..].starts_with(prop) {
                let after = i + prop.len();
                if after >= bytes.len() || !is_word_byte(bytes[after]) {
                    return true;
                }
            }
        }
        start = pos + obj.len();
    }
    false
}

fn has_bracketed_prop(source: &str, prop: &str) -> bool {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] == b'[' {
            let mut j = i + 1;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len && matches!(bytes[j], b'"' | b'\'' | b'`') {
                let quote = bytes[j];
                j += 1;
                if source[j..].starts_with(prop) {
                    let after_prop = j + prop.len();
                    if after_prop < len && bytes[after_prop] == quote {
                        let mut k = after_prop + 1;
                        while k < len && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k < len && bytes[k] == b']' {
                            return true;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

/// Detects forbidden browser navigation APIs: bare `location`, `window.location`,
/// `document.location`, `self.location`, `globalThis.location`, `top.location`,
/// `parent.location`, `frames`, `document.URL`, `document.documentURI`, and
/// bracketed `["location"]` / `['location']`.
fn has_navigation_api(source: &str) -> bool {
    has_word_token(source, "location")
        || has_word_token(source, "frames")
        || has_dotted_token(source, "document", "URL")
        || has_dotted_token(source, "document", "documentURI")
        || has_bracketed_prop(source, "location")
}

/// Detects `file:` URI literals in HTML attributes.
fn has_file_uri_in_attr(attr_name: &str, raw_val: &str) -> bool {
    let lower = raw_val.trim().to_ascii_lowercase();
    if lower.starts_with("file:") || lower.contains("file:/") {
        return true;
    }
    attr_name == "content" && lower.contains("file:")
}

/// Detects `file:` URI literals in comment-stripped JS scripts or inline event handlers.
fn has_file_uri_in_js(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    if lower.contains("file:/") {
        return true;
    }
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if matches!(bytes[i], b'"' | b'\'' | b'`') {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if lower[j..].starts_with("file:") {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_external_url(raw: &str) -> bool {
    let trimmed = raw.trim().to_ascii_lowercase();
    !(trimmed.is_empty() || trimmed.starts_with("data:") || trimmed.starts_with('#'))
}

/// Parses HTML `srcset` candidates without splitting on the payload comma inside `data:` URIs.
fn srcset_has_external_url(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let url_start = i;
        let is_data_uri = bytes
            .get(i..i + 5)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"data:"));
        let mut seen_data_comma = false;
        while i < len && !bytes[i].is_ascii_whitespace() {
            if bytes[i] == b',' {
                if is_data_uri && !seen_data_comma {
                    seen_data_comma = true;
                } else {
                    break;
                }
            }
            i += 1;
        }
        let url = &raw[url_start..i];
        if is_external_url(url) {
            return true;
        }
        // Skip optional descriptor (e.g. `2x` or `400w`) up to the next comma.
        while i < len && bytes[i] != b',' {
            i += 1;
        }
        if i < len && bytes[i] == b',' {
            i += 1;
        }
    }
    false
}

fn strip_css_comments(css: &str) -> String {
    let bytes = css.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    while i < len {
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                i += 1;
            }
            if i + 1 < len {
                out.push_str("  ");
                i += 2;
            } else {
                i = len;
            }
        } else {
            let ch = css[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn css_has_at_import(css: &str) -> bool {
    let lower = css.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut start = 0;
    while let Some(rel) = lower[start..].find("@import") {
        let pos = start + rel;
        let after = pos + "@import".len();
        let next_ok = after >= bytes.len()
            || (!bytes[after].is_ascii_alphanumeric()
                && bytes[after] != b'-'
                && bytes[after] != b'_');
        if next_ok {
            return true;
        }
        start = after;
    }
    false
}

fn css_has_external_url(css: &str) -> bool {
    let lower = css.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while let Some(rel) = lower[i..].find("url") {
        let pos = i + rel;
        let prev_ok = pos == 0 || (!is_word_byte(bytes[pos - 1]) && bytes[pos - 1] != b'-');
        let mut cursor = pos + 3;
        while cursor < len && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if !prev_ok || cursor >= len || bytes[cursor] != b'(' {
            i = pos + 3;
            continue;
        }
        cursor += 1;
        while cursor < len && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let val = if cursor < len && (bytes[cursor] == b'"' || bytes[cursor] == b'\'') {
            let quote = bytes[cursor];
            cursor += 1;
            let val_start = cursor;
            while cursor < len && bytes[cursor] != quote {
                if bytes[cursor] == b'\\' && cursor + 1 < len {
                    cursor += 1 + css[cursor + 1..].chars().next().map_or(0, char::len_utf8);
                } else {
                    cursor += 1;
                }
            }
            let slice = &css[val_start..cursor];
            if cursor < len {
                cursor += 1;
            }
            slice
        } else {
            let val_start = cursor;
            while cursor < len && bytes[cursor] != b')' {
                cursor += 1;
            }
            &css[val_start..cursor]
        };
        if is_external_url(val) {
            return true;
        }
        i = cursor.min(len);
    }
    false
}

/// Finds the matching closing `}` for a `{` at `open_brace`, tracking nested braces.
fn find_matching_brace(s: &str, open_brace: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open_brace;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn strip_important(val: &str) -> &str {
    let trimmed = val.trim();
    if let Some(idx) = trimmed.rfind("!important")
        && idx + "!important".len() == trimmed.len()
    {
        return trimmed[..idx].trim_end();
    }
    trimmed
}

/// Quote- and parenthesis-aware declaration splitter so `data:image/svg+xml;utf8,...` is never split on `;`.
fn split_css_decls(body: &str) -> Vec<(&str, &str)> {
    let bytes = body.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: Option<u8> = None;

    while i <= len {
        let at_end = i == len;
        let b = if at_end { b';' } else { bytes[i] };
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if !at_end && (b == b'"' || b == b'\'') {
            quote = Some(b);
            i += 1;
            continue;
        }
        if !at_end && b == b'(' {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if !at_end && b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if at_end || (b == b';' && paren_depth == 0) {
            let chunk = &body[start..i];
            if let Some(colon) = chunk.find(':') {
                let prop = chunk[..colon].trim();
                let val = strip_important(&chunk[colon + 1..]);
                if !prop.is_empty() {
                    out.push((prop, val));
                }
            }
            start = i + 1;
        }
        i += 1;
    }
    out
}

/// Detects descendant CSS selectors like `.funnel svg { position: absolute; inset: 0; ... }`
/// or bare `svg { position: absolute; ... }` (without a direct-child `>` combinator) that
/// inadvertently capture nested icon `<svg>` elements when a scene contains multiple `<svg>` tags.
fn css_has_descendant_svg_absolute_trap(css: &str) -> bool {
    let lower = css.to_ascii_lowercase();
    let mut cursor = 0usize;
    while cursor < lower.len() {
        let Some(open_rel) = lower[cursor..].find('{') else {
            break;
        };
        let open = cursor + open_rel;
        let prelude_segment = &lower[cursor..open];
        if let Some(semi_rel) = prelude_segment.find(';') {
            let semi = cursor + semi_rel;
            if lower[cursor..semi].trim_start().starts_with('@') {
                cursor = semi + 1;
                continue;
            }
        }
        let Some(close) = find_matching_brace(&lower, open) else {
            break;
        };
        let selector_block = prelude_segment.trim();
        let body = &lower[open + 1..close];
        cursor = close + 1;

        if selector_block.starts_with('@') {
            if (selector_block.starts_with("@media")
                || selector_block.starts_with("@supports")
                || selector_block.starts_with("@layer")
                || selector_block.starts_with("@container")
                || selector_block.starts_with("@scope"))
                && css_has_descendant_svg_absolute_trap(body)
            {
                return true;
            }
            continue;
        }

        let mut positions_absolutely = false;
        let mut has_inset = false;
        let mut has_full_dim = false;
        let mut has_top = false;
        let mut has_left = false;
        for (prop, val) in split_css_decls(body) {
            match prop {
                "position" if val == "absolute" || val == "fixed" => {
                    positions_absolutely = true;
                }
                "inset" => has_inset = true,
                "width" | "height" if matches!(val, "100%" | "100vw" | "100vh" | "100dvh") => {
                    has_full_dim = true;
                }
                "top" => has_top = true,
                "left" => has_left = true,
                _ => {}
            }
        }
        if !positions_absolutely {
            continue;
        }
        let is_backdrop_sized = has_inset || has_full_dim || (has_top && has_left);

        for raw_sel in selector_block.split(',') {
            let sel = raw_sel.trim();
            if sel == "svg" {
                return true;
            }
            if is_backdrop_sized && sel.len() >= 4 && sel.ends_with("svg") {
                let before_svg = &sel[..sel.len() - 3];
                if before_svg.ends_with(char::is_whitespace) {
                    let trimmed_parent = before_svg.trim_end();
                    if !trimmed_parent.is_empty()
                        && !trimmed_parent.ends_with('>')
                        && !trimmed_parent.ends_with('+')
                        && !trimmed_parent.ends_with('~')
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[derive(Debug, Clone)]
struct HtmlTag {
    name: String,
    attrs: Vec<(String, String)>,
    line: usize,
}

struct ScannedHtml<'a> {
    tags: Vec<HtmlTag>,
    script_blocks: Vec<(&'a str, usize)>,
    style_blocks: Vec<(&'a str, usize)>,
}

fn find_closing_tag(html: &str, from: usize, tag_name: &str) -> Option<(usize, usize)> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let tag_bytes = tag_name.as_bytes();
    let mut i = from;
    while i + 2 + tag_bytes.len() <= len {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 2 + tag_bytes.len()].eq_ignore_ascii_case(tag_bytes)
        {
            let mut end = i + 2 + tag_bytes.len();
            if end < len && (bytes[end].is_ascii_whitespace() || bytes[end] == b'>') {
                while end < len && bytes[end] != b'>' {
                    end += 1;
                }
                let after = if end < len { end + 1 } else { len };
                return Some((i, after));
            }
        }
        i += 1;
    }
    None
}

/// Quote-aware HTML scanner that extracts opening tags plus raw `<script>` and `<style>` blocks.
fn scan_html(html: &str) -> ScannedHtml<'_> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let html_lines = LineIndex::new(html);
    let mut i = 0;
    let mut tags = Vec::new();
    let mut script_blocks = Vec::new();
    let mut style_blocks = Vec::new();

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Skip HTML comments <!-- ... -->
        if i + 4 <= len && &bytes[i..i + 4] == b"<!--" {
            if let Some(end) = html[i + 4..].find("-->") {
                i = i + 4 + end + 3;
                continue;
            }
            break;
        }
        let tag_start_offset = i;
        i += 1;
        if i >= len || bytes[i] == b'/' || bytes[i] == b'!' || bytes[i] == b'?' {
            continue;
        }
        let name_start = i;
        while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
            i += 1;
        }
        if i == name_start {
            continue;
        }
        let tag_name = html[name_start..i].to_ascii_lowercase();
        let tag_line = html_lines.line_at(tag_start_offset);
        let mut attrs = Vec::new();
        let mut self_closing = false;

        while i < len {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len || bytes[i] == b'>' {
                i = (i + 1).min(len);
                break;
            }
            if bytes[i] == b'/' {
                i += 1;
                if i < len && bytes[i] == b'>' {
                    self_closing = true;
                    i += 1;
                    break;
                }
                continue;
            }
            let attr_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            let attr_name = html[attr_start..i].to_ascii_lowercase();
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut attr_val = String::new();
            if i < len && bytes[i] == b'=' {
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    let val_start = i;
                    while i < len && bytes[i] != quote {
                        i += 1;
                    }
                    attr_val = html[val_start..i].to_string();
                    if i < len {
                        i += 1;
                    }
                } else {
                    let val_start = i;
                    while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    attr_val = html[val_start..i].to_string();
                }
            }
            if !attr_name.is_empty() {
                attrs.push((attr_name, attr_val));
            }
        }

        if !self_closing && (tag_name == "script" || tag_name == "style") {
            let body_start = i;
            let body_line = html_lines.line_at(body_start);
            let (body_end, next_pos) =
                find_closing_tag(html, body_start, &tag_name).unwrap_or((len, len));
            let body = &html[body_start..body_end];
            if tag_name == "script" {
                script_blocks.push((body, body_line));
            } else {
                style_blocks.push((body, body_line));
            }
            i = next_pos;
        }

        tags.push(HtmlTag {
            name: tag_name,
            attrs,
            line: tag_line,
        });
    }

    ScannedHtml {
        tags,
        script_blocks,
        style_blocks,
    }
}

#[derive(Debug, Clone)]
struct CssRule {
    selector: String,
    subject_tokens: Vec<String>,
    decls: Vec<(String, String)>,
    line: usize,
}

#[derive(Debug, Clone)]
struct TagStyle {
    tag_idx: usize,
    decls: Vec<(String, String)>,
    line: usize,
}

/// Extracts `#id`, `.class`, and tag tokens for the rightmost compound CSS selector.
/// Returns `None` for pseudo-element/pseudo-class selectors (`::before`, `:hover`, etc.).
fn extract_subject_tokens(raw_sel: &str) -> Option<Vec<String>> {
    let trimmed = raw_sel.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut last_sep = None;
    let bytes = trimmed.as_bytes();
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            _ if bracket_depth == 0
                && paren_depth == 0
                && (b.is_ascii_whitespace() || b == b'>' || b == b'+' || b == b'~') =>
            {
                last_sep = Some(idx);
            }
            _ => {}
        }
    }
    let subject = match last_sep {
        Some(idx) => trimmed[idx + 1..].trim(),
        None => trimmed,
    };
    if subject.is_empty() || subject.contains(':') {
        return None;
    }
    let mut tokens = Vec::new();
    let sbytes = subject.as_bytes();
    let mut i = 0;
    while i < sbytes.len() {
        if sbytes[i] == b'#' || sbytes[i] == b'.' {
            let start = i;
            i += 1;
            while i < sbytes.len()
                && (sbytes[i].is_ascii_alphanumeric() || sbytes[i] == b'-' || sbytes[i] == b'_')
            {
                i += 1;
            }
            if i > start + 1 {
                tokens.push(subject[start..i].to_string());
            }
        } else if sbytes[i] == b'[' {
            while i < sbytes.len() && sbytes[i] != b']' {
                i += 1;
            }
            if i < sbytes.len() {
                i += 1;
            }
        } else if sbytes[i].is_ascii_alphanumeric() || sbytes[i] == b'-' || sbytes[i] == b'_' {
            let start = i;
            while i < sbytes.len()
                && (sbytes[i].is_ascii_alphanumeric() || sbytes[i] == b'-' || sbytes[i] == b'_')
            {
                i += 1;
            }
            tokens.push(subject[start..i].to_ascii_lowercase());
        } else {
            i += 1;
        }
    }
    if tokens.is_empty() {
        None
    } else {
        Some(tokens)
    }
}

fn tag_tokens(tag: &HtmlTag) -> Vec<String> {
    let mut tokens = vec![tag.name.clone()];
    for (k, v) in &tag.attrs {
        if k == "id" {
            let id = v.trim();
            if !id.is_empty() {
                tokens.push(format!("#{id}"));
            }
        } else if k == "class" {
            for cls in v.split_whitespace() {
                if !cls.is_empty() {
                    tokens.push(format!(".{cls}"));
                }
            }
        }
    }
    tokens
}

fn token_matches_tag(tok: &str, t_tokens: &[String]) -> bool {
    t_tokens.iter().any(|t| t == tok)
}

fn subject_tokens_match_tag(subject_tokens: &[String], t_tokens: &[String]) -> bool {
    !subject_tokens.is_empty()
        && subject_tokens
            .iter()
            .all(|tok| token_matches_tag(tok, t_tokens))
}

fn is_non_tag_only_tokens(tokens: &[String]) -> bool {
    tokens
        .iter()
        .any(|t| t.starts_with('#') || t.starts_with('.'))
}

fn collect_css_rules_recursive(
    css: &str,
    base_line: usize,
    rules: &mut Vec<CssRule>,
    defined_vars: &mut HashSet<String>,
    line_index: Option<&LineIndex>,
) {
    let owned_lines;
    let css_lines = match line_index {
        Some(idx) => idx,
        None => {
            owned_lines = LineIndex::new(css);
            &owned_lines
        }
    };
    let mut cursor = 0usize;
    while cursor < css.len() {
        let Some(open_rel) = css[cursor..].find('{') else {
            break;
        };
        let open = cursor + open_rel;
        let prelude_segment = &css[cursor..open];
        if let Some(semi_rel) = prelude_segment.find(';') {
            let semi = cursor + semi_rel;
            let stmt = css[cursor..semi].trim();
            if stmt.starts_with('@') {
                cursor = semi + 1;
                continue;
            }
        }
        let Some(close) = find_matching_brace(css, open) else {
            break;
        };
        let selector_block = prelude_segment.trim();
        let selector_line = base_line + css_lines.line_at(cursor) - 1;
        let body = &css[open + 1..close];
        let body_line = base_line + css_lines.line_at(open + 1) - 1;
        cursor = close + 1;

        if selector_block.starts_with('@') {
            let lower_sel = selector_block.to_ascii_lowercase();
            if lower_sel.starts_with("@property") {
                if let Some(var_name) = selector_block
                    .split_whitespace()
                    .find(|w| w.starts_with("--"))
                {
                    defined_vars.insert(var_name.to_string());
                }
                continue;
            }
            if lower_sel.starts_with("@media")
                || lower_sel.starts_with("@supports")
                || lower_sel.starts_with("@layer")
                || lower_sel.starts_with("@container")
                || lower_sel.starts_with("@scope")
            {
                collect_css_rules_recursive(body, body_line, rules, defined_vars, None);
            }
            continue;
        }

        let mut decls = Vec::new();
        for (prop, val) in split_css_decls(body) {
            let prop_l = if prop.starts_with("--") {
                prop.to_string()
            } else {
                prop.to_ascii_lowercase()
            };
            if prop_l.starts_with("--") {
                defined_vars.insert(prop_l.clone());
            }
            decls.push((prop_l, val.to_string()));
        }
        if decls.is_empty() {
            continue;
        }

        for raw_sel in selector_block.split(',') {
            let sel = raw_sel.trim();
            if let Some(tokens) = extract_subject_tokens(sel) {
                rules.push(CssRule {
                    selector: sel.to_string(),
                    subject_tokens: tokens,
                    decls: decls.clone(),
                    line: selector_line,
                });
            }
        }
    }
}

fn prev_non_ws_allows_regex(out: &str) -> bool {
    let trimmed = out.trim_end();
    let Some(last) = trimmed.bytes().last() else {
        return true;
    };
    if matches!(
        last,
        b'(' | b'=' | b',' | b':' | b'[' | b'!' | b'?' | b';' | b'{' | b'}' | b'&' | b'|'
    ) {
        return true;
    }
    for kw in ["return", "typeof", "void", "delete", "throw", "case"] {
        if let Some(prefix) = trimmed.strip_suffix(kw)
            && (prefix.is_empty() || !prefix.bytes().last().is_some_and(is_js_ident_byte))
        {
            return true;
        }
    }
    false
}

/// Strips `//` and `/* */` comments from JS while preserving strings, template literals, regexes, and newlines.
fn strip_js_comments_preserving_lines(js: &str) -> String {
    let bytes = js.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            out.push(b as char);
            i += 1;
            while i < len {
                let c = js[i..].chars().next().unwrap_or(' ');
                out.push(c);
                i += c.len_utf8();
                if c == '\\' && i < len {
                    let esc = js[i..].chars().next().unwrap_or(' ');
                    out.push(esc);
                    i += esc.len_utf8();
                    continue;
                }
                if c as u32 == quote as u32 {
                    break;
                }
            }
            continue;
        }
        if b == b'/' && i + 1 < len {
            if bytes[i + 1] == b'/' {
                out.push_str("  ");
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    out.push(' ');
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                out.push_str("  ");
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                    i += 1;
                }
                if i + 1 < len {
                    out.push_str("  ");
                    i += 2;
                } else {
                    i = len;
                }
                continue;
            }
            if prev_non_ws_allows_regex(&out) {
                out.push('/');
                i += 1;
                let mut in_class = false;
                while i < len {
                    let c = js[i..].chars().next().unwrap_or(' ');
                    if c == '\n' {
                        break;
                    }
                    out.push(c);
                    i += c.len_utf8();
                    if c == '\\' && i < len {
                        let esc = js[i..].chars().next().unwrap_or(' ');
                        out.push(esc);
                        i += esc.len_utf8();
                        continue;
                    }
                    if c == '[' {
                        in_class = true;
                    } else if c == ']' {
                        in_class = false;
                    } else if c == '/' && !in_class {
                        break;
                    }
                }
                continue;
            }
        }
        let c = js[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Replaces string/template/regex literal bodies with spaces so executable identifier checks don't match prose.
fn mask_js_strings_preserving_lines(js_no_comments: &str) -> String {
    let bytes = js_no_comments.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            out.push(b as char);
            i += 1;
            while i < len {
                let c = js_no_comments[i..].chars().next().unwrap_or(' ');
                if c == '\n' {
                    out.push('\n');
                } else if c as u32 == quote as u32 {
                    out.push(c);
                    i += c.len_utf8();
                    break;
                } else {
                    out.push(' ');
                }
                i += c.len_utf8();
                if c == '\\' && i < len {
                    let esc = js_no_comments[i..].chars().next().unwrap_or(' ');
                    out.push(if esc == '\n' { '\n' } else { ' ' });
                    i += esc.len_utf8();
                }
            }
            continue;
        }
        let c = js_no_comments[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

fn unquote_js_str(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.len() >= 2 {
        let first = t.as_bytes()[0];
        let last = t.as_bytes()[t.len() - 1];
        if (first == b'"' || first == b'\'' || first == b'`') && first == last {
            return Some(t[1..t.len() - 1].to_string());
        }
    }
    None
}

fn parse_js_number(raw: &str) -> Option<f64> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if t.bytes()
        .all(|b| b.is_ascii_digit() || b == b'.' || b == b'+' || b == b'-')
    {
        t.parse::<f64>().ok().filter(|v| v.is_finite())
    } else {
        None
    }
}

fn is_zero_numeric(raw: &str) -> bool {
    parse_js_number(raw).is_some_and(|v| v == 0.0)
}

fn is_positive_numeric(raw: &str) -> bool {
    parse_js_number(raw).is_some_and(|v| v > 0.0)
}

fn skip_js_quoted(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let len = bytes.len();
    if start >= len {
        return len;
    }
    let quote = bytes[start];
    if !matches!(quote, b'\'' | b'"' | b'`') {
        return start;
    }
    let mut i = start + 1;
    while i < len {
        if bytes[i] == b'\\' && i + 1 < len {
            i = advance_utf8_char(s, i + 1);
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i = advance_utf8_char(s, i);
    }
    len
}

fn find_top_level_byte(s: &str, start: usize, target: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut paren = 0usize;
    let mut brace = 0usize;
    let mut bracket = 0usize;
    while i < len {
        let b = bytes[i];
        if matches!(b, b'\'' | b'"' | b'`') {
            i = skip_js_quoted(s, i);
            continue;
        }
        match b {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            _ if b == target && paren == 0 && brace == 0 && bracket == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_matching_delim(s: &str, open_idx: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < len {
        let b = bytes[i];
        if matches!(b, b'\'' | b'"' | b'`') {
            i = skip_js_quoted(s, i);
            continue;
        }
        if b == open_ch {
            depth += 1;
        } else if b == close_ch {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn split_top_level_comma(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    while let Some(comma) = find_top_level_byte(s, start, b',') {
        out.push(s[start..comma].trim());
        start = comma + 1;
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn find_top_level_colon(entry: &str) -> Option<usize> {
    find_top_level_byte(entry, 0, b':')
}

#[derive(Debug, Clone, Default)]
struct ParsedVars {
    props: Vec<(String, String)>,
    anim_props: Vec<String>,
    duration: Option<f64>,
    has_duration_key: bool,
    delay: f64,
    immediate_render: Option<bool>,
    overwrite_auto: bool,
    ease: Option<String>,
    filter: Option<String>,
    repeat: Option<String>,
    repeat_refresh: bool,
    attr_raw: Option<String>,
}

fn parse_vars_object(raw: &str) -> Option<ParsedVars> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut vars = ParsedVars::default();
    for entry in split_top_level_comma(inner) {
        let Some(colon) = find_top_level_colon(entry) else {
            continue;
        };
        let raw_key = entry[..colon].trim();
        let key = unquote_js_str(raw_key).unwrap_or_else(|| raw_key.to_string());
        let val = entry[colon + 1..].trim().to_string();
        if key.is_empty() {
            continue;
        }
        match key.as_str() {
            "duration" => {
                vars.has_duration_key = true;
                vars.duration = parse_js_number(&val);
            }
            "delay" => {
                vars.delay = parse_js_number(&val).unwrap_or(0.0);
            }
            "immediateRender" => {
                if val == "true" {
                    vars.immediate_render = Some(true);
                } else if val == "false" {
                    vars.immediate_render = Some(false);
                }
            }
            "overwrite" => {
                let unq = unquote_js_str(&val).unwrap_or_else(|| val.clone());
                if unq == "auto" || unq == "true" {
                    vars.overwrite_auto = true;
                }
            }
            "ease" => {
                vars.ease = Some(unquote_js_str(&val).unwrap_or_else(|| val.clone()));
            }
            "filter" => {
                vars.filter = Some(unquote_js_str(&val).unwrap_or_else(|| val.clone()));
            }
            "repeat" => {
                vars.repeat = Some(val.clone());
            }
            "repeatRefresh" => {
                vars.repeat_refresh = val == "true";
            }
            "attr" => {
                vars.attr_raw = Some(val.clone());
            }
            _ => {}
        }
        if !GSAP_CONFIG_KEYS.contains(&key.as_str()) {
            vars.anim_props.push(key.clone());
        }
        vars.props.push((key, val));
    }
    Some(vars)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GsapMethod {
    To,
    From,
    FromTo,
    Set,
}

#[derive(Debug, Clone)]
struct GsapCall {
    timeline_var: Option<String>,
    method: GsapMethod,
    target_raw: String,
    resolved_targets: Option<Vec<String>>,
    from_vars: Option<ParsedVars>,
    to_vars: ParsedVars,
    start_sec: Option<f64>,
    end_sec: Option<f64>,
    in_loop: bool,
    in_callback: bool,
    line: usize,
}

fn is_dynamic_target_str(s: &str) -> bool {
    s.contains("dwell") || s.contains("hold") || s.contains("proxy")
}

fn resolve_target_selectors(
    target_raw: &str,
    aliases: &HashMap<String, String>,
) -> Option<Vec<String>> {
    let trimmed = target_raw.trim();
    let str_val = unquote_js_str(trimmed).or_else(|| aliases.get(trimmed).cloned())?;
    if is_dynamic_target_str(&str_val) {
        return None;
    }
    let parts: Vec<String> = str_val
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    if parts.is_empty() { None } else { Some(parts) }
}

fn advance_utf8_char(s: &str, i: usize) -> usize {
    let bytes = s.as_bytes();
    if i >= bytes.len() {
        return bytes.len();
    }
    if bytes[i] < 0x80 {
        i + 1
    } else {
        i + s
            .get(i..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, char::len_utf8)
    }
}

fn collect_js_aliases_and_timelines(js: &str) -> (HashMap<String, String>, HashSet<String>) {
    let mut aliases = HashMap::new();
    let mut tl_vars = HashSet::new();
    let bytes = js.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if matches!(bytes[i], b'\'' | b'"' | b'`') {
            i = skip_js_quoted(js, i);
            continue;
        }
        let matched_kw = ["const", "let", "var"].iter().find(|&&kw| {
            bytes[i..].starts_with(kw.as_bytes())
                && (i == 0 || !is_js_ident_byte(bytes[i - 1]))
                && i + kw.len() < len
                && bytes[i + kw.len()].is_ascii_whitespace()
        });
        if let Some(kw) = matched_kw {
            let mut cursor = i + kw.len();
            while cursor < len && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            let var_start = cursor;
            while cursor < len && is_js_ident_byte(bytes[cursor]) {
                cursor += 1;
            }
            let var_name = if js.is_char_boundary(var_start) && js.is_char_boundary(cursor) {
                &js[var_start..cursor]
            } else {
                ""
            };
            while cursor < len && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if !var_name.is_empty() && cursor < len && bytes[cursor] == b'=' {
                cursor += 1;
                while cursor < len && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                if js.is_char_boundary(cursor) {
                    let rhs = &js[cursor..];
                    if let Some(rest) = rhs
                        .strip_prefix("gsap")
                        .or_else(|| rhs.strip_prefix("window.gsap"))
                    {
                        let r = rest.trim_start();
                        if let Some(after_dot) = r.strip_prefix('.')
                            && after_dot.trim_start().starts_with("timeline")
                        {
                            tl_vars.insert(var_name.to_string());
                        }
                    } else if let Some(rest) = rhs
                        .strip_prefix("document.querySelector(")
                        .or_else(|| rhs.strip_prefix("document.getElementById("))
                    {
                        let is_id = rhs.starts_with("document.getElementById(");
                        if let Some(end_p) = rest.find(')') {
                            let inner = rest[..end_p].trim();
                            if let Some(sel) = unquote_js_str(inner) {
                                let normalized = if is_id && !sel.starts_with('#') {
                                    format!("#{sel}")
                                } else {
                                    sel
                                };
                                aliases.insert(var_name.to_string(), normalized);
                            }
                        }
                    }
                }
            }
            i = cursor;
            continue;
        }
        i = advance_utf8_char(js, i);
    }

    (aliases, tl_vars)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Normal,
    Loop,
    Callback,
    Iife,
}

#[derive(Debug)]
struct TimelineCursor {
    cursor: Option<f64>,
    prev_start: Option<f64>,
    prev_end: Option<f64>,
}

impl Default for TimelineCursor {
    fn default() -> Self {
        Self {
            cursor: Some(0.0),
            prev_start: None,
            prev_end: None,
        }
    }
}

fn parse_timeline_pos(pos_raw: Option<&str>, state: &TimelineCursor, delay: f64) -> Option<f64> {
    let Some(raw) = pos_raw else {
        return state.cursor.map(|c| c + delay);
    };
    let trimmed = raw.trim();
    if let Some(num) = parse_js_number(trimmed) {
        return Some(num + delay);
    }
    let unq = unquote_js_str(trimmed)?;
    let u = unq.trim();
    if let Some(delta_str) = u.strip_prefix("+=").or_else(|| u.strip_prefix("-=")) {
        let sign = if u.starts_with("-=") { -1.0 } else { 1.0 };
        let delta = parse_js_number(delta_str)?;
        return state.cursor.map(|c| c + sign * delta + delay);
    }
    if let Some(after_lt) = u.strip_prefix('<') {
        let delta = if after_lt.is_empty() {
            0.0
        } else {
            parse_js_number(after_lt)?
        };
        return state.prev_start.map(|p| p + delta + delay);
    }
    if let Some(after_gt) = u.strip_prefix('>') {
        let delta = if after_gt.is_empty() {
            0.0
        } else {
            parse_js_number(after_gt)?
        };
        return state.prev_end.map(|p| p + delta + delay);
    }
    None
}

fn scan_gsap_script(
    js: &str,
    masked: &str,
    base_line: usize,
    js_lines: &LineIndex,
    defined_vars: &mut HashSet<String>,
) -> (Vec<GsapCall>, bool, bool, Option<usize>) {
    let (aliases, tl_vars) = collect_js_aliases_and_timelines(js);
    let mut calls = Vec::new();
    let mut tl_cursors: HashMap<String, TimelineCursor> = HashMap::new();
    let mut has_style_stroke_dashoffset = false;
    let mut has_infinite_repeat = false;
    let mut infinite_repeat_line: Option<usize> = None;

    // Detect *.style.strokeDashoffset = ... and *.style.setProperty("--var", ...)
    let bytes = js.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut scope_stack: Vec<ScopeKind> = Vec::new();
    let mut pending_scope: Option<ScopeKind> = None;
    let mut chained_tl: Option<String> = None;

    // Quick scan for style.strokeDashoffset = and setProperty("--...", ...) and repeat: -1
    {
        if masked.contains("strokeDashoffset") {
            let mut pos = 0usize;
            while let Some(rel) = masked[pos..].find("strokeDashoffset") {
                let abs = pos + rel;
                let before = masked[..abs].trim_end();
                let after = masked[abs + "strokeDashoffset".len()..].trim_start();
                if (before.ends_with(".style.") || before.ends_with("style."))
                    && after.starts_with('=')
                    && !after.starts_with("==")
                {
                    has_style_stroke_dashoffset = true;
                    break;
                }
                pos = abs + "strokeDashoffset".len();
            }
        }
        // Check `repeat: -1` anywhere in executable JS (including gsap.timeline({ repeat: -1 }))
        let mut rpos = 0usize;
        while let Some(rel) = masked[rpos..].find("repeat") {
            let abs = rpos + rel;
            let prev_ok = abs == 0 || !is_js_ident_byte(masked.as_bytes()[abs - 1]);
            let after_idx = abs + "repeat".len();
            let next_ok =
                after_idx >= masked.len() || !is_js_ident_byte(masked.as_bytes()[after_idx]);
            if prev_ok && next_ok {
                let rest = masked[after_idx..].trim_start();
                if let Some(after_colon) = rest.strip_prefix(':') {
                    let val_part = after_colon.trim_start();
                    if let Some(after_neg1) = val_part.strip_prefix("-1") {
                        let end_ok = after_neg1.is_empty()
                            || (!after_neg1.as_bytes()[0].is_ascii_digit()
                                && after_neg1.as_bytes()[0] != b'.');
                        if end_ok {
                            has_infinite_repeat = true;
                            infinite_repeat_line
                                .get_or_insert(base_line + js_lines.line_at(abs) - 1);
                        }
                    }
                }
            }
            rpos = after_idx;
        }
    }

    // Collect `setProperty("--foo", ...)`
    {
        let mut pos = 0usize;
        while let Some(rel) = js[pos..].find("setProperty") {
            let abs = pos + rel;
            let after = js[abs + "setProperty".len()..].trim_start();
            if after.starts_with('(') {
                let open_p = js[abs + "setProperty".len()..]
                    .find('(')
                    .map(|p| abs + "setProperty".len() + p);
                if let Some(op) = open_p
                    && let Some(cl) = find_matching_delim(js, op, b'(', b')')
                {
                    let args = split_top_level_comma(&js[op + 1..cl]);
                    if let Some(first) = args.first()
                        && let Some(prop) = unquote_js_str(first)
                    {
                        if prop.starts_with("--") {
                            defined_vars.insert(prop);
                        } else if prop.eq_ignore_ascii_case("stroke-dashoffset") {
                            has_style_stroke_dashoffset = true;
                        }
                    }
                }
            }
            pos = abs + "setProperty".len();
        }
    }

    while i < len {
        let b = bytes[i];
        if matches!(b, b'\'' | b'"' | b'`') {
            i = skip_js_quoted(js, i);
            chained_tl = None;
            continue;
        }
        if b == b'{' {
            scope_stack.push(pending_scope.take().unwrap_or(ScopeKind::Normal));
            i += 1;
            chained_tl = None;
            continue;
        }
        if b == b'}' {
            scope_stack.pop();
            i += 1;
            continue;
        }
        if b == b';' {
            chained_tl = None;
            i += 1;
            continue;
        }

        // Track loop / callback starters
        if bytes[i..].starts_with(b"forEach")
            && (i == 0 || !is_js_ident_byte(bytes[i - 1]))
            && i + 7 < len
            && !is_js_ident_byte(bytes[i + 7])
        {
            pending_scope = Some(ScopeKind::Loop);
            i += 7;
            continue;
        }
        if ((bytes[i..].starts_with(b"for") && (i + 3 == len || !is_js_ident_byte(bytes[i + 3])))
            || (bytes[i..].starts_with(b"while")
                && (i + 5 == len || !is_js_ident_byte(bytes[i + 5]))))
            && (i == 0 || !is_js_ident_byte(bytes[i - 1]))
        {
            let kw_len = if bytes[i..].starts_with(b"while") {
                5
            } else {
                3
            };
            let mut k = i + kw_len;
            while k < len && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < len && bytes[k] == b'(' {
                pending_scope = Some(ScopeKind::Loop);
                i = k;
                continue;
            }
        }
        if bytes[i..].starts_with(b"function")
            && (i == 0 || !is_js_ident_byte(bytes[i - 1]))
            && (i + 8 == len || !is_js_ident_byte(bytes[i + 8]))
        {
            let before = if js.is_char_boundary(i) {
                js[..i].trim_end()
            } else {
                ""
            };
            if before.ends_with('(') {
                pending_scope = Some(ScopeKind::Iife);
            } else {
                pending_scope = Some(ScopeKind::Callback);
            }
            i += 8;
            continue;
        }
        if b == b'=' && i + 1 < len && bytes[i + 1] == b'>' {
            if pending_scope.is_none() {
                pending_scope = Some(ScopeKind::Callback);
            }
            i += 2;
            continue;
        }

        // Check for `<receiver>.<method>(`
        if is_js_ident_byte(b) || (b == b'.' && chained_tl.is_some()) {
            let call_start = i;
            let receiver_is_chained = b == b'.';
            let receiver_name: Option<String>;
            let mut dot_pos: Option<usize> = None;

            if receiver_is_chained {
                receiver_name = chained_tl.clone();
                dot_pos = Some(i);
            } else {
                let mut k = i;
                while k < len && is_js_ident_byte(bytes[k]) {
                    k += 1;
                }
                let ident = &js[i..k];
                let mut after_ident = k;
                while after_ident < len && bytes[after_ident].is_ascii_whitespace() {
                    after_ident += 1;
                }
                // Handle `window.gsap`
                let (recv, dot_candidate) =
                    if ident == "window" && after_ident < len && bytes[after_ident] == b'.' {
                        let mut m = after_ident + 1;
                        while m < len && bytes[m].is_ascii_whitespace() {
                            m += 1;
                        }
                        let sub_start = m;
                        while m < len && is_js_ident_byte(bytes[m]) {
                            m += 1;
                        }
                        let sub = &js[sub_start..m];
                        while m < len && bytes[m].is_ascii_whitespace() {
                            m += 1;
                        }
                        (sub, m)
                    } else {
                        (ident, after_ident)
                    };

                if dot_candidate < len && bytes[dot_candidate] == b'.' {
                    if recv == "gsap" || tl_vars.contains(recv) {
                        receiver_name = Some(recv.to_string());
                        dot_pos = Some(dot_candidate);
                    } else {
                        receiver_name = None;
                    }
                } else {
                    receiver_name = None;
                }
                if receiver_name.is_none() {
                    i = k.max(i + 1);
                    if i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'.' {
                        chained_tl = None;
                    }
                    continue;
                }
            }

            if let (Some(recv), Some(dp)) = (receiver_name, dot_pos) {
                let mut m = dp + 1;
                while m < len && bytes[m].is_ascii_whitespace() {
                    m += 1;
                }
                let m_start = m;
                while m < len && is_js_ident_byte(bytes[m]) {
                    m += 1;
                }
                let method_str = &js[m_start..m];
                let mut p = m;
                while p < len && bytes[p].is_ascii_whitespace() {
                    p += 1;
                }
                let method = match method_str {
                    "to" => Some(GsapMethod::To),
                    "from" => Some(GsapMethod::From),
                    "fromTo" => Some(GsapMethod::FromTo),
                    "set" => Some(GsapMethod::Set),
                    _ => None,
                };
                if let Some(method) = method
                    && p < len
                    && bytes[p] == b'('
                    && let Some(close_p) = find_matching_delim(js, p, b'(', b')')
                {
                    let args = split_top_level_comma(&js[p + 1..close_p]);
                    let in_loop = scope_stack.contains(&ScopeKind::Loop);
                    let in_callback = scope_stack.contains(&ScopeKind::Callback);
                    let is_tl = recv != "gsap";
                    let line = base_line + js_lines.line_at(call_start) - 1;

                    let parsed_call = match method {
                        GsapMethod::FromTo if args.len() >= 3 => {
                            let target_raw = args[0].to_string();
                            let from_v = parse_vars_object(args[1]).unwrap_or_default();
                            let to_v = parse_vars_object(args[2]).unwrap_or_default();
                            let pos_raw = args.get(3).copied();
                            Some((target_raw, Some(from_v), to_v, pos_raw))
                        }
                        GsapMethod::To | GsapMethod::From | GsapMethod::Set if args.len() >= 2 => {
                            let target_raw = args[0].to_string();
                            let vars = parse_vars_object(args[1]).unwrap_or_default();
                            let pos_raw = args.get(2).copied();
                            Some((target_raw, None, vars, pos_raw))
                        }
                        _ => None,
                    };

                    if let Some((target_raw, from_vars, to_vars, pos_raw)) = parsed_call {
                        let resolved_targets = resolve_target_selectors(&target_raw, &aliases);
                        for vr in [from_vars.as_ref(), Some(&to_vars)].into_iter().flatten() {
                            for (k, _) in &vr.props {
                                if k.starts_with("--") {
                                    defined_vars.insert(k.clone());
                                }
                            }
                        }
                        let (start_sec, end_sec) = if is_tl {
                            let entry = tl_cursors.entry(recv.clone()).or_default();
                            let s = parse_timeline_pos(pos_raw, entry, to_vars.delay);
                            let dur = if method == GsapMethod::Set {
                                Some(0.0)
                            } else if to_vars.has_duration_key {
                                to_vars.duration
                            } else {
                                Some(0.5)
                            };
                            let e = match (s, dur) {
                                (Some(sv), Some(dv)) => Some(sv + dv),
                                _ => None,
                            };
                            entry.prev_start = s;
                            entry.prev_end = e;
                            if let Some(ev) = e {
                                entry.cursor = Some(entry.cursor.unwrap_or(0.0).max(ev));
                            } else {
                                entry.cursor = None;
                            }
                            (s, e)
                        } else {
                            (None, None)
                        };

                        calls.push(GsapCall {
                            timeline_var: if is_tl { Some(recv.clone()) } else { None },
                            method,
                            target_raw,
                            resolved_targets,
                            from_vars,
                            to_vars,
                            start_sec,
                            end_sec,
                            in_loop,
                            in_callback,
                            line,
                        });
                    }

                    // Support chaining `.to(...).to(...)` on timelines
                    let mut after_p = close_p + 1;
                    while after_p < len && bytes[after_p].is_ascii_whitespace() {
                        after_p += 1;
                    }
                    if is_tl && after_p < len && bytes[after_p] == b'.' {
                        chained_tl = Some(recv);
                        i = after_p;
                    } else {
                        chained_tl = None;
                        i = close_p + 1;
                    }
                    continue;
                }
            }
            chained_tl = None;
            i += 1;
            continue;
        }

        if !b.is_ascii_whitespace() {
            chained_tl = None;
        }
        i = advance_utf8_char(js, i);
    }

    (
        calls,
        has_style_stroke_dashoffset,
        has_infinite_repeat,
        infinite_repeat_line,
    )
}

struct SelectorInfo {
    tokens: Vec<String>,
    non_tag_key: Option<String>,
    tag_bits: Vec<u64>,
}

fn bitsets_intersect(a: &[u64], b: &[u64]) -> bool {
    a.iter().zip(b.iter()).any(|(&x, &y)| (x & y) != 0)
}

fn bitset_or_into(dst: &mut [u64], src: &[u64]) {
    for (d, &s) in dst.iter_mut().zip(src.iter()) {
        *d |= s;
    }
}

struct SelectorIndex {
    word_count: usize,
    token_to_tags: HashMap<String, Vec<u64>>,
    selector_cache: HashMap<String, Option<SelectorInfo>>,
}

impl SelectorIndex {
    fn new(tags: &[HtmlTag]) -> Self {
        let word_count = tags.len().div_ceil(64);
        let mut token_to_tags: HashMap<String, Vec<u64>> = HashMap::new();
        for (tag_idx, tag) in tags.iter().enumerate() {
            let word_idx = tag_idx / 64;
            let mask = 1u64 << (tag_idx % 64);
            for tok in tag_tokens(tag) {
                let bits = token_to_tags
                    .entry(tok)
                    .or_insert_with(|| vec![0u64; word_count]);
                bits[word_idx] |= mask;
            }
        }
        Self {
            word_count,
            token_to_tags,
            selector_cache: HashMap::new(),
        }
    }

    fn ensure_cached(&mut self, selector: &str) {
        if self.selector_cache.contains_key(selector) {
            return;
        }
        let info = extract_subject_tokens(selector).map(|tokens| self.build_info(tokens));
        self.selector_cache.insert(selector.to_string(), info);
    }

    fn get_selector_info(&mut self, selector: &str) -> Option<&SelectorInfo> {
        self.ensure_cached(selector);
        self.selector_cache.get(selector).and_then(|v| v.as_ref())
    }

    fn build_info(&self, tokens: Vec<String>) -> SelectorInfo {
        let non_tag_key = if is_non_tag_only_tokens(&tokens) {
            Some(tokens.join("\0"))
        } else {
            None
        };
        if self.word_count == 0 || tokens.is_empty() {
            return SelectorInfo {
                tokens,
                non_tag_key,
                tag_bits: vec![0u64; self.word_count],
            };
        }
        let Some(first) = self.token_to_tags.get(&tokens[0]) else {
            return SelectorInfo {
                tokens,
                non_tag_key,
                tag_bits: vec![0u64; self.word_count],
            };
        };
        let mut bits = first.clone();
        for tok in &tokens[1..] {
            let Some(next) = self.token_to_tags.get(tok) else {
                bits.fill(0);
                break;
            };
            let mut any = 0u64;
            for (b, &n) in bits.iter_mut().zip(next.iter()) {
                *b &= n;
                any |= *b;
            }
            if any == 0 {
                break;
            }
        }
        SelectorInfo {
            tokens,
            non_tag_key,
            tag_bits: bits,
        }
    }

    fn selectors_overlap(&mut self, a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        self.ensure_cached(a);
        self.ensure_cached(b);
        let Some(info_a) = self.selector_cache.get(a).and_then(|v| v.as_ref()) else {
            return false;
        };
        let Some(info_b) = self.selector_cache.get(b).and_then(|v| v.as_ref()) else {
            return false;
        };
        if info_a.non_tag_key.is_some() && info_a.non_tag_key == info_b.non_tag_key {
            return true;
        }
        bitsets_intersect(&info_a.tag_bits, &info_b.tag_bits)
    }
}

struct TargetMatcher {
    exact_selectors: HashSet<String>,
    non_tag_keys: HashSet<String>,
    matched_tag_bits: Vec<u64>,
    word_count: usize,
    has_any: bool,
}

impl TargetMatcher {
    fn new(word_count: usize) -> Self {
        Self {
            exact_selectors: HashSet::new(),
            non_tag_keys: HashSet::new(),
            matched_tag_bits: Vec::new(),
            word_count,
            has_any: false,
        }
    }

    fn add_selector(&mut self, selector: &str, index: &mut SelectorIndex) {
        self.has_any = true;
        self.exact_selectors.insert(selector.to_string());
        if let Some(info) = index.get_selector_info(selector) {
            if let Some(key) = &info.non_tag_key {
                self.non_tag_keys.insert(key.clone());
            }
            if self.word_count > 0 {
                if self.matched_tag_bits.is_empty() {
                    self.matched_tag_bits.resize(self.word_count, 0);
                }
                bitset_or_into(&mut self.matched_tag_bits, &info.tag_bits);
            }
        }
    }

    fn add_tag_idx(&mut self, tag_idx: usize) {
        self.has_any = true;
        if self.matched_tag_bits.is_empty() {
            self.matched_tag_bits.resize(self.word_count, 0);
        }
        self.matched_tag_bits[tag_idx / 64] |= 1u64 << (tag_idx % 64);
    }

    fn matches(&self, target: &str, index: &mut SelectorIndex) -> bool {
        if !self.has_any {
            return false;
        }
        if self.exact_selectors.contains(target) {
            return true;
        }
        let Some(info) = index.get_selector_info(target) else {
            return false;
        };
        if let Some(key) = &info.non_tag_key
            && self.non_tag_keys.contains(key)
        {
            return true;
        }
        !self.matched_tag_bits.is_empty()
            && bitsets_intersect(&info.tag_bits, &self.matched_tag_bits)
    }
}

struct HiddenTargetMatcher {
    base: TargetMatcher,
    bare_tag_names: HashSet<String>,
    multi_token_rules: Vec<Vec<String>>,
}

impl HiddenTargetMatcher {
    fn new(word_count: usize) -> Self {
        Self {
            base: TargetMatcher::new(word_count),
            bare_tag_names: HashSet::new(),
            multi_token_rules: Vec::new(),
        }
    }

    fn add_css_rule(&mut self, rule: &CssRule, index: &mut SelectorIndex) {
        self.base.add_selector(&rule.selector, index);
        if rule.subject_tokens.len() == 1 {
            let tok = &rule.subject_tokens[0];
            if !tok.starts_with('#') && !tok.starts_with('.') {
                self.bare_tag_names.insert(tok.clone());
            }
        } else if rule.subject_tokens.len() >= 2 {
            self.multi_token_rules.push(rule.subject_tokens.clone());
        }
    }

    fn add_tag_idx(&mut self, tag_idx: usize) {
        self.base.add_tag_idx(tag_idx);
    }

    fn add_selector(&mut self, selector: &str, index: &mut SelectorIndex) {
        self.base.add_selector(selector, index);
    }

    fn matches(&self, target: &str, index: &mut SelectorIndex) -> bool {
        if self.base.matches(target, index) {
            return true;
        }
        if self.bare_tag_names.is_empty() && self.multi_token_rules.is_empty() {
            return false;
        }
        let Some(info) = index.get_selector_info(target) else {
            return false;
        };
        if info.tokens.len() == 1 && self.bare_tag_names.contains(&info.tokens[0]) {
            return true;
        }
        self.multi_token_rules
            .iter()
            .any(|rule_toks| subject_tokens_match_tag(&info.tokens, rule_toks))
    }
}

struct WriterMinStartTracker {
    min_by_exact: HashMap<String, f64>,
    min_by_non_tag_key: HashMap<String, f64>,
    min_by_tag_idx: HashMap<usize, f64>,
    written_tag_bits: Vec<u64>,
    word_count: usize,
}

impl WriterMinStartTracker {
    fn new(word_count: usize) -> Self {
        Self {
            min_by_exact: HashMap::new(),
            min_by_non_tag_key: HashMap::new(),
            min_by_tag_idx: HashMap::new(),
            written_tag_bits: Vec::new(),
            word_count,
        }
    }

    fn add(&mut self, selector: &str, start_sec: f64, index: &mut SelectorIndex) {
        self.min_by_exact
            .entry(selector.to_string())
            .and_modify(|v| {
                if start_sec < *v {
                    *v = start_sec;
                }
            })
            .or_insert(start_sec);
        let Some(info) = index.get_selector_info(selector) else {
            return;
        };
        if let Some(key) = &info.non_tag_key {
            self.min_by_non_tag_key
                .entry(key.clone())
                .and_modify(|v| {
                    if start_sec < *v {
                        *v = start_sec;
                    }
                })
                .or_insert(start_sec);
        }
        if self.word_count > 0 {
            if self.written_tag_bits.is_empty() {
                self.written_tag_bits.resize(self.word_count, 0);
            }
            for (w, &bits_word) in info.tag_bits.iter().enumerate() {
                if bits_word == 0 {
                    continue;
                }
                self.written_tag_bits[w] |= bits_word;
                let base = w * 64;
                let mut word = bits_word;
                while word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    let tag_idx = base + bit;
                    self.min_by_tag_idx
                        .entry(tag_idx)
                        .and_modify(|v| {
                            if start_sec < *v {
                                *v = start_sec;
                            }
                        })
                        .or_insert(start_sec);
                    word &= word - 1;
                }
            }
        }
    }

    fn has_earlier_writer(
        &self,
        selector: &str,
        call_start_sec: f64,
        index: &mut SelectorIndex,
    ) -> bool {
        if let Some(&exact) = self.min_by_exact.get(selector)
            && call_start_sec > exact + 0.001
        {
            return true;
        }
        let Some(info) = index.get_selector_info(selector) else {
            return false;
        };
        if let Some(key) = &info.non_tag_key
            && let Some(&by_key) = self.min_by_non_tag_key.get(key)
            && call_start_sec > by_key + 0.001
        {
            return true;
        }
        if !self.written_tag_bits.is_empty() {
            for (w, (&bits_word, &written_word)) in info
                .tag_bits
                .iter()
                .zip(self.written_tag_bits.iter())
                .enumerate()
            {
                let mut word = bits_word & written_word;
                if word == 0 {
                    continue;
                }
                let base = w * 64;
                while word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    if let Some(&min_start) = self.min_by_tag_idx.get(&(base + bit))
                        && call_start_sec > min_start + 0.001
                    {
                        return true;
                    }
                    word &= word - 1;
                }
            }
        }
        false
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ZeroScaleKind {
    ScaleX0,
    ScaleY0,
    Scale0,
    Always,
}

fn classify_zero_scale_hide(css_transform: &str) -> ZeroScaleKind {
    let lower = css_transform.to_ascii_lowercase();
    if lower.contains("translate") {
        return ZeroScaleKind::Always;
    }
    let compact: String = lower.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    match compact.as_str() {
        "scalex(0)" => ZeroScaleKind::ScaleX0,
        "scaley(0)" => ZeroScaleKind::ScaleY0,
        "scale(0)" => ZeroScaleKind::Scale0,
        _ => ZeroScaleKind::Always,
    }
}

fn css_transform_has_translate_or_scale(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    lower.contains("translate") || lower.contains("scale")
}

fn css_value_is_exact_zero(val: &str) -> bool {
    parse_js_number(val).is_some_and(|v| v == 0.0)
}

fn css_dasharray_is_multi_component(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("inherit")
        || trimmed.eq_ignore_ascii_case("initial")
    {
        return false;
    }
    let count = trimmed
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .count();
    count >= 2
}

fn gsap_dasharray_is_single_component(raw: &str) -> bool {
    let t = raw.trim();
    if let Some(unq) = unquote_js_str(t) {
        let count = unq
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .count();
        return count <= 1;
    }
    true
}

fn ease_is_back_or_elastic(ease: &str) -> bool {
    let lower = ease.to_ascii_lowercase();
    for kw in ["back", "elastic"] {
        let mut start = 0usize;
        while let Some(rel) = lower[start..].find(kw) {
            let pos = start + rel;
            let prev_ok = pos == 0 || !is_word_byte(lower.as_bytes()[pos - 1]);
            let after = pos + kw.len();
            let next_ok = after >= lower.len() || !is_word_byte(lower.as_bytes()[after]);
            if prev_ok && next_ok {
                return true;
            }
            start = after;
        }
    }
    false
}

fn gsap_attr_has_stroke_dashoffset(attr_raw: &str) -> bool {
    let Some(parsed) = parse_vars_object(attr_raw) else {
        return attr_raw.contains("stroke-dashoffset") || attr_raw.contains("strokeDashoffset");
    };
    parsed
        .props
        .iter()
        .any(|(k, _)| k == "stroke-dashoffset" || k == "strokeDashoffset")
}

fn check_undefined_css_vars_in_str(
    text: &str,
    base_line: usize,
    defined_vars: &HashSet<String>,
    seen_undefined: &mut HashSet<String>,
    out: &mut Vec<(String, usize)>,
    line_index: Option<&LineIndex>,
) {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut owned_lines: Option<LineIndex> = None;
    let mut pos = 0usize;

    while let Some(rel) = lower[pos..].find("var(") {
        let idx = pos + rel;
        let prev_ok = idx == 0 || (!is_word_byte(bytes[idx - 1]) && bytes[idx - 1] != b'-');
        if !prev_ok {
            pos = idx + 4;
            continue;
        }
        let open_p = idx + 3;
        let Some(close_p) = find_matching_delim(text, open_p, b'(', b')') else {
            pos = idx + 4;
            continue;
        };
        let inner = &text[open_p + 1..close_p];
        // Check for top-level comma (fallback)
        let mut depth = 0usize;
        let mut has_fallback = false;
        for &b in inner.as_bytes() {
            match b {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    has_fallback = true;
                    break;
                }
                _ => {}
            }
        }
        if !has_fallback {
            let var_name = inner.trim();
            if var_name.starts_with("--")
                && !var_name.contains("${")
                && var_name[2..]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                && !defined_vars.contains(var_name)
                && seen_undefined.insert(var_name.to_string())
            {
                let lines = match line_index {
                    Some(l) => l,
                    None => owned_lines.get_or_insert_with(|| LineIndex::new(text)),
                };
                let line = base_line + lines.line_at(idx) - 1;
                out.push((var_name.to_string(), line));
            }
        }
        pos = idx + 4;
    }
}

fn extract_js_string_literals(js_no_comments: &str, js_lines: &LineIndex) -> Vec<(String, usize)> {
    let bytes = js_no_comments.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if b == b'\'' || b == b'"' || b == b'`' {
            let q = b;
            let start_offset = i;
            i += 1;
            let content_start = i;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    break;
                }
                i += 1;
            }
            let val = &js_no_comments[content_start..i];
            if val.contains("var(") {
                out.push((val.to_string(), js_lines.line_at(start_offset)));
            }
            if i < len {
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    out
}

fn has_webgl_get_context(js_no_comments: &str, masked: &str) -> bool {
    let bytes = js_no_comments.as_bytes();
    let masked_bytes = masked.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;

    while let Some(rel) = js_no_comments[pos..].find("getContext") {
        let abs = pos + rel;
        let in_code = masked_bytes
            .get(abs..abs + "getContext".len())
            .is_some_and(|s| s == b"getContext");
        let prev_ok = abs == 0 || !is_word_byte(bytes[abs - 1]);
        let mut cursor = abs + "getContext".len();
        while cursor < len && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if in_code
            && prev_ok
            && cursor < len
            && bytes[cursor] == b'('
            && let Some(close_p) = find_matching_delim(js_no_comments, cursor, b'(', b')')
        {
            let args = split_top_level_comma(&js_no_comments[cursor + 1..close_p]);
            if let Some(first) = args.first()
                && let Some(ctx) = unquote_js_str(first)
            {
                let lower = ctx.trim().to_ascii_lowercase();
                if matches!(lower.as_str(), "webgl" | "webgl2" | "experimental-webgl") {
                    return true;
                }
            }
        }
        pos = abs + "getContext".len();
    }
    false
}

fn has_webgl_or_threejs(js_no_comments: &str, masked: &str) -> bool {
    if has_webgl_get_context(js_no_comments, masked) {
        return true;
    }
    if has_word_token(masked, "WebGLRenderingContext")
        || has_word_token(masked, "WebGL2RenderingContext")
    {
        return true;
    }
    // Check `THREE.` outside strings/comments
    let bytes = masked.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = masked[pos..].find("THREE") {
        let abs = pos + rel;
        let prev_ok = abs == 0 || !is_word_byte(bytes[abs - 1]);
        let mut after = abs + 5;
        while after < bytes.len() && bytes[after].is_ascii_whitespace() {
            after += 1;
        }
        if prev_ok && after < bytes.len() && bytes[after] == b'.' {
            return true;
        }
        pos = abs + 5;
    }
    false
}

fn is_relative_gsap_val(raw: &str) -> bool {
    unquote_js_str(raw)
        .map(|s| {
            let t = s.trim_start();
            t.starts_with("+=") || t.starts_with("-=")
        })
        .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
fn push_finding(
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
    findings: &mut Vec<GfxLintFinding>,
    code: &str,
    severity: GfxLintSeverity,
    base_message: &str,
    fix_hint: &str,
    selector: Option<String>,
    line: Option<usize>,
) {
    let full_message = format!("{base_message} Fix: {fix_hint}");
    match severity {
        GfxLintSeverity::Error => errors.push(full_message.clone()),
        GfxLintSeverity::Warning => warnings.push(full_message.clone()),
    }
    findings.push(GfxLintFinding {
        code: code.to_string(),
        severity,
        message: full_message,
        fix_hint: fix_hint.to_string(),
        selector,
        line,
    });
}

pub fn lint_gfx_html(html: &str) -> GfxLintReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut findings = Vec::new();

    let scanned = scan_html(html);
    let mut selector_index = SelectorIndex::new(&scanned.tags);
    let mut has_ext_script = false;
    let mut has_ext_resource = false;
    let mut has_forbidden_media_tag = false;
    let mut has_meta_refresh = false;
    let mut has_file_uri = false;
    let mut has_finite_data_duration = false;

    let mut js_snippets: Vec<(&str, usize)> = scanned.script_blocks.clone();
    let mut clean_inline_styles: Vec<(String, usize)> = Vec::new();
    let mut tag_styles: Vec<TagStyle> = Vec::new();

    let mut defined_css_vars: HashSet<String> =
        BRAND_CSS_VARS.iter().map(|s| (*s).to_string()).collect();

    for (tag_idx, tag) in scanned.tags.iter().enumerate() {
        for (k, v) in &tag.attrs {
            if !has_file_uri && has_file_uri_in_attr(k, v) {
                has_file_uri = true;
            }
            if k == "data-duration"
                && let Ok(dur) = v.trim().parse::<f64>()
                && dur.is_finite()
                && dur > 0.0
            {
                has_finite_data_duration = true;
            }
            if k.starts_with("on") && k.len() > 2 && !v.trim().is_empty() {
                js_snippets.push((v.as_str(), tag.line));
            } else if k == "style" && !v.trim().is_empty() {
                let clean_inline = strip_css_comments(v);
                let mut decls = Vec::new();
                for (prop, val) in split_css_decls(&clean_inline) {
                    let prop_l = if prop.starts_with("--") {
                        prop.to_string()
                    } else {
                        prop.to_ascii_lowercase()
                    };
                    if prop_l.starts_with("--") {
                        defined_css_vars.insert(prop_l.clone());
                    }
                    decls.push((prop_l, val.to_string()));
                }
                if !decls.is_empty() {
                    tag_styles.push(TagStyle {
                        tag_idx,
                        decls,
                        line: tag.line,
                    });
                }
                clean_inline_styles.push((clean_inline, tag.line));
            }
        }

        match tag.name.as_str() {
            "script" if tag.attrs.iter().any(|(k, _)| k == "src") => {
                has_ext_script = true;
            }
            "img"
                if tag.attrs.iter().any(|(k, v)| {
                    (k == "src" && is_external_url(v))
                        || (k == "srcset" && srcset_has_external_url(v))
                }) =>
            {
                has_ext_resource = true;
            }
            "iframe"
                if tag
                    .attrs
                    .iter()
                    .any(|(k, v)| k == "src" && is_external_url(v)) =>
            {
                has_ext_resource = true;
            }
            "link"
                if tag
                    .attrs
                    .iter()
                    .any(|(k, v)| k == "href" && is_external_url(v)) =>
            {
                has_ext_resource = true;
            }
            "image"
                if tag
                    .attrs
                    .iter()
                    .any(|(k, v)| (k == "href" || k == "xlink:href") && is_external_url(v)) =>
            {
                has_ext_resource = true;
            }
            "video" | "audio" | "source" | "object" | "embed" => {
                has_forbidden_media_tag = true;
            }
            "meta"
                if tag.attrs.iter().any(|(k, v)| {
                    k == "http-equiv" && v.trim().eq_ignore_ascii_case("refresh")
                }) =>
            {
                has_meta_refresh = true;
            }
            _ => {}
        }
    }

    if has_ext_script {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-external-script",
            GfxLintSeverity::Error,
            "External <script src=...> tags are forbidden in Solaris GFX; use inline deterministic CSS or runtime bindings.",
            "Remove <script src=...> and inline deterministic logic using global window.gsap.",
            None,
            None,
        );
    }
    if has_ext_resource {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-external-resource",
            GfxLintSeverity::Error,
            "External URLs in <img>, <image>, <link>, or <iframe> tags are forbidden in Solaris GFX; inline data: URIs or CSS tokens instead.",
            "Replace external URLs with inline data: URIs, inline <svg>, or --brand-* CSS tokens.",
            None,
            None,
        );
    }
    if has_forbidden_media_tag {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-embedded-media",
            GfxLintSeverity::Error,
            "Embedded media/plugin tags (<video>, <audio>, <source>, <object>, <embed>) are forbidden in Solaris GFX; compose media via timeline tracks.",
            "Remove embedded media tags from G1 HTML and place video/audio assets on V1/V2/A1/A2 timeline tracks.",
            None,
            None,
        );
    }
    if has_meta_refresh {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-meta-refresh",
            GfxLintSeverity::Error,
            "<meta http-equiv=\"refresh\"> redirects are forbidden in Solaris GFX.",
            "Remove the <meta http-equiv=\"refresh\"> tag so the scene renders offline deterministically.",
            None,
            None,
        );
    }

    let mut has_css_import = false;
    let mut has_css_ext_url = false;
    let mut has_descendant_svg_abs = false;
    let mut css_rules: Vec<CssRule> = Vec::new();
    let mut clean_style_blocks: Vec<(String, usize, LineIndex)> = Vec::new();

    let mut scan_clean_css = |css: &str| {
        if !has_css_import && css_has_at_import(css) {
            has_css_import = true;
        }
        if !has_css_ext_url && css_has_external_url(css) {
            has_css_ext_url = true;
        }
        if !has_descendant_svg_abs && css_has_descendant_svg_absolute_trap(css) {
            has_descendant_svg_abs = true;
        }
    };

    for (raw_css, css_line) in &scanned.style_blocks {
        let clean = strip_css_comments(raw_css);
        let css_lines = LineIndex::new(&clean);
        collect_css_rules_recursive(
            &clean,
            *css_line,
            &mut css_rules,
            &mut defined_css_vars,
            Some(&css_lines),
        );
        scan_clean_css(&clean);
        clean_style_blocks.push((clean, *css_line, css_lines));
    }

    for (clean_inline, _) in &clean_inline_styles {
        scan_clean_css(clean_inline);
    }
    if has_css_import {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-css-import",
            GfxLintSeverity::Error,
            "CSS @import rules are forbidden in Solaris GFX; inline deterministic styles only.",
            "Remove @import and inline styles directly inside <style> using bundled Sora and --brand-* tokens.",
            None,
            None,
        );
    }
    if has_css_ext_url {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-external-css-url",
            GfxLintSeverity::Error,
            "External CSS url(...) resources are forbidden in Solaris GFX; use data: URIs or #fragment refs.",
            "Replace external url(...) references with inline data: URIs or local SVG #id fragment refs.",
            None,
            None,
        );
    }

    // Comment-stripped & string-masked JS (computed once per script/handler)
    struct PreparedJsSnippet {
        clean: String,
        masked: String,
        line: usize,
        line_index: LineIndex,
    }

    let prepared_js_snippets: Vec<PreparedJsSnippet> = js_snippets
        .iter()
        .map(|(raw, ln)| {
            let clean = strip_js_comments_preserving_lines(raw);
            let masked = mask_js_strings_preserving_lines(&clean);
            let line_index = LineIndex::new(&clean);
            PreparedJsSnippet {
                clean,
                masked,
                line: *ln,
                line_index,
            }
        })
        .collect();

    for (code, api, msg, fix) in [
        (
            "no-date-now",
            "Date.now",
            "Non-deterministic API 'Date.now()' is forbidden in Solaris GFX; bind animations to timeline time.",
            "Remove Date.now() and drive motion from a paused GSAP timeline or window.__solarisOnSeek(t).",
        ),
        (
            "no-performance-now",
            "performance.now",
            "Non-deterministic API 'performance.now()' is forbidden in Solaris GFX; bind animations to timeline time.",
            "Remove performance.now() and drive motion from a paused GSAP timeline or window.__solarisOnSeek(t).",
        ),
        (
            "no-unseeded-random",
            "Math.random",
            "Non-deterministic API 'Math.random()' is forbidden in Solaris GFX; use a seeded PRNG.",
            "Replace Math.random() with a deterministic seeded PRNG (e.g. mulberry32).",
        ),
        (
            "no-set-interval",
            "setInterval",
            "Non-deterministic API 'setInterval()' is forbidden in Solaris GFX; drive motion via __solarisOnSeek or GSAP timelines.",
            "Replace setInterval() with a deterministic GSAP timeline or window.__solarisOnSeek(t).",
        ),
        (
            "no-set-timeout",
            "setTimeout",
            "Non-deterministic API 'setTimeout()' is forbidden in Solaris GFX; drive motion via __solarisOnSeek or GSAP timelines.",
            "Replace setTimeout() with positioned GSAP timeline steps (e.g. tl.to(..., atSec)).",
        ),
        (
            "no-request-animation-frame",
            "requestAnimationFrame",
            "Non-deterministic API 'requestAnimationFrame()' is forbidden in Solaris GFX; drive motion via __solarisOnSeek.",
            "Remove requestAnimationFrame() and drive frame updates via GSAP or window.__solarisOnSeek(t).",
        ),
        (
            "no-fetch",
            "fetch",
            "Network API 'fetch()' is forbidden in Solaris GFX; overlays must render offline deterministically.",
            "Remove fetch() and embed static or prop-interpolated data directly in the HTML.",
        ),
        (
            "no-dynamic-import",
            "import",
            "Dynamic 'import()' is forbidden in Solaris GFX; inline deterministic code only.",
            "Remove dynamic import() and use inline code with the bundled window.gsap global.",
        ),
    ] {
        if prepared_js_snippets
            .iter()
            .any(|s| has_call_pattern(&s.clean, api))
        {
            push_finding(
                &mut errors,
                &mut warnings,
                &mut findings,
                code,
                GfxLintSeverity::Error,
                msg,
                fix,
                None,
                None,
            );
        }
    }

    if prepared_js_snippets
        .iter()
        .any(|s| has_new_date_call(&s.clean))
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-new-date",
            GfxLintSeverity::Error,
            "Non-deterministic API 'new Date()' is forbidden in Solaris GFX; bind animations to timeline time.",
            "Remove new Date() and bind timing to GSAP timeline seconds or window.__solarisOnSeek(t).",
            None,
            None,
        );
    }
    if prepared_js_snippets
        .iter()
        .any(|s| has_word_token(&s.clean, "XMLHttpRequest"))
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-xhr",
            GfxLintSeverity::Error,
            "Network API 'XMLHttpRequest' is forbidden in Solaris GFX; overlays must render offline deterministically.",
            "Remove XMLHttpRequest and embed static or prop-driven data directly in the HTML.",
            None,
            None,
        );
    }
    if prepared_js_snippets
        .iter()
        .any(|s| has_word_token(&s.clean, "WebSocket"))
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-websocket",
            GfxLintSeverity::Error,
            "Network API 'WebSocket' is forbidden in Solaris GFX; overlays must render offline deterministically.",
            "Remove WebSocket usage and supply deterministic data via props.",
            None,
            None,
        );
    }
    if prepared_js_snippets
        .iter()
        .any(|s| has_word_token(&s.clean, "EventSource"))
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-event-source",
            GfxLintSeverity::Error,
            "Network API 'EventSource' is forbidden in Solaris GFX; overlays must render offline deterministically.",
            "Remove EventSource usage and supply deterministic data via props.",
            None,
            None,
        );
    }
    if prepared_js_snippets
        .iter()
        .any(|s| has_dotted_token(&s.clean, "navigator", "sendBeacon"))
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-send-beacon",
            GfxLintSeverity::Error,
            "Network API 'navigator.sendBeacon' is forbidden in Solaris GFX; overlays must render offline deterministically.",
            "Remove navigator.sendBeacon() calls from GFX scripts.",
            None,
            None,
        );
    }
    if prepared_js_snippets
        .iter()
        .any(|s| has_navigation_api(&s.clean))
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-window-location",
            GfxLintSeverity::Error,
            "Navigation and URL APIs ('location', 'frames', 'document.URL', 'document.documentURI') are forbidden in Solaris GFX; overlays must render offline deterministically.",
            "Remove all location, frames, document.URL, and document.documentURI navigation or reads from GFX scripts.",
            None,
            None,
        );
    }
    if has_file_uri
        || prepared_js_snippets
            .iter()
            .any(|s| has_file_uri_in_js(&s.clean))
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-file-uri",
            GfxLintSeverity::Error,
            "Local 'file:' URI literals are forbidden in Solaris GFX; overlays must render offline without host filesystem access.",
            "Remove all file: URIs from HTML attributes and scripts; use inline data: URIs or inline SVG instead.",
            None,
            None,
        );
    }

    // Rule: no-webgl-threejs
    if prepared_js_snippets
        .iter()
        .any(|s| has_webgl_or_threejs(&s.clean, &s.masked))
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "no-webgl-threejs",
            GfxLintSeverity::Error,
            "WebGL and Three.js contexts are forbidden in Solaris GFX.",
            "WebGL and Three.js are disabled under headless Chromium --disable-gpu export. Use CSS 3D (perspective / preserve-3d), inline <svg>, or Canvas 2D (getContext('2d')).",
            None,
            None,
        );
    }

    // Scan GSAP calls & script-level state across all script snippets
    let mut all_gsap_calls: Vec<GsapCall> = Vec::new();
    let mut any_style_stroke_dashoffset = false;
    let mut any_infinite_repeat_line: Option<usize> = None;
    for snippet in &prepared_js_snippets {
        let (calls, has_sd, has_inf, inf_line) = scan_gsap_script(
            &snippet.clean,
            &snippet.masked,
            snippet.line,
            &snippet.line_index,
            &mut defined_css_vars,
        );
        all_gsap_calls.extend(calls);
        if has_sd {
            any_style_stroke_dashoffset = true;
        }
        if has_inf && any_infinite_repeat_line.is_none() {
            any_infinite_repeat_line = inf_line;
        }
    }

    // Also check CSS `stroke-dashoffset:` declarations for stroke-dashoffset attr conflict
    let any_css_stroke_dashoffset = css_rules
        .iter()
        .any(|r| r.decls.iter().any(|(p, _)| p == "stroke-dashoffset"))
        || tag_styles
            .iter()
            .any(|s| s.decls.iter().any(|(p, _)| p == "stroke-dashoffset"));

    // Rule: svg-stroke-dashoffset-attr-conflict
    if (any_style_stroke_dashoffset || any_css_stroke_dashoffset)
        && let Some(attr_call) = all_gsap_calls.iter().find(|c| {
            c.to_vars
                .attr_raw
                .as_deref()
                .is_some_and(gsap_attr_has_stroke_dashoffset)
                || c.from_vars
                    .as_ref()
                    .and_then(|v| v.attr_raw.as_deref())
                    .is_some_and(gsap_attr_has_stroke_dashoffset)
        })
    {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "svg-stroke-dashoffset-attr-conflict",
            GfxLintSeverity::Error,
            "Mixed SVG draw-on state: inline style.strokeDashoffset/CSS collides with GSAP attr: { 'stroke-dashoffset' }.",
            "Do not mix style.strokeDashoffset with GSAP attr: { 'stroke-dashoffset': ... }. Use style.strokeDashoffset + GSAP CSS { strokeDashoffset: 0 } exclusively.",
            Some(attr_call.target_raw.clone()),
            Some(attr_call.line),
        );
    }

    // Rule: gsap-infinite-repeat
    if let Some(inf_line) = any_infinite_repeat_line {
        let sev = if has_finite_data_duration {
            GfxLintSeverity::Warning
        } else {
            GfxLintSeverity::Error
        };
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "gsap-infinite-repeat",
            sev,
            "Infinite GSAP repeat (-1) creates an unbounded timeline.",
            "Replace 'repeat: -1' with a finite count (e.g. repeat: Math.max(0, Math.floor(totalDuration / cycleDuration) - 1)) so timeline duration stays bounded.",
            None,
            Some(inf_line),
        );
    }

    // Rule: css-tight-letter-spacing (< -0.025em / -0.025rem)
    let mut emitted_tight_ls = false;
    for rule in &css_rules {
        for (prop, val) in &rule.decls {
            if prop == "letter-spacing" && !emitted_tight_ls {
                let lower = val.trim().to_ascii_lowercase();
                let num_opt = lower
                    .strip_suffix("rem")
                    .or_else(|| lower.strip_suffix("em"))
                    .and_then(|s| parse_js_number(s.trim()));
                if let Some(n) = num_opt
                    && n < -0.025 - 1e-9
                {
                    emitted_tight_ls = true;
                    push_finding(
                        &mut errors,
                        &mut warnings,
                        &mut findings,
                        "css-tight-letter-spacing",
                        GfxLintSeverity::Warning,
                        &format!(
                            "Tight CSS letter-spacing '{val}' on '{}' is below -0.025em.",
                            rule.selector
                        ),
                        "Keep letter-spacing >= -0.025em (e.g. letter-spacing: -0.025em) to prevent glyph overlap and hairline seams.",
                        Some(rule.selector.clone()),
                        Some(rule.line),
                    );
                }
            }
        }
    }
    if !emitted_tight_ls {
        for ts in &tag_styles {
            for (prop, val) in &ts.decls {
                if prop == "letter-spacing" && !emitted_tight_ls {
                    let lower = val.trim().to_ascii_lowercase();
                    let num_opt = lower
                        .strip_suffix("rem")
                        .or_else(|| lower.strip_suffix("em"))
                        .and_then(|s| parse_js_number(s.trim()));
                    if let Some(n) = num_opt
                        && n < -0.025 - 1e-9
                    {
                        emitted_tight_ls = true;
                        push_finding(
                            &mut errors,
                            &mut warnings,
                            &mut findings,
                            "css-tight-letter-spacing",
                            GfxLintSeverity::Warning,
                            &format!("Tight inline CSS letter-spacing '{val}' is below -0.025em."),
                            "Keep letter-spacing >= -0.025em (e.g. letter-spacing: -0.025em) to prevent glyph overlap and hairline seams.",
                            None,
                            Some(ts.line),
                        );
                    }
                }
            }
        }
    }

    // Rule: undefined-css-var
    let mut seen_undefined_vars = HashSet::new();
    let mut undefined_vars: Vec<(String, usize)> = Vec::new();
    for (clean_css, css_line, css_lines) in &clean_style_blocks {
        check_undefined_css_vars_in_str(
            clean_css,
            *css_line,
            &defined_css_vars,
            &mut seen_undefined_vars,
            &mut undefined_vars,
            Some(css_lines),
        );
    }
    for (clean_inline, tag_line) in &clean_inline_styles {
        if clean_inline.contains("var(") {
            check_undefined_css_vars_in_str(
                clean_inline,
                *tag_line,
                &defined_css_vars,
                &mut seen_undefined_vars,
                &mut undefined_vars,
                None,
            );
        }
    }
    for snippet in &prepared_js_snippets {
        for (lit, lit_line) in extract_js_string_literals(&snippet.clean, &snippet.line_index) {
            check_undefined_css_vars_in_str(
                &lit,
                snippet.line + lit_line - 1,
                &defined_css_vars,
                &mut seen_undefined_vars,
                &mut undefined_vars,
                None,
            );
        }
    }
    for (var_name, var_line) in undefined_vars {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "undefined-css-var",
            GfxLintSeverity::Warning,
            &format!("CSS variable '{var_name}' is used without a definition or fallback."),
            &format!(
                "Define '{var_name}' in :root / inline styles (or use a Solaris token like var(--brand-accent)), or add a fallback such as var({var_name}, #F7F5EF)."
            ),
            Some(var_name),
            Some(var_line),
        );
    }

    // Indexed hidden targets and CSS property conflict matchers
    let word_count = selector_index.word_count;
    let mut hidden_opacity_zero_targets = HiddenTargetMatcher::new(word_count);
    let mut hidden_any_targets = HiddenTargetMatcher::new(word_count);
    let mut always_conflict_transforms = TargetMatcher::new(word_count);
    let mut scale_x0_transforms = TargetMatcher::new(word_count);
    let mut scale_y0_transforms = TargetMatcher::new(word_count);
    let mut scale_0_transforms = TargetMatcher::new(word_count);
    let mut multi_dasharray_targets = TargetMatcher::new(word_count);

    for rule in &css_rules {
        for (prop, val) in &rule.decls {
            if prop == "opacity" && css_value_is_exact_zero(val) {
                hidden_opacity_zero_targets.add_css_rule(rule, &mut selector_index);
                hidden_any_targets.add_css_rule(rule, &mut selector_index);
            } else if (prop == "visibility" && val.eq_ignore_ascii_case("hidden"))
                || (prop == "display" && val.eq_ignore_ascii_case("none"))
            {
                hidden_any_targets.add_css_rule(rule, &mut selector_index);
            } else if prop == "transform" && css_transform_has_translate_or_scale(val) {
                match classify_zero_scale_hide(val) {
                    ZeroScaleKind::Always => {
                        always_conflict_transforms.add_selector(&rule.selector, &mut selector_index)
                    }
                    ZeroScaleKind::ScaleX0 => {
                        scale_x0_transforms.add_selector(&rule.selector, &mut selector_index)
                    }
                    ZeroScaleKind::ScaleY0 => {
                        scale_y0_transforms.add_selector(&rule.selector, &mut selector_index)
                    }
                    ZeroScaleKind::Scale0 => {
                        scale_0_transforms.add_selector(&rule.selector, &mut selector_index)
                    }
                }
            } else if prop == "stroke-dasharray" && css_dasharray_is_multi_component(val) {
                multi_dasharray_targets.add_selector(&rule.selector, &mut selector_index);
            }
        }
    }
    for ts in &tag_styles {
        for (prop, val) in &ts.decls {
            if prop == "opacity" && css_value_is_exact_zero(val) {
                hidden_opacity_zero_targets.add_tag_idx(ts.tag_idx);
                hidden_any_targets.add_tag_idx(ts.tag_idx);
            } else if (prop == "visibility" && val.eq_ignore_ascii_case("hidden"))
                || (prop == "display" && val.eq_ignore_ascii_case("none"))
            {
                hidden_any_targets.add_tag_idx(ts.tag_idx);
            } else if prop == "transform" && css_transform_has_translate_or_scale(val) {
                match classify_zero_scale_hide(val) {
                    ZeroScaleKind::Always => always_conflict_transforms.add_tag_idx(ts.tag_idx),
                    ZeroScaleKind::ScaleX0 => scale_x0_transforms.add_tag_idx(ts.tag_idx),
                    ZeroScaleKind::ScaleY0 => scale_y0_transforms.add_tag_idx(ts.tag_idx),
                    ZeroScaleKind::Scale0 => scale_0_transforms.add_tag_idx(ts.tag_idx),
                }
            } else if prop == "stroke-dasharray" && css_dasharray_is_multi_component(val) {
                multi_dasharray_targets.add_tag_idx(ts.tag_idx);
            }
        }
    }
    // Standalone gsap.set(..., { opacity: 0 | autoAlpha: 0 | visibility: "hidden" | display: "none" })
    for call in &all_gsap_calls {
        if call.timeline_var.is_none() && call.method == GsapMethod::Set && !call.in_callback {
            let Some(targets) = &call.resolved_targets else {
                continue;
            };
            let sets_op_zero = call
                .to_vars
                .props
                .iter()
                .any(|(k, v)| (k == "opacity" || k == "autoAlpha") && is_zero_numeric(v));
            let sets_vis_none = call.to_vars.props.iter().any(|(k, v)| {
                (k == "visibility"
                    && unquote_js_str(v).is_some_and(|s| s.eq_ignore_ascii_case("hidden")))
                    || (k == "display"
                        && unquote_js_str(v).is_some_and(|s| s.eq_ignore_ascii_case("none")))
            });
            for t in targets {
                if sets_op_zero {
                    hidden_opacity_zero_targets.add_selector(t, &mut selector_index);
                    hidden_any_targets.add_selector(t, &mut selector_index);
                } else if sets_vis_none {
                    hidden_any_targets.add_selector(t, &mut selector_index);
                }
            }
        }
    }

    // Per-call GSAP checks
    let mut seen_css_transform_conflicts: HashSet<(String, usize)> = HashSet::new();
    let mut seen_drawon_conflicts: HashSet<(String, usize)> = HashSet::new();

    for call in &all_gsap_calls {
        let target_label = call
            .resolved_targets
            .as_ref()
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_else(|| call.target_raw.clone());

        // Rule: gsap-layout-reflow-tween (to / from / fromTo; skip set)
        if call.method != GsapMethod::Set {
            let mut reported_props = HashSet::new();
            for vars in [call.from_vars.as_ref(), Some(&call.to_vars)]
                .into_iter()
                .flatten()
            {
                for (k, _) in &vars.props {
                    let lower_k = k.to_ascii_lowercase();
                    if LAYOUT_REFLOW_PROPS.contains(&lower_k.as_str())
                        && reported_props.insert(k.clone())
                    {
                        push_finding(
                            &mut errors,
                            &mut warnings,
                            &mut findings,
                            "gsap-layout-reflow-tween",
                            GfxLintSeverity::Error,
                            &format!(
                                "GSAP tween animates layout-reflow property '{k}' on '{target_label}'."
                            ),
                            &format!(
                                "Replace layout-reflow property '{k}' on '{target_label}' with transforms (x/y for left/top, scaleX/scaleY/scale for width/height/fontSize, or static letter-spacing)."
                            ),
                            Some(target_label.clone()),
                            Some(call.line),
                        );
                    }
                }
            }
        }

        // Rule: gsap-blur-overshoot-ease (to / from / fromTo)
        if call.method != GsapMethod::Set {
            let has_blur_overshoot = [call.from_vars.as_ref(), Some(&call.to_vars)]
                .into_iter()
                .flatten()
                .any(|v| {
                    v.filter
                        .as_deref()
                        .is_some_and(|f| f.to_ascii_lowercase().contains("blur("))
                        && v.ease.as_deref().is_some_and(ease_is_back_or_elastic)
                });
            if has_blur_overshoot {
                push_finding(
                    &mut errors,
                    &mut warnings,
                    &mut findings,
                    "gsap-blur-overshoot-ease",
                    GfxLintSeverity::Error,
                    &format!(
                        "GSAP tween on '{target_label}' combines filter: blur(...) with a 'back' or 'elastic' ease."
                    ),
                    "Never tween filter: blur(...) with a 'back' or 'elastic' ease. Put 'back'/'elastic' on transforms only and tween filter/opacity with 'power2.out' or 'expo.out'.",
                    Some(target_label.clone()),
                    Some(call.line),
                );
            }
        }

        // Rule: gsap-from-opacity-noop
        if call.method == GsapMethod::From {
            let from_op_zero = call
                .to_vars
                .props
                .iter()
                .any(|(k, v)| (k == "opacity" || k == "autoAlpha") && is_zero_numeric(v));
            if from_op_zero
                && let Some(targets) = &call.resolved_targets
                && targets
                    .iter()
                    .any(|t| hidden_opacity_zero_targets.matches(t, &mut selector_index))
            {
                push_finding(
                    &mut errors,
                    &mut warnings,
                    &mut findings,
                    "gsap-from-opacity-noop",
                    GfxLintSeverity::Error,
                    &format!(
                        "gsap.from(..., {{ opacity: 0 }}) on '{target_label}' is a no-op because the target already starts at opacity: 0."
                    ),
                    &format!(
                        "Remove 'opacity: 0' from CSS/standalone gsap.set on '{target_label}', or use tl.fromTo('{target_label}', {{ opacity: 0 }}, {{ opacity: 1, ... }})."
                    ),
                    Some(target_label.clone()),
                    Some(call.line),
                );
            }
        }

        // Rule: gsap-cold-seek-hidden-fromto
        if call.method == GsapMethod::FromTo
            && let Some(from_v) = &call.from_vars
        {
            let from_visible = from_v
                .props
                .iter()
                .any(|(k, v)| (k == "opacity" || k == "autoAlpha") && is_positive_numeric(v));
            let to_has_visibility = call
                .to_vars
                .props
                .iter()
                .any(|(k, _)| k == "opacity" || k == "autoAlpha");
            if from_visible
                && !to_has_visibility
                && let Some(targets) = &call.resolved_targets
                && targets
                    .iter()
                    .any(|t| hidden_any_targets.matches(t, &mut selector_index))
            {
                push_finding(
                    &mut errors,
                    &mut warnings,
                    &mut findings,
                    "gsap-cold-seek-hidden-fromto",
                    GfxLintSeverity::Error,
                    &format!(
                        "Hidden target '{target_label}' uses fromTo() with visible start opacity but omits opacity/autoAlpha in destination vars."
                    ),
                    &format!(
                        "Add 'opacity: 1' (or 'autoAlpha: 1') to the destination vars of tl.fromTo('{target_label}', ...) so every seek path establishes the visible end state."
                    ),
                    Some(target_label.clone()),
                    Some(call.line),
                );
            }
        }

        // Rule: gsap-css-transform-conflict (to / set only; exempt from / fromTo)
        if matches!(call.method, GsapMethod::To | GsapMethod::Set) {
            let mut has_x = false;
            let mut has_y = false;
            let mut has_s = false;
            let mut has_xy_move = false;
            for p in &call.to_vars.anim_props {
                match p.as_str() {
                    "scaleX" => has_x = true,
                    "scaleY" => has_y = true,
                    "scale" => has_s = true,
                    "x" | "y" | "xPercent" | "yPercent" => has_xy_move = true,
                    _ => {}
                }
            }
            if (has_x || has_y || has_s || has_xy_move)
                && let Some(targets) = &call.resolved_targets
            {
                let exempt_scale_x0 = !has_xy_move && has_x && !has_y && !has_s;
                let exempt_scale_y0 = !has_xy_move && has_y && !has_x && !has_s;
                let exempt_scale_0 = !has_xy_move && has_s && !has_x && !has_y;
                for t in targets {
                    let css_conflict = always_conflict_transforms.matches(t, &mut selector_index)
                        || (!exempt_scale_x0
                            && scale_x0_transforms.matches(t, &mut selector_index))
                        || (!exempt_scale_y0
                            && scale_y0_transforms.matches(t, &mut selector_index))
                        || (!exempt_scale_0 && scale_0_transforms.matches(t, &mut selector_index));

                    if css_conflict && seen_css_transform_conflicts.insert((t.clone(), call.line)) {
                        push_finding(
                            &mut errors,
                            &mut warnings,
                            &mut findings,
                            "gsap-css-transform-conflict",
                            GfxLintSeverity::Error,
                            &format!(
                                "CSS 'transform' on '{t}' conflicts with GSAP {} transform tween.",
                                match call.method {
                                    GsapMethod::To => "to()",
                                    GsapMethod::Set => "set()",
                                    _ => "tween",
                                }
                            ),
                            &format!(
                                "Remove CSS 'transform' from '{t}' and set initial transform values in tl.fromTo('{t}', {{ ... }}, {{ ... }}) so GSAP owns the full transform state."
                            ),
                            Some(t.clone()),
                            Some(call.line),
                        );
                    }
                }
            }
        }

        // Rule: svg-drawon-css-dasharray-conflict
        let writes_single_dasharray = [call.from_vars.as_ref(), Some(&call.to_vars)]
            .into_iter()
            .flatten()
            .any(|v| {
                v.props.iter().any(|(k, val)| {
                    (k == "strokeDasharray" || k == "stroke-dasharray")
                        && gsap_dasharray_is_single_component(val)
                })
            });
        if writes_single_dasharray && let Some(targets) = &call.resolved_targets {
            for t in targets {
                let has_multi_css = multi_dasharray_targets.matches(t, &mut selector_index);
                if has_multi_css && seen_drawon_conflicts.insert((t.clone(), call.line)) {
                    push_finding(
                        &mut errors,
                        &mut warnings,
                        &mut findings,
                        "svg-drawon-css-dasharray-conflict",
                        GfxLintSeverity::Error,
                        &format!(
                            "Multi-component CSS 'stroke-dasharray' on '{t}' conflicts with GSAP single-value strokeDasharray."
                        ),
                        &format!(
                            "Remove multi-component CSS 'stroke-dasharray' from '{t}' when animating draw-on, or set a two-component value in GSAP (e.g. strokeDasharray: `${{len}} ${{len}}`)."
                        ),
                        Some(t.clone()),
                        Some(call.line),
                    );
                }
            }
        }

        // Rule: gsap-relative-second-writer (repeatRefresh + relative value)
        if call.to_vars.repeat_refresh {
            let rel_props: Vec<String> = call
                .to_vars
                .props
                .iter()
                .filter(|(k, v)| !GSAP_CONFIG_KEYS.contains(&k.as_str()) && is_relative_gsap_val(v))
                .map(|(k, _)| k.clone())
                .collect();
            if !rel_props.is_empty() {
                let props_str = rel_props.join(", ");
                push_finding(
                    &mut errors,
                    &mut warnings,
                    &mut findings,
                    "gsap-relative-second-writer",
                    GfxLintSeverity::Error,
                    &format!(
                        "repeatRefresh: true with relative property ({props_str}) on '{target_label}' drifts across repeats/seeks."
                    ),
                    &format!(
                        "Use explicit absolute endpoints (e.g. tl.fromTo()) or separate tweens sequentially on '{target_label}' ({props_str}) so cold-seek workers resolve identically."
                    ),
                    Some(target_label.clone()),
                    Some(call.line),
                );
            }
        }
    }

    // Timeline-wide checks: gsap-missing-immediate-render, gsap-overlapping-tweens, gsap-relative-second-writer
    let mut tl_groups: HashMap<String, Vec<&GsapCall>> = HashMap::new();
    for call in &all_gsap_calls {
        if let Some(tl_name) = &call.timeline_var {
            tl_groups.entry(tl_name.clone()).or_default().push(call);
        }
    }

    for tl_calls in tl_groups.values() {
        // 1) gsap-missing-immediate-render (single forward pass with per-property trackers)
        let mut flagged_imm_lines: HashSet<(usize, String)> = HashSet::new();
        let mut earlier_set_by_prop: HashMap<&str, TargetMatcher> = HashMap::new();
        let mut earlier_from_by_prop: HashMap<&str, TargetMatcher> = HashMap::new();
        let mut earlier_writers_by_prop: HashMap<&str, WriterMinStartTracker> = HashMap::new();

        for call in tl_calls {
            if matches!(call.method, GsapMethod::From | GsapMethod::FromTo)
                && call.to_vars.immediate_render != Some(false)
                && let Some(targets) = &call.resolved_targets
            {
                if call.in_loop {
                    let first_t = targets[0].clone();
                    if flagged_imm_lines.insert((call.line, first_t.clone())) {
                        push_finding(
                            &mut errors,
                            &mut warnings,
                            &mut findings,
                            "gsap-missing-immediate-render",
                            GfxLintSeverity::Warning,
                            &format!(
                                "Loop from()/fromTo() on '{first_t}' omits immediateRender: false and will pre-apply its start state at t=0."
                            ),
                            "Add immediateRender: false to exit, repeated, or post-entrance from()/fromTo() tweens (or use tl.to() for exits) so GSAP does not apply their start state at t=0.",
                            Some(first_t),
                            Some(call.line),
                        );
                    }
                } else {
                    let call_props: &[String] = call
                        .from_vars
                        .as_ref()
                        .map(|fv| fv.anim_props.as_slice())
                        .unwrap_or(call.to_vars.anim_props.as_slice());

                    for t in targets {
                        let mut has_earlier_set_baseline = false;
                        let mut same_from_group_earlier = false;
                        let mut post_entrance_after_writer = false;

                        for p in call_props {
                            let p_str = p.as_str();
                            if !has_earlier_set_baseline
                                && earlier_set_by_prop
                                    .get(p_str)
                                    .is_some_and(|m| m.matches(t, &mut selector_index))
                            {
                                has_earlier_set_baseline = true;
                            }
                            if !same_from_group_earlier
                                && earlier_from_by_prop
                                    .get(p_str)
                                    .is_some_and(|m| m.matches(t, &mut selector_index))
                            {
                                same_from_group_earlier = true;
                            }
                            if !post_entrance_after_writer
                                && let Some(cs) = call.start_sec
                                && earlier_writers_by_prop.get(p_str).is_some_and(|tr| {
                                    tr.has_earlier_writer(t, cs, &mut selector_index)
                                })
                            {
                                post_entrance_after_writer = true;
                            }
                        }

                        if (same_from_group_earlier && !has_earlier_set_baseline)
                            || post_entrance_after_writer
                        {
                            if flagged_imm_lines.insert((call.line, t.clone())) {
                                push_finding(
                                    &mut errors,
                                    &mut warnings,
                                    &mut findings,
                                    "gsap-missing-immediate-render",
                                    GfxLintSeverity::Warning,
                                    &format!(
                                        "Repeated or post-entrance from()/fromTo() on '{t}' omits immediateRender: false and overwrites initial state at t=0."
                                    ),
                                    "Add immediateRender: false to exit, repeated, or post-entrance from()/fromTo() tweens (or use tl.to() for exits) so GSAP does not apply their start state at t=0.",
                                    Some(t.clone()),
                                    Some(call.line),
                                );
                            }
                            break;
                        }
                    }
                }
            }

            // Record call into forward-pass trackers for subsequent calls
            if let Some(targets) = &call.resolved_targets {
                if call.method == GsapMethod::Set {
                    for p in &call.to_vars.anim_props {
                        let matcher = earlier_set_by_prop
                            .entry(p.as_str())
                            .or_insert_with(|| TargetMatcher::new(word_count));
                        for pt in targets {
                            matcher.add_selector(pt, &mut selector_index);
                        }
                    }
                } else {
                    if matches!(call.method, GsapMethod::From | GsapMethod::FromTo) {
                        let from_props: &[String] = call
                            .from_vars
                            .as_ref()
                            .map(|fv| fv.anim_props.as_slice())
                            .unwrap_or(call.to_vars.anim_props.as_slice());
                        for p in from_props {
                            let matcher = earlier_from_by_prop
                                .entry(p.as_str())
                                .or_insert_with(|| TargetMatcher::new(word_count));
                            for pt in targets {
                                matcher.add_selector(pt, &mut selector_index);
                            }
                        }
                    }
                    if let Some(ps) = call.start_sec {
                        for p in &call.to_vars.anim_props {
                            let tracker = earlier_writers_by_prop
                                .entry(p.as_str())
                                .or_insert_with(|| WriterMinStartTracker::new(word_count));
                            for pt in targets {
                                tracker.add(pt, ps, &mut selector_index);
                            }
                        }
                    }
                }
            }
        }

        // 2) gsap-overlapping-tweens (property-bucketed start_sec sweep)
        let mut overlap_buckets: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, c) in tl_calls.iter().enumerate() {
            if c.to_vars.overwrite_auto
                || c.start_sec.is_none()
                || c.end_sec.is_none()
                || c.resolved_targets.is_none()
            {
                continue;
            }
            let mut seen_props: HashSet<&str> = HashSet::new();
            for p in &c.to_vars.anim_props {
                if seen_props.insert(p.as_str()) {
                    overlap_buckets.entry(p.as_str()).or_default().push(i);
                }
            }
        }

        let mut candidate_pair_set: HashSet<(usize, usize)> = HashSet::new();
        let mut candidate_pairs: Vec<(usize, usize)> = Vec::new();
        for mut bucket in overlap_buckets.into_values() {
            if bucket.len() < 2 {
                continue;
            }
            bucket.sort_by(|&ia, &ib| {
                let sa = tl_calls[ia].start_sec.unwrap_or(0.0);
                let sb = tl_calls[ib].start_sec.unwrap_or(0.0);
                sa.total_cmp(&sb).then_with(|| ia.cmp(&ib))
            });
            for p in 0..bucket.len() {
                let idx_x = bucket[p];
                let x = tl_calls[idx_x];
                let x_start = x.start_sec.unwrap();
                let x_end = x.end_sec.unwrap();
                let max_start = x_start.max(x_end) + 0.001;
                for &idx_y in &bucket[p + 1..] {
                    let y = tl_calls[idx_y];
                    let y_start = y.start_sec.unwrap();
                    if y_start > max_start {
                        break;
                    }
                    let y_end = y.end_sec.unwrap();
                    let overlaps = match (x.method == GsapMethod::Set, y.method == GsapMethod::Set)
                    {
                        (false, false) => x_end.min(y_end) - x_start.max(y_start) > 0.001,
                        (true, false) => x_start > y_start + 0.001 && x_start < y_end - 0.001,
                        (false, true) => y_start > x_start + 0.001 && y_start < x_end - 0.001,
                        (true, true) => (x_start - y_start).abs() <= 0.001,
                    };
                    if !overlaps {
                        continue;
                    }
                    let pair = if idx_x < idx_y {
                        (idx_x, idx_y)
                    } else {
                        (idx_y, idx_x)
                    };
                    if candidate_pair_set.insert(pair) {
                        candidate_pairs.push(pair);
                    }
                }
            }
        }

        candidate_pairs.sort_unstable();
        let mut seen_overlaps: HashSet<(usize, usize, String)> = HashSet::new();
        for (i, j) in candidate_pairs {
            let a = tl_calls[i];
            let b = tl_calls[j];
            let shared_props: Vec<String> = a
                .to_vars
                .anim_props
                .iter()
                .filter(|p| b.to_vars.anim_props.contains(*p))
                .cloned()
                .collect();
            if shared_props.is_empty() {
                continue;
            }
            let a_targets = a.resolved_targets.as_ref().unwrap();
            let b_targets = b.resolved_targets.as_ref().unwrap();
            for ta in a_targets {
                if b_targets
                    .iter()
                    .any(|tb| selector_index.selectors_overlap(ta, tb))
                    && seen_overlaps.insert((a.line, b.line, ta.clone()))
                {
                    let props_str = shared_props.join(", ");
                    push_finding(
                        &mut errors,
                        &mut warnings,
                        &mut findings,
                        "gsap-overlapping-tweens",
                        GfxLintSeverity::Warning,
                        &format!("Overlapping GSAP tweens on '{ta}' both animate '{props_str}'."),
                        &format!(
                            "Separate overlapping tweens on '{ta}' ({props_str}) sequentially, shorten the earlier tween, or add overwrite: \"auto\"."
                        ),
                        Some(ta.clone()),
                        Some(b.line),
                    );
                    break;
                }
            }
        }

        // 3) gsap-relative-second-writer (lazy property-bucketed start_sec lookup)
        type RelPropBuckets<'a> = HashMap<&'a str, (Vec<usize>, Vec<f64>)>;
        let mut rel_prop_buckets: Option<RelPropBuckets<'_>> = None;
        for (idx, call) in tl_calls.iter().enumerate() {
            if !matches!(call.method, GsapMethod::To | GsapMethod::Set)
                || call.to_vars.overwrite_auto
            {
                continue;
            }
            let Some(ws) = call.start_sec else {
                continue;
            };
            let Some(targets) = &call.resolved_targets else {
                continue;
            };
            let rel_props: Vec<String> = call
                .to_vars
                .props
                .iter()
                .filter(|(k, v)| !GSAP_CONFIG_KEYS.contains(&k.as_str()) && is_relative_gsap_val(v))
                .map(|(k, _)| k.clone())
                .collect();
            if rel_props.is_empty() {
                continue;
            }

            let buckets = rel_prop_buckets.get_or_insert_with(|| {
                let mut map: HashMap<&str, (Vec<usize>, Vec<f64>)> = HashMap::new();
                for (oi, other) in tl_calls.iter().enumerate() {
                    if other.start_sec.is_none()
                        || other.end_sec.is_none()
                        || other.resolved_targets.is_none()
                    {
                        continue;
                    }
                    let mut seen_props: HashSet<&str> = HashSet::new();
                    for p in &other.to_vars.anim_props {
                        if seen_props.insert(p.as_str()) {
                            map.entry(p.as_str()).or_default().0.push(oi);
                        }
                    }
                }
                for (indices, prefix_max_end) in map.values_mut() {
                    indices.sort_by(|&ia, &ib| {
                        let sa = tl_calls[ia].start_sec.unwrap_or(0.0);
                        let sb = tl_calls[ib].start_sec.unwrap_or(0.0);
                        sa.total_cmp(&sb).then_with(|| ia.cmp(&ib))
                    });
                    let mut max_end = f64::NEG_INFINITY;
                    prefix_max_end.reserve(indices.len());
                    for &oi in indices.iter() {
                        let e = tl_calls[oi].end_sec.unwrap();
                        if e > max_end {
                            max_end = e;
                        }
                        prefix_max_end.push(max_end);
                    }
                }
                map
            });

            for t in targets {
                if t.contains('>') || t.contains('+') || t.contains('~') || t.contains(' ') {
                    continue;
                }
                let active_shared: Vec<String> = rel_props
                    .iter()
                    .filter(|prop| {
                        let Some((indices, prefix_max_end)) = buckets.get(prop.as_str()) else {
                            return false;
                        };
                        let upper = indices
                            .partition_point(|&oi| tl_calls[oi].start_sec.unwrap() <= ws + 1e-6);
                        for k in (0..upper).rev() {
                            if prefix_max_end[k] <= ws + 1e-6 {
                                break;
                            }
                            let oi = indices[k];
                            if oi == idx {
                                continue;
                            }
                            let other = tl_calls[oi];
                            if other.end_sec.unwrap() > ws + 1e-6
                                && other
                                    .resolved_targets
                                    .as_ref()
                                    .unwrap()
                                    .iter()
                                    .any(|ot| selector_index.selectors_overlap(ot, t))
                            {
                                return true;
                            }
                        }
                        false
                    })
                    .cloned()
                    .collect();
                if !active_shared.is_empty() {
                    let props_str = active_shared.join(", ");
                    push_finding(
                        &mut errors,
                        &mut warnings,
                        &mut findings,
                        "gsap-relative-second-writer",
                        GfxLintSeverity::Error,
                        &format!(
                            "Relative GSAP writer ({props_str}) on '{t}' overlaps an active tween in the same timeline."
                        ),
                        &format!(
                            "Use explicit absolute endpoints (e.g. tl.fromTo()) or separate tweens sequentially on '{t}' ({props_str}) so cold-seek workers resolve identically."
                        ),
                        Some(t.clone()),
                        Some(call.line),
                    );
                    break;
                }
            }
        }
    }

    if !html.contains("data-start") || !html.contains("data-duration") {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "missing-timing-attrs",
            GfxLintSeverity::Warning,
            "Root element should include data-start and data-duration attributes for deterministic seeking.",
            "Add data-start=\"0\" and data-duration=\"<seconds>\" to the root .clip element.",
            None,
            None,
        );
    }
    if !html.contains("--brand-") {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "missing-brand-tokens",
            GfxLintSeverity::Warning,
            "Consider using Brand Playbook CSS variables (e.g. var(--brand-accent), var(--brand-ink)).",
            "Reference Brand Playbook CSS variables such as var(--brand-ink), var(--brand-accent), and var(--brand-font-display).",
            None,
            None,
        );
    }

    let svg_tag_count = scanned.tags.iter().filter(|t| t.name == "svg").count();
    let has_svg_tag = svg_tag_count > 0;
    let descendant_svg_trap = svg_tag_count >= 2 && has_descendant_svg_abs;
    if descendant_svg_trap {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "descendant-svg-absolute",
            GfxLintSeverity::Warning,
            "Descendant CSS selector targeting 'svg' with position:absolute/fixed can capture nested icon <svg> elements; use a direct-child selector (e.g. '.funnel > svg') or an explicit class on the background <svg>.",
            "Replace the descendant selector (e.g. '.parent svg') with a direct-child selector ('.parent > svg') or an explicit class on the background <svg>.",
            None,
            None,
        );
    }
    let js_rotates_without_origin = has_svg_tag
        && prepared_js_snippets.iter().any(|s| {
            has_word_token(&s.masked, "rotation")
                && !s.masked.contains("svgOrigin")
                && !s.masked.contains("transformOrigin")
        });
    if js_rotates_without_origin {
        push_finding(
            &mut errors,
            &mut warnings,
            &mut findings,
            "svg-rotation-origin",
            GfxLintSeverity::Warning,
            "SVG rotation animation without svgOrigin or transformOrigin may orbit off-center; set svgOrigin: \"<cx> <cy>\" matching the viewBox center.",
            "Add svgOrigin: \"<cx> <cy>\" (matching half the SVG viewBox width and height) or transformOrigin: \"center\" to the rotation tween.",
            None,
            None,
        );
    }

    GfxLintReport {
        valid: errors.is_empty(),
        errors,
        warnings,
        findings,
        descendant_svg_trap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct ParityCase {
        name: String,
        html: String,
        expected_valid: bool,
        expected_error_codes: Vec<String>,
        expected_warning_codes: Vec<String>,
    }

    #[test]
    fn passes_shared_lint_parity_cases_and_surfaces_fix_hints() {
        let raw = include_str!("lint_parity_cases.json");
        let cases: Vec<ParityCase> =
            serde_json::from_str(raw).expect("parse lint_parity_cases.json");
        assert!(
            cases.len() >= 25,
            "expected comprehensive parity suite, found {} cases",
            cases.len()
        );

        for case in cases {
            let report = lint_gfx_html(&case.html);
            assert_eq!(
                report.valid, case.expected_valid,
                "case '{}' valid mismatch: errors={:?}, warnings={:?}",
                case.name, report.errors, report.warnings
            );

            let mut actual_err_codes: Vec<String> = report
                .findings
                .iter()
                .filter(|f| f.severity == GfxLintSeverity::Error)
                .map(|f| f.code.clone())
                .collect();
            actual_err_codes.sort();
            actual_err_codes.dedup();

            let mut expected_err_codes = case.expected_error_codes.clone();
            expected_err_codes.sort();
            expected_err_codes.dedup();
            assert_eq!(
                actual_err_codes, expected_err_codes,
                "case '{}' error codes mismatch: findings={:?}",
                case.name, report.findings
            );

            let mut actual_warn_codes: Vec<String> = report
                .findings
                .iter()
                .filter(|f| f.severity == GfxLintSeverity::Warning)
                .map(|f| f.code.clone())
                .collect();
            actual_warn_codes.sort();
            actual_warn_codes.dedup();

            let mut expected_warn_codes = case.expected_warning_codes.clone();
            expected_warn_codes.sort();
            expected_warn_codes.dedup();
            assert_eq!(
                actual_warn_codes, expected_warn_codes,
                "case '{}' warning codes mismatch: findings={:?}",
                case.name, report.findings
            );

            for msg in report.errors.iter().chain(report.warnings.iter()) {
                assert!(
                    msg.contains("Fix: "),
                    "case '{}' missing actionable Fix: hint in '{msg}'",
                    case.name
                );
            }
            for f in &report.findings {
                assert!(
                    !f.fix_hint.trim().is_empty(),
                    "case '{}' finding {} has empty fix_hint",
                    case.name,
                    f.code
                );
                assert!(
                    f.message.contains("Fix: "),
                    "case '{}' finding {} message missing Fix: '{}'",
                    case.name,
                    f.code,
                    f.message
                );
            }
        }
    }

    #[test]
    fn warns_on_descendant_svg_absolute_trap_and_allows_direct_child_selector() {
        let trapped = r##"<style>.funnel svg { position: absolute; inset: 0; width: 100%; height: 100%; }</style><div class="clip funnel" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 100 100"></svg><div class="ic"><svg viewBox="0 0 24 24"></svg></div></div>"##;
        let rep = lint_gfx_html(trapped);
        assert!(rep.valid);
        assert!(rep.descendant_svg_trap);
        assert!(
            rep.warnings
                .iter()
                .any(|w| w.contains("Descendant CSS selector") && w.contains("Fix: ")),
            "expected descendant svg warning with Fix:, got: {:?}",
            rep.warnings
        );

        let bare_svg = r##"<style>svg { position: absolute; top: 0; }</style><div class="clip" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 100 100"></svg><svg viewBox="0 0 24 24"></svg></div>"##;
        let rep_bare = lint_gfx_html(bare_svg);
        assert!(rep_bare.descendant_svg_trap);

        let media_important = r##"<style>@media (min-width: 1px) { .funnel svg { position: absolute !important; inset: 0; } } .other { color: #fff; }</style><div class="clip funnel" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 100 100"></svg><div class="ic"><svg viewBox="0 0 24 24"></svg></div></div>"##;
        let rep_media = lint_gfx_html(media_important);
        assert!(rep_media.descendant_svg_trap);

        let small_icon = r##"<style>.badge svg { position: absolute; width: 14px; height: 14px; }</style><div class="clip" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 100 100"></svg><div class="badge"><svg viewBox="0 0 24 24"></svg></div></div>"##;
        let rep_small = lint_gfx_html(small_icon);
        assert!(!rep_small.descendant_svg_trap);
        assert!(
            rep_small.warnings.is_empty(),
            "got: {:?}",
            rep_small.warnings
        );

        let scoped = r##"<style>.funnel > svg { position: absolute; inset: 0; width: 100%; height: 100%; }</style><div class="clip funnel" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 100 100"></svg><div class="ic"><svg viewBox="0 0 24 24"></svg></div></div>"##;
        let rep_ok = lint_gfx_html(scoped);
        assert!(rep_ok.valid);
        assert!(!rep_ok.descendant_svg_trap);
        assert!(rep_ok.warnings.is_empty(), "got: {:?}", rep_ok.warnings);
        assert!(
            rep.findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Warning
                    && f.code == "descendant-svg-absolute")
        );
        assert!(
            rep_bare
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Warning
                    && f.code == "descendant-svg-absolute")
        );
        assert!(
            rep_media
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Warning
                    && f.code == "descendant-svg-absolute")
        );
    }

    #[test]
    fn warns_on_svg_rotation_without_origin_and_accepts_svg_origin() {
        let missing_origin = r##"<div class="clip" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 540 540"><g id="globe"></g></svg><script>gsap.to("#globe", { rotation: 360, duration: 4 });</script></div>"##;
        let rep = lint_gfx_html(missing_origin);
        assert!(rep.valid);
        assert!(
            rep.warnings
                .iter()
                .any(|w| w.contains("svgOrigin") && w.contains("Fix: ")),
            "expected svgOrigin warning with Fix:, got: {:?}",
            rep.warnings
        );

        let with_origin = r##"<div class="clip" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 540 540"><g id="globe"></g></svg><script>gsap.to("#globe", { rotation: 360, svgOrigin: "270 270", duration: 4 });</script></div>"##;
        let rep_ok = lint_gfx_html(with_origin);
        assert!(rep_ok.valid);
        assert!(rep_ok.warnings.is_empty());
    }

    #[test]
    fn accepts_clean_brand_gfx_and_inline_style_and_data_uri_img() {
        let clean = r#"<style>@keyframes fade { from { opacity: 0; } to { opacity: 1; } } .bg { background: url("data:image/png;base64,iVBORw0KGgo="); fill: url(#grad); }</style><div class="clip" data-start="0" data-duration="2.5" style="color:var(--brand-ink);"><img src="data:image/png;base64,iVBORw0KGgo=" srcset="data:image/png;base64,iVBORw0KGgo= 1x" /><svg><image href="data:image/png;base64,iVBORw0KGgo=" /></svg><script>window.__solarisOnSeek = (t) => t;</script></div>"#;
        let ok = lint_gfx_html(clean);
        assert!(ok.valid, "expected valid, got errors: {:?}", ok.errors);
        assert!(ok.warnings.is_empty());
    }

    #[test]
    fn ignores_api_words_in_plain_html_text_and_comments() {
        let prose = r#"<!-- fetch('https://example.com') Date.now() --><div class="clip" data-start="0" data-duration="3.0" style="color:var(--brand-ink);">Learn fetch() and Date.now() vs new Date() and WebSocket in 60s!</div>"#;
        let ok = lint_gfx_html(prose);
        assert!(ok.valid, "expected valid, got errors: {:?}", ok.errors);
    }

    #[test]
    fn rejects_external_scripts_resources_timers_and_network_apis() {
        let bad = r#"<script src="https://cdn.example.com/a.js"></script><img src="https://evil.test/x.png"><script>Date.now (); performance.now(); Math.random(); setTimeout(() => {}, 10); setInterval(() => {}, 10); requestAnimationFrame(() => {}); fetch('https://a.b'); new XMLHttpRequest(); import('https://a.b/m.js');</script>"#;
        let fail = lint_gfx_html(bad);
        assert!(!fail.valid);
        assert_eq!(fail.errors.len(), 11);
    }

    #[test]
    fn rejects_new_date_dollar_bypass_inline_handlers_and_extra_network_apis() {
        let bad_script = r#"<div data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>const d = new Date(); $fetch('https://x'); new WebSocket('wss://x'); new EventSource('/e'); navigator.sendBeacon('/b'); window.location.href = 'https://x';</script></div>"#;
        let fail = lint_gfx_html(bad_script);
        assert!(!fail.valid);
        assert_eq!(fail.errors.len(), 6, "errors: {:?}", fail.errors);

        let inline_handler = r#"<div data-start="0" data-duration="2" style="color:var(--brand-ink)" onclick="fetch('https://evil.test')">Click</div>"#;
        assert!(!lint_gfx_html(inline_handler).valid);

        let migrated_js = r#"<div data-start="0" data-duration="2" style="color:var(--brand-ink)" onclick="window.location = 'https://evil.test'"><script>const d = new Date(); const ws = new WebSocket("wss://evil.test"); const es = new EventSource("/sse"); navigator.sendBeacon("/log");</script></div>"#;
        let migrated_rep = lint_gfx_html(migrated_js);
        let migrated_codes: HashSet<&str> = migrated_rep
            .findings
            .iter()
            .filter(|f| f.severity == GfxLintSeverity::Error)
            .map(|f| f.code.as_str())
            .collect();
        for expected in [
            "no-new-date",
            "no-websocket",
            "no-event-source",
            "no-send-beacon",
            "no-window-location",
        ] {
            assert!(
                migrated_codes.contains(expected),
                "expected error code {expected}, got {:?}",
                migrated_codes
            );
        }

        let dollar_fetch = lint_gfx_html(
            r#"<div data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>const $fetch = (x) => x; $fetch(1);</script></div>"#,
        );
        assert!(
            dollar_fetch
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-fetch")
        );

        for snippet in [
            "location.href = 'https://evil.test';",
            "const q = location.search;",
            "document.location = 'https://evil.test';",
            "const u = document.URL;",
            "const u2 = document.documentURI;",
            "self.location.assign('https://evil.test');",
            "globalThis.location.replace('https://evil.test');",
        ] {
            let html = format!(
                r#"<div data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>{snippet}</script></div>"#
            );
            let rep = lint_gfx_html(&html);
            assert!(
                !rep.valid && rep.findings.iter().any(|f| f.code == "no-window-location"),
                "expected no-window-location for snippet: {snippet}, got {:?}",
                rep.errors
            );
        }
    }

    #[test]
    fn rejects_css_import_external_urls_srcset_media_tags_svg_image_and_meta_refresh() {
        let css_import = r#"<style>@import url("https://fonts.googleapis.com/css2?family=Inter");</style><div data-start="0" data-duration="1" style="color:var(--brand-ink)">Hi</div>"#;
        let css_import_rep = lint_gfx_html(css_import);
        assert!(!css_import_rep.valid);
        assert!(
            css_import_rep
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-css-import")
        );

        let inline_style_url = r#"<div data-start="0" data-duration="1" style="color:var(--brand-ink);background:url(https://evil.test/bg.png)">Hi</div>"#;
        let inline_style_rep = lint_gfx_html(inline_style_url);
        assert!(!inline_style_rep.valid);
        assert!(
            inline_style_rep
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-external-css-url")
        );

        let css_file_scheme = r#"<style>.a { background: url("file:///etc/passwd"); }</style><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>"#;
        let css_file_rep = lint_gfx_html(css_file_scheme);
        assert!(!css_file_rep.valid);
        assert!(
            css_file_rep
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-external-css-url")
        );

        let srcset_bad = r#"<div data-start="0" data-duration="1" style="color:var(--brand-ink)"><img srcset="data:image/png;base64,AAA 1x, https://evil.test/hi.png 2x" /></div>"#;
        let srcset_rep = lint_gfx_html(srcset_bad);
        assert!(!srcset_rep.valid);
        assert!(
            srcset_rep
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-external-resource")
        );

        let meta_refresh = lint_gfx_html(
            r#"<meta http-equiv="refresh" content="0;url=https://evil.test" /><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>"#,
        );
        assert!(
            meta_refresh
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-meta-refresh")
        );

        let video_tag = lint_gfx_html(
            r#"<video src="https://evil.test/v.mp4"></video><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>"#,
        );
        assert!(
            video_tag
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-embedded-media")
        );

        let svg_external_image = lint_gfx_html(
            r#"<svg><image xlink:href="https://evil.test/img.png" /></svg><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>"#,
        );
        assert!(
            svg_external_image
                .findings
                .iter()
                .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-external-resource")
        );

        for tag in [
            r#"<video src="a.mp4"></video>"#,
            r#"<audio src="a.mp3"></audio>"#,
            r#"<source src="a.mp4" />"#,
            r#"<object data="a.swf"></object>"#,
            r#"<embed src="a.swf" />"#,
            r#"<svg><image href="https://evil.test/a.png" /></svg>"#,
            r#"<svg><image xlink:href="https://evil.test/a.png" /></svg>"#,
            r#"<meta http-equiv="refresh" content="0;url=https://evil.test" />"#,
            r#"<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Inter" />"#,
            r#"<iframe src="https://evil.example/frame"></iframe>"#,
        ] {
            let html = format!(
                r#"{tag}<div data-start="0" data-duration="1" style="color:var(--brand-ink)">Hi</div>"#
            );
            assert!(
                !lint_gfx_html(&html).valid,
                "expected lint error for tag: {tag}"
            );
        }
    }

    #[test]
    fn serializes_structured_findings_only_when_present_and_accepts_starter_asset_patterns() {
        let clean = r#"<div class="clip" data-start="0" data-duration="2.5" style="color:var(--brand-ink);"><div class="solar-card">Hi</div></div><script>(function(){var el=document.querySelector('.solar-card');var tl=gsap.timeline({paused:true});tl.fromTo(el,{opacity:0,y:22},{opacity:1,y:0,duration:0.42}).to(el,{opacity:1,duration:1.7}).to(el,{opacity:0,y:-14,duration:0.35});})();</script>"#;
        let ok = lint_gfx_html(clean);
        assert!(ok.valid, "errors: {:?}", ok.errors);
        assert!(ok.warnings.is_empty(), "warnings: {:?}", ok.warnings);
        assert!(ok.findings.is_empty());
        let ok_json = serde_json::to_value(&ok).expect("serialize clean report");
        assert!(ok_json.get("findings").is_none());

        let bad = r##"<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink);"><div id="c"></div><script>gsap.to("#c", { width: 100 });</script></div>"##;
        let rep = lint_gfx_html(bad);
        assert!(!rep.valid);
        assert_eq!(rep.findings.len(), 1);
        assert_eq!(rep.findings[0].code, "gsap-layout-reflow-tween");
        assert_eq!(rep.findings[0].severity, GfxLintSeverity::Error);
        assert_eq!(rep.findings[0].selector.as_deref(), Some("#c"));
        assert!(rep.findings[0].line.is_some());
        assert!(rep.findings[0].message.contains("Fix: "));
        let bad_json = serde_json::to_value(&rep).expect("serialize bad report");
        assert!(bad_json.get("findings").is_some());
    }

    #[test]
    fn rejects_all_location_aliases_frames_document_url_and_file_uris_while_allowing_gsap() {
        let nav_cases = [
            "location = 'https://evil.test';",
            "location.href = 'https://evil.test';",
            "document.location = 'https://evil.test';",
            "self.location.replace('https://evil.test');",
            "globalThis.location.assign('https://evil.test');",
            "top.location = 'https://evil.test';",
            "parent.location = 'https://evil.test';",
            "frames[0].postMessage('x', '*');",
            "const u = document.URL;",
            r#"window["location"] = 'https://evil.test';"#,
            "window['location'] = 'https://evil.test';",
            "globalThis[`location`] = 'https://evil.test';",
        ];
        for snippet in nav_cases {
            let html = format!(
                r#"<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>{snippet}</script></div>"#
            );
            let rep = lint_gfx_html(&html);
            assert!(!rep.valid, "expected navigation snippet to fail: {snippet}");
            assert!(
                rep.findings
                    .iter()
                    .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-window-location"),
                "expected no-window-location for '{snippet}', got: {:?}",
                rep.findings
            );
        }

        let file_uri_cases = [
            r#"<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)"><a href="file:///etc/passwd">x</a></div>"#,
            r#"<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)" data-src="file:///etc/hosts">x</div>"#,
            r#"<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>const u = 'file:///etc/passwd';</script></div>"#,
            r#"<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>const p = "file:" + "//etc/passwd";</script></div>"#,
        ];
        for html in file_uri_cases {
            let rep = lint_gfx_html(html);
            assert!(!rep.valid, "expected file: URI HTML to fail: {html}");
            assert!(
                rep.findings
                    .iter()
                    .any(|f| f.severity == GfxLintSeverity::Error && f.code == "no-file-uri"),
                "expected no-file-uri for '{html}', got: {:?}",
                rep.findings
            );
        }

        let valid_gsap = r#"<div class="clip" data-start="0" data-duration="2.5" style="color:var(--brand-ink)"><div class="card">Solaris</div></div><script>const tl = gsap.timeline({ paused: true }); tl.fromTo('.card', { opacity: 0, y: 16 }, { opacity: 1, y: 0, duration: 0.5 }, 0);</script>"#;
        let ok = lint_gfx_html(valid_gsap);
        assert!(ok.valid, "valid GSAP overlay failed lint: {:?}", ok.errors);
        assert!(
            ok.warnings.is_empty(),
            "unexpected warnings: {:?}",
            ok.warnings
        );
    }

    #[test]
    fn all_starter_code_assets_pass_lint_with_zero_warnings() {
        let assets = solaris_core_ir::starter_code_assets();
        assert_eq!(
            assets.len(),
            30,
            "expected 30 starter assets, found {}",
            assets.len()
        );
        for asset in &assets {
            let report = lint_gfx_html(&asset.html_source);
            assert!(
                report.valid,
                "starter asset '{}' failed lint: {:?}",
                asset.id, report.errors
            );
            assert!(
                report.warnings.is_empty(),
                "starter asset '{}' produced lint warnings: {:?}",
                asset.id,
                report.warnings
            );
        }
    }

    fn build_synthetic_scene(n: usize) -> String {
        let mut css = Vec::with_capacity(n);
        let mut html = Vec::with_capacity(n);
        let mut js = Vec::with_capacity(2 * n + 1);
        js.push("const tl = gsap.timeline({ paused: true });".to_string());
        for i in 0..n {
            css.push(format!(
                ".card-{i} {{ opacity: 0; transform: translateY(10px); color: var(--brand-ink); }}"
            ));
            html.push(format!(
                "<div id=\"el-{i}\" class=\"item card-{i}\" style=\"color: var(--brand-ink)\">Item {i}</div>"
            ));
            let t0 = (i as f64) * 0.1;
            let t1 = t0 + 0.5;
            js.push(format!(
                "tl.fromTo(\".card-{i}\", {{ opacity: 0, y: 20 }}, {{ opacity: 1, y: 0, duration: 0.4 }}, {t0:.2});"
            ));
            js.push(format!(
                "tl.to(\".card-{i}\", {{ opacity: 0, y: -10, duration: 0.3 }}, {t1:.2});"
            ));
        }
        format!(
            "<style>\n{}\n</style>\n<div class=\"clip\" data-start=\"0\" data-duration=\"15\">\n{}\n</div>\n<script>\n{}\n</script>",
            css.join("\n"),
            html.join("\n"),
            js.join("\n"),
        )
    }

    #[test]
    fn lint_gfx_html_scales_near_linearly_across_synthetic_scenes() {
        use std::time::Instant;

        let mut timings_ms: Vec<(usize, f64)> = Vec::new();
        for n in [10usize, 30, 60, 120] {
            let scene = build_synthetic_scene(n);
            let warmup = lint_gfx_html(&scene);
            assert_eq!(
                warmup.findings.len(),
                n,
                "expected {n} css-transform-conflict findings for N={n}, got {}",
                warmup.findings.len()
            );
            assert!(
                warmup
                    .findings
                    .iter()
                    .all(|f| f.code == "gsap-css-transform-conflict" && f.line.is_some())
            );

            let iters = 10u32;
            let start = Instant::now();
            for _ in 0..iters {
                let rep = lint_gfx_html(&scene);
                assert_eq!(rep.findings.len(), n);
            }
            let avg_ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);
            timings_ms.push((n, avg_ms));
        }

        let ms_60 = timings_ms
            .iter()
            .find(|(n, _)| *n == 60)
            .map(|(_, ms)| *ms)
            .unwrap();
        let ms_120 = timings_ms
            .iter()
            .find(|(n, _)| *n == 120)
            .map(|(_, ms)| *ms)
            .unwrap();
        assert!(
            ms_120 < 50.0,
            "expected N=120 lint_gfx_html < 50ms, got {ms_120:.2}ms (timings={timings_ms:?})"
        );
        let ratio = ms_120 / ms_60.max(0.05);
        assert!(
            ratio < 3.5,
            "expected near-linear scaling from N=60 ({ms_60:.2}ms) to N=120 ({ms_120:.2}ms), got {ratio:.2}x"
        );
    }

    #[test]
    fn gsap_scanners_handle_multibyte_utf8_outside_strings_without_panicking() {
        let js = "\u{00A0}const π = 3.14;\n\
            const re = /[—–]/g;\n\
            const tl = gsap.timeline();\n\
            const hero = document.querySelector('#hero');\n\
            tl.to(hero, { opacity: 1, duration: 0.6 });\n\
            (function() { const λ = 2; gsap.from('#sub', { y: 20, duration: 0.4 }); })();";
        let (aliases, tl_vars) = collect_js_aliases_and_timelines(js);
        assert_eq!(aliases.get("hero").map(String::as_str), Some("#hero"));
        assert!(tl_vars.contains("tl"));

        let mut defined_vars = HashSet::new();
        let js_lines = LineIndex::new(js);
        let (calls, _, _, _) = scan_gsap_script(js, js, 1, &js_lines, &mut defined_vars);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].timeline_var.as_deref(), Some("tl"));
        assert_eq!(calls[1].resolved_targets, Some(vec!["#sub".to_string()]));

        // Full HTML lint with NBSP, Unicode identifiers, and Unicode regex
        let html = format!(
            r#"<div id="hero" style="opacity:0">Hi</div><div id="sub">Sub</div><script>{js}</script>"#
        );
        let report = lint_gfx_html(&html);
        assert!(report.valid, "unexpected errors: {:?}", report.findings);
    }

    #[test]
    fn srcset_has_external_url_handles_multibyte_utf8_across_prefix_boundary() {
        assert!(srcset_has_external_url("hellé.png 2x"));
        assert!(srcset_has_external_url("ab🎉.png 1x"));
        assert!(!srcset_has_external_url(
            "data:image/svg+xml;utf8,<svg>é🎉</svg> 1x, data:image/png;base64,AAAA 2x"
        ));

        let html = r#"<img srcset="hellé.png 2x"><img srcset="ab🎉.png 1x">"#;
        let report = lint_gfx_html(html);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.code == "no-external-resource"),
            "expected no-external-resource finding for srcset with multibyte UTF-8 filenames, got {:?}",
            report.findings
        );
    }

    #[test]
    fn skip_js_quoted_handles_escapes_unterminated_and_multibyte_utf8() {
        // Single, double, and backtick strings with escaped quotes and escaped backslashes
        let s1 = r#"'he\'s here', next"#;
        assert_eq!(skip_js_quoted(s1, 0), 12);
        assert_eq!(&s1[skip_js_quoted(s1, 0)..], ", next");

        let s2 = r#""a\\\"b": 1"#;
        assert_eq!(skip_js_quoted(s2, 0), 8);
        assert_eq!(&s2[skip_js_quoted(s2, 0)..], ": 1");

        let s3 = r#"`hello \`world\``)"#;
        assert_eq!(skip_js_quoted(s3, 0), 17);
        assert_eq!(&s3[skip_js_quoted(s3, 0)..], ")");

        // Escaped backslash immediately before closing quote
        let s4 = r#"'trail\\', after"#;
        assert_eq!(skip_js_quoted(s4, 0), 9);
        assert_eq!(&s4[skip_js_quoted(s4, 0)..], ", after");

        // Unterminated strings and trailing backslash at end of input
        let unterminated = "'unterminated";
        assert_eq!(skip_js_quoted(unterminated, 0), unterminated.len());
        let trailing_bs = r#""trailing\"#;
        assert_eq!(skip_js_quoted(trailing_bs, 0), trailing_bs.len());

        // Multibyte UTF-8 characters (including escaped multibyte char) inside quotes
        let utf8 = r#"'café \é 🎉', rest"#;
        let end = skip_js_quoted(utf8, 0);
        assert!(utf8.is_char_boundary(end));
        assert_eq!(&utf8[end..], ", rest");

        // Non-quote start returns start; out-of-bounds returns len
        assert_eq!(skip_js_quoted("abc", 0), 0);
        assert_eq!(skip_js_quoted("abc", 10), 3);
    }

    #[test]
    fn top_level_delimiter_helpers_handle_nesting_quotes_unbalanced_and_utf8() {
        // Nested delimiters and quoted separators
        let args = r#"fn(1, "a, b"), { k: [1, 2], m: 'x\'y,z' }, `t,u`, "#;
        assert_eq!(
            split_top_level_comma(args),
            vec![r#"fn(1, "a, b")"#, r#"{ k: [1, 2], m: 'x\'y,z' }"#, "`t,u`"]
        );

        // Preserve empty middle segments, drop empty trimmed tail
        assert_eq!(split_top_level_comma("a, , b,   "), vec!["a", "", "b"]);
        assert_eq!(split_top_level_comma("   "), Vec::<&str>::new());

        // Stray/unbalanced closing delimiters use saturating_sub(1)
        assert_eq!(split_top_level_comma("a), b], c}"), vec!["a)", "b]", "c}"]);
        let colon_stray = "foo)bar]: baz";
        assert_eq!(find_top_level_colon(colon_stray), Some(8));

        // Nested and quoted colons are skipped by find_top_level_colon
        let entry = r#"label("a:b", { c: 1 }): [x:y]"#;
        assert_eq!(find_top_level_colon(entry), Some(22));
        assert_eq!(find_top_level_colon("fn(a: 1, 'b: 2')"), None);

        // Unterminated string hides following target byte
        assert_eq!(find_top_level_byte("'unterminated, still", 0, b','), None);
        assert_eq!(find_top_level_colon("'unterminated: still"), None);

        // Multibyte UTF-8 outside and inside quotes
        let utf8_entry = r#"π('é:🎉', [—]): "α:β""#;
        let colon = find_top_level_colon(utf8_entry).expect("top-level colon");
        assert_eq!(&utf8_entry[colon..], r#": "α:β""#);

        // find_matching_delim skips escaped quotes and multibyte UTF-8
        let call = r#"("a)\"b", 'é)', `🎉)`)"#;
        assert_eq!(
            find_matching_delim(call, 0, b'(', b')'),
            Some(call.len() - 1)
        );
    }
}
