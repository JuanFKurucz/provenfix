//! Link extraction with exact byte positions.
//!
//! A link is *editable* only when the bytes in the file are literally the URL.
//! Links written with escapes or entities are still checked, never rewritten.

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// A link found in a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// Original destination bytes, or an empty range if not located.
    /// For editable links these bytes equal `url`.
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
    // Blockquote nesting, whose markers may sit inside a multi-line HTML tag.
    let mut quotes = 0usize;
    for (_, def) in parser.reference_definitions().iter() {
        let span = def.span.clone();
        let after = after_ref_label(body, &span);
        links.push(destination(body, span, after, &def.dest));
    }

    // Depth inside constructs whose text must not be scanned for bare URLs.
    let mut quiet = 0usize;
    // Adjacent text events are merged so a URL split by the parser stays whole.
    let mut text: Option<Range<usize>> = None;
    // Open links and images: the element and destination of inline ones.
    let mut open = Vec::new();
    // End of the previous event, which is the end of the link text at `End`.
    let mut last_end = 0;
    for (event, range) in parser.into_offset_iter() {
        let previous_end = std::mem::replace(&mut last_end, range.end);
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
                // Reference uses are checked once, at their definition.
                if link_type == LinkType::Autolink {
                    links.push(destination(
                        body,
                        range.clone(),
                        Some(range.start),
                        &dest_url,
                    ));
                }
                // The link text ends at its last child; until a child is seen
                // it ends right after the opening `[` (or `![`).
                last_end = range.start + 1 + usize::from(body[range.clone()].starts_with('!'));
                open.push((link_type == LinkType::Inline).then_some((range, dest_url)));
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                quiet = quiet.saturating_sub(1);
                if let Some(Some((element, dest))) = open.pop() {
                    // The destination follows the `](` that closes the text, not
                    // a `](` that happens to sit inside the title.
                    let after = body
                        .get(previous_end..element.end)
                        .is_some_and(|rest| rest.starts_with("]("))
                        .then_some(previous_end + 2);
                    links.push(destination(body, element, after, &dest));
                }
            }
            Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => quiet += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => {
                quiet = quiet.saturating_sub(1);
            }
            Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => {
                html_attributes(body, range, quotes, &["href", "src"], &mut links);
            }
            Event::Start(Tag::BlockQuote(_)) => quotes += 1,
            Event::End(TagEnd::BlockQuote(_)) => quotes = quotes.saturating_sub(1),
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

/// Finds the byte right after the unescaped `]:` of a reference definition.
fn after_ref_label(body: &str, span: &Range<usize>) -> Option<usize> {
    let bytes = body.get(span.clone())?.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b']' && bytes[i + 1] == b':' {
            return Some(span.start + i + 2);
        }
        i += 1;
    }
    None
}

/// Locate the original bytes, even when Markdown has decoded an entity or
/// backslash escape. The allow list needs the spelling, edits need equality.
fn destination(body: &str, element: Range<usize>, after: Option<usize>, dest: &str) -> Link {
    let found = after.and_then(|from| {
        let rest = body.get(from..element.end)?;
        let mut trimmed = rest.trim_ascii_start();
        // pulldown-cmark omits blockquote markers from continuation lines.
        if rest[..rest.len() - trimmed.len()].contains(['\n', '\r']) && !dest.starts_with('>') {
            while let Some(tail) = trimmed.strip_prefix('>') {
                trimmed = tail.trim_start_matches([' ', '\t']);
            }
        }
        let start = element.end - trimmed.len();
        let inner = destination_span(trimmed)?;
        Some(start + inner.start..start + inner.end)
    });
    let range = found.unwrap_or(element.start..element.start);
    Link {
        editable: !range.is_empty() && &body[range.clone()] == dest,
        range,
        url: dest.to_owned(),
    }
}

/// Scans one CommonMark link destination at the start of `s`.
fn destination_span(s: &str) -> Option<Range<usize>> {
    let bytes = s.as_bytes();
    if s.starts_with('<') {
        let mut i = 1;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' if i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() => {
                    i += 2;
                }
                b'>' => return Some(1..i),
                b'<' | b'\n' | b'\r' => return None,
                _ => i += 1,
            }
        }
        return None;
    }
    let mut i = 0;
    let mut parens = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() => {
                i += 2;
            }
            b'(' => {
                parens += 1;
                i += 1;
            }
            b')' => {
                if parens == 0 {
                    break;
                }
                parens -= 1;
                i += 1;
            }
            b if b == b' ' || b.is_ascii_control() => break,
            _ => i += 1,
        }
    }
    (parens == 0).then_some(0..i)
}

/// Finds quoted attribute values in an HTML fragment, skipping comments.
pub(crate) fn html_attributes(
    body: &str,
    range: Range<usize>,
    quotes: usize,
    names: &[&str],
    out: &mut Vec<Link>,
) {
    let html = &body[range.clone()];
    // Blank the blockquote markers of continuation lines: their `>` closes no tag.
    // Offsets are unchanged and values are still read from the original.
    let mut bytes = html.as_bytes().to_vec();
    let mut markers = 0;
    for byte in &mut bytes {
        match *byte {
            b'\n' | b'\r' => markers = quotes,
            b' ' | b'\t' => {}
            b'>' if markers > 0 => {
                *byte = b' ';
                markers -= 1;
            }
            _ => markers = 0,
        }
    }
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            match bytes[i + 4..].windows(3).position(|w| w == b"-->") {
                Some(end) => i += 4 + end + 3,
                None => break,
            }
            continue;
        }
        if bytes[i] != b'<' || !bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            i += 1;
            continue;
        }
        i += 2;
        while i < bytes.len() && !tag_separator(bytes[i]) {
            i += 1;
        }

        while i < bytes.len() && bytes[i] != b'>' {
            if bytes[i].is_ascii_whitespace() || bytes[i] == b'/' {
                i += 1;
                continue;
            }
            let name_start = i;
            i += 1;
            while i < bytes.len() && !tag_separator(bytes[i]) && bytes[i] != b'=' {
                i += 1;
            }
            let name = &bytes[name_start..i];
            while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            if bytes.get(i) != Some(&b'=') {
                continue;
            }
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            let Some(&quote @ (b'"' | b'\'')) = bytes.get(i) else {
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                continue;
            };
            // Consume the entire value even when the attribute is not requested.
            let start = i + 1;
            let Some(len) = bytes[start..].iter().position(|&b| b == quote) else {
                return;
            };
            let end = start + len;
            i = end + 1;
            if names
                .iter()
                .any(|key| name.eq_ignore_ascii_case(key.as_bytes()))
            {
                let value = &html[start..end];
                let decoded = value.replace("&amp;", "&");
                out.push(Link {
                    editable: decoded == value,
                    range: range.start + start..range.start + end,
                    url: decoded,
                });
            }
        }
    }
}

fn tag_separator(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>')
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
