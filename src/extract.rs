//! Link extraction with exact byte positions.
//!
//! A link is *editable* only when the bytes in the file are literally the URL.
//! Links written with escapes or entities are still checked, never rewritten.

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// A link found in a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// Byte range in the source. For editable links it covers exactly `url`.
    pub range: Range<usize>,
    /// The link destination.
    pub url: String,
    /// Whether `range` may be replaced to change the destination.
    pub editable: bool,
}

/// Markdown dialect options shared by link and heading parsing.
pub(crate) fn markdown_options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
}

/// Splits off a UTF-8 byte order mark, returning its length and the rest.
pub(crate) fn strip_bom(source: &str) -> (usize, &str) {
    match source.strip_prefix('\u{feff}') {
        Some(rest) => (source.len() - rest.len(), rest),
        None => (0, source),
    }
}

/// Extracts links from Markdown or MDX, ignoring code blocks and code spans.
pub fn markdown(source: &str) -> Vec<Link> {
    let (bom, body) = strip_bom(source);
    let parser = Parser::new_ext(body, markdown_options());
    let mut links = Vec::new();
    for (_, def) in parser.reference_definitions().iter() {
        let span = def.span.clone();
        let after = body[span.clone()].find("]:").map(|i| span.start + i + 2);
        links.push(destination(body, span, after, &def.dest));
    }

    // Depth inside constructs whose text must not be scanned for bare URLs.
    let mut quiet = 0usize;
    // Adjacent text events are merged so a URL split by the parser stays whole.
    let mut text: Option<Range<usize>> = None;
    for (event, range) in parser.into_offset_iter() {
        if matches!(event, Event::Text(_)) {
            if quiet == 0 {
                match &mut text {
                    Some(t) if t.end == range.start => t.end = range.end,
                    _ => {
                        if let Some(done) = text.replace(range) {
                            bare_urls(body, done, &mut links);
                        }
                    }
                }
            }
            continue;
        }
        if let Some(done) = text.take() {
            bare_urls(body, done, &mut links);
        }
        match event {
            Event::Start(
                Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }
                | Tag::Image {
                    link_type,
                    dest_url,
                    ..
                },
            ) => {
                quiet += 1;
                let after = match link_type {
                    LinkType::Inline => {
                        body[range.clone()].rfind("](").map(|i| range.start + i + 2)
                    }
                    LinkType::Autolink => Some(range.start),
                    // Reference uses are checked once, at their definition.
                    _ => continue,
                };
                links.push(destination(body, range, after, &dest_url));
            }
            Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => quiet += 1,
            Event::End(
                TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock | TagEnd::MetadataBlock(_),
            ) => quiet = quiet.saturating_sub(1),
            Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => {
                html_attributes(body, range, &["href", "src"], &mut links);
            }
            _ => {}
        }
    }
    if let Some(done) = text {
        bare_urls(body, done, &mut links);
    }
    finish(links, bom)
}

/// Extracts `http` and `https` links from reStructuredText, ignoring literal
/// blocks, inline literals and doctest lines.
pub fn rst(source: &str) -> Vec<Link> {
    let (bom, body) = strip_bom(source);
    let mut links = Vec::new();
    // Indentation of the line that opened the current literal block.
    let mut literal: Option<usize> = None;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if let Some(outer) = literal {
            if trimmed.is_empty() || indent > outer {
                continue;
            }
            literal = None;
        }
        let code_directive = ["code-block", "code", "sourcecode", "parsed-literal", "math"]
            .iter()
            .any(|name| trimmed.starts_with(&format!(".. {name}::")));
        if code_directive || (!trimmed.starts_with(".. ") && trimmed.ends_with("::")) {
            literal = Some(indent);
        }
        if trimmed.starts_with(">>>") {
            continue;
        }
        let mut at = start;
        for (index, part) in line.split("``").enumerate() {
            if index % 2 == 0 {
                bare_urls(body, at..at + part.len(), &mut links);
            }
            at += part.len() + 2;
        }
    }
    finish(links, bom)
}

/// Orders links, drops overlapping ones and accounts for the byte order mark.
fn finish(mut links: Vec<Link>, bom: usize) -> Vec<Link> {
    links.sort_by_key(|l| (l.range.start, l.range.end));
    links.dedup_by(|next, kept| next.range.start < kept.range.end);
    for link in &mut links {
        link.range = link.range.start + bom..link.range.end + bom;
    }
    links
}

/// Locates `dest` in the source right after `after` (skipping blanks and `<`).
fn destination(body: &str, element: Range<usize>, after: Option<usize>, dest: &str) -> Link {
    let found = after.and_then(|from| {
        let rest = body.get(from..element.end)?;
        let trimmed = rest.trim_start();
        let trimmed = trimmed.strip_prefix('<').unwrap_or(trimmed);
        let at = from + rest.len() - trimmed.len();
        (!dest.is_empty() && trimmed.starts_with(dest)).then(|| at..at + dest.len())
    });
    Link {
        editable: found.is_some(),
        range: found.unwrap_or(element),
        url: dest.to_owned(),
    }
}

/// Finds quoted attribute values in an HTML fragment, skipping comments.
pub(crate) fn html_attributes(
    body: &str,
    range: Range<usize>,
    names: &[&str],
    out: &mut Vec<Link>,
) {
    let html = &body[range.clone()];
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            match bytes[i + 4..].windows(3).position(|w| w == b"-->") {
                Some(end) => i += 4 + end + 3,
                None => break,
            }
            continue;
        }
        if bytes[i].is_ascii_whitespace()
            && let Some((start, len)) = attribute_value(&bytes[i + 1..], names)
        {
            let start = i + 1 + start;
            // Quotes and `=` are ASCII, so these are character boundaries.
            let value = &html[start..start + len];
            let decoded = value.replace("&amp;", "&");
            out.push(Link {
                editable: decoded == value,
                range: range.start + start..range.start + start + len,
                url: decoded,
            });
            i = start + len;
        }
        i += 1;
    }
}

/// If `text` starts with `name="…"`, the offset and length of the value.
fn attribute_value(text: &[u8], names: &[&str]) -> Option<(usize, usize)> {
    names.iter().find_map(|name| {
        let n = name.len();
        if text.len() < n + 2 || !text[..n].eq_ignore_ascii_case(name.as_bytes()) || text[n] != b'='
        {
            return None;
        }
        let quote = text[n + 1];
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let len = text[n + 2..].iter().position(|&b| b == quote)?;
        Some((n + 2, len))
    })
}

/// Finds URLs written as plain text. Template placeholders are skipped.
fn bare_urls(body: &str, range: Range<usize>, out: &mut Vec<Link>) {
    let slice = &body[range.clone()];
    let mut from = 0;
    while let Some(found) = slice[from..].find("http") {
        let start = from + found;
        from = start + 4;
        let rest = &slice[start..];
        let Some(authority) = rest
            .strip_prefix("https://")
            .or_else(|| rest.strip_prefix("http://"))
        else {
            continue;
        };
        let glued = slice[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric());
        if glued {
            continue;
        }
        let end = rest
            .find(|c: char| !c.is_ascii_graphic() || "<>\"'`|{}\\^".contains(c))
            .unwrap_or(rest.len());
        from = start + end;
        // The character after the URL, looking past this text event.
        let next = body[range.start + start + end..].chars().next();
        if next.is_some_and(|c| c == '<' || c == '{' || (!c.is_ascii() && c.is_alphanumeric())) {
            continue;
        }
        let url = trim_punctuation(&rest[..end]);
        if url.len() <= rest.len() - authority.len() || url.contains(['*', '$']) {
            continue;
        }
        let at = range.start + start;
        out.push(Link {
            range: at..at + url.len(),
            url: url.to_owned(),
            editable: true,
        });
    }
}

/// Drops trailing sentence punctuation and unmatched closing brackets.
fn trim_punctuation(mut url: &str) -> &str {
    loop {
        let Some(last) = url.chars().next_back() else {
            return url;
        };
        let unbalanced = |open, close| url.matches(close).count() > url.matches(open).count();
        let trim = ".,:;!?*_~".contains(last)
            || (last == ')' && unbalanced('(', ')'))
            || (last == ']' && unbalanced('[', ']'));
        if !trim {
            return url;
        }
        url = &url[..url.len() - 1];
    }
}
