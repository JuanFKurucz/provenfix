//! Link extraction with exact byte positions.
//!
//! A link is *editable* only when the bytes in the file are literally the URL.
//! Links written with escapes, entities or without quotes in HTML are still
//! checked, never rewritten.

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use std::collections::{HashMap, HashSet};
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

/// The options for text whose frontmatter was split off by [`strip_front`].
pub(crate) fn body_options() -> Options {
    markdown_options()
        - Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        - Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
}

/// Splits off a UTF-8 byte order mark, returning its length and the rest.
pub(crate) fn strip_bom(source: &str) -> (usize, &str) {
    match source.strip_prefix('\u{feff}') {
        Some(rest) => (source.len() - rest.len(), rest),
        None => (0, source),
    }
}

/// Splits off the byte order mark and the frontmatter. The Markdown parser
/// would take two rules in the middle of a page for frontmatter too.
pub(crate) fn strip_front(source: &str) -> (usize, &str) {
    let at = frontmatter_end(source, strip_bom(source).0);
    (at, &source[at..])
}

/// Extracts links from MDX: like [`markdown`], without comments in braces and
/// without the strings of `import` and `export` statements.
pub fn mdx(source: &str) -> Vec<Link> {
    let scan = Scan::new(source, true);
    let mut found = links(&scan.text, true, true);
    found.retain(|link| !holds(&scan.samples, link.range.start));
    for link in &mut found {
        link.editable &= !scan.in_doubt(link.range.start);
    }
    // What was taken for a comment or a component may be something else, and
    // that can turn a code sample into a link.
    if scan.text != source {
        confirm(&mut found, links(source, true, true));
    }
    if has_raw_text(source) {
        confirm(&mut found, links(source, true, false));
    }
    let mut code = Vec::new();
    let (mut at, body) = strip_front(source);
    let (mut start, mut statement) = (true, false);
    for line in body.split_inclusive('\n') {
        let blank = is_blank(line);
        let opens = line.starts_with("import ") || line.starts_with("export ");
        statement = !blank && (statement || (start && opens));
        if statement {
            code.push(at..at + line.len());
        }
        start = blank;
        at += line.len();
    }
    found.retain(|link| {
        let next = code.partition_point(|range| range.end <= link.range.start);
        code.get(next)
            .is_none_or(|range| link.range.start < range.start)
    });
    found
}

/// Extracts links from Markdown, ignoring code blocks and code spans.
pub fn markdown(source: &str) -> Vec<Link> {
    let mut found = links(source, false, true);
    if source.contains(":::") {
        let scan = Scan::new(source, false);
        for link in &mut found {
            link.editable &= !scan.in_doubt(link.range.start);
        }
    }
    if has_raw_text(source) {
        confirm(&mut found, links(source, false, false));
    }
    found
}

/// Keeps a link editable only if another reading of the document agrees. What
/// one reading skips can move the point where the text after it is understood.
fn confirm(found: &mut [Link], other: Vec<Link>) {
    let agreed: HashSet<_> = other
        .into_iter()
        .filter(|link| link.editable)
        .map(|link| (link.range.start, link.url))
        .collect();
    for link in found {
        link.editable &= agreed.contains(&(link.range.start, link.url.clone()));
    }
}

/// Plain addresses in the text of a document. In MDX, text after a quote in the
/// same paragraph may be a string of an expression, so it is not edited, and one
/// in backticks goes on after an empty line. `quoted` is `None` in Markdown, or how
/// far the text was read, whether it had a quote, and whether a backtick is open.
fn prose_urls(
    body: &str,
    range: Range<usize>,
    editable: bool,
    unread: &mut usize,
    quoted: &mut Option<(usize, bool, bool)>,
    links: &mut Vec<Link>,
) {
    let first = links.len();
    bare_urls(body, range, MARKDOWN_END, editable, unread, links);
    let Some((read, quoted, open)) = quoted else {
        return;
    };
    for link in &mut links[first..] {
        let mut before = body[..*read].chars().next_back();
        for (at, c) in body[*read..link.range.start].char_indices() {
            let mut after = body[*read + at + c.len_utf8()..].chars();
            *open ^= c == '`';
            *quoted |= match c {
                // Not the apostrophe of a word.
                '\'' => {
                    !(before.is_some_and(char::is_alphanumeric)
                        && after.next().is_some_and(char::is_alphanumeric))
                }
                _ => matches!(c, '"' | '`'),
            };
            let line = c == '\n';
            if line && after.find(|c| !matches!(c, ' ' | '\t' | '\r')) == Some('\n') {
                *quoted = *open;
            }
            before = Some(c);
        }
        *read = link.range.start;
        link.editable &= !*quoted;
    }
}

/// With `skip_raw`, the content of raw text elements is not read.
fn links(source: &str, mdx: bool, skip_raw: bool) -> Vec<Link> {
    let (bom, body) = strip_front(source);
    let parser = Parser::new_ext(body, body_options());
    let mut links = Vec::new();
    let mut raw = if skip_raw {
        RawText::new(body, mdx)
    } else {
        RawText::default()
    };
    let mut quoted = mdx.then_some((0, false, false));
    // Addresses shown in a heading are part of its anchor and must stay.
    let mut heading = false;
    // Open tags with code or output, whose addresses are part of it. Those in a
    // paragraph end with it, so that one without an end changes little.
    let (mut code_block, mut code_inline) = (0usize, 0usize);
    // Blockquote nesting, whose markers may sit inside a multi-line HTML tag.
    let mut quotes = 0usize;
    let mut definitions = Vec::new();
    for (name, def) in parser.reference_definitions().iter() {
        let span = def.span.clone();
        let after = after_ref_label(body, &span);
        definitions.push((label(name), destination(body, span, after, &def.dest)));
    }
    // Labels used by links, not only by images.
    let (mut used, mut used_by_image) = (HashSet::new(), HashSet::new());
    // Raw text elements, whose content holds no definitions either.
    let mut skipped: Vec<Range<usize>> = Vec::new();

    // End of the last plain address that was skipped.
    let mut unread = 0;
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
        let editable = !heading && code_block + code_inline == 0;
        if matches!(event, Event::Text(_)) {
            if quiet == 0 && range.start >= raw.until {
                match &mut text {
                    Some(t) if t.end == range.start => t.end = range.end,
                    _ => {
                        if let Some(done) = text.replace(range) {
                            prose_urls(body, done, editable, &mut unread, &mut quoted, &mut links);
                        }
                    }
                }
            }
            continue;
        }
        if let Some(done) = text.take() {
            prose_urls(body, done, editable, &mut unread, &mut quoted, &mut links);
        }
        match &event {
            Event::Start(Tag::HtmlBlock) => count_code(&body[range.clone()], &mut code_block),
            // A paragraph can also hold the end of a block that was open.
            Event::InlineHtml(tag) if code_inline == 0 && tag.starts_with("</") => {
                count_code(tag, &mut code_block);
            }
            Event::InlineHtml(tag) => count_code(tag, &mut code_inline),
            Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::TableCell,
            ) => code_inline = 0,
            _ => {}
        }
        match event {
            Event::Start(
                Tag::Link {
                    link_type,
                    dest_url,
                    id,
                    ..
                }
                | Tag::Image {
                    link_type,
                    dest_url,
                    id,
                    ..
                },
            ) => {
                let image = body[range.clone()].starts_with('!');
                if !id.is_empty() {
                    let of = if image { &mut used_by_image } else { &mut used };
                    of.insert(label(&id));
                }
                quiet += 1;
                // Reference uses are checked once, at their definition.
                let real = range.start >= raw.until;
                if real && link_type == LinkType::Autolink {
                    let mut link = destination(body, range.clone(), Some(range.start), &dest_url);
                    link.editable &= !heading;
                    links.push(link);
                }
                // The link text ends at its last child; until a child is seen
                // it ends right after the opening `[` (or `![`).
                last_end = range.start + 1 + usize::from(image);
                open.push((real && link_type == LinkType::Inline).then_some((range, dest_url)));
            }
            Event::End(end @ (TagEnd::Link | TagEnd::Image)) => {
                quiet = quiet.saturating_sub(1);
                if let Some(Some((element, dest))) = open.pop() {
                    // The destination follows the `](` that closes the text, not
                    // a `](` that happens to sit inside the title.
                    let after = body
                        .get(previous_end..element.end)
                        .is_some_and(|rest| rest.starts_with("]("))
                        .then_some(previous_end + 2);
                    let mut link = destination(body, element, after, &dest);
                    link.editable &= end == TagEnd::Link || !names_a_heading(&link.url);
                    links.push(link);
                }
            }
            Event::Start(Tag::CodeBlock(_)) => quiet += 1,
            Event::End(TagEnd::CodeBlock) => {
                quiet = quiet.saturating_sub(1);
            }
            Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => {
                let names = &["href", "src"];
                let (start, until) = (range.start, raw.until);
                html_attributes(body, range, quotes, names, Some(&mut raw), &mut links);
                if raw.until > until {
                    skipped.push(start..raw.until);
                }
            }
            Event::Start(Tag::BlockQuote(_)) => quotes += 1,
            Event::End(TagEnd::BlockQuote(_)) => quotes = quotes.saturating_sub(1),
            Event::Start(Tag::Heading { .. }) => heading = true,
            Event::End(TagEnd::Heading(_)) => heading = false,
            _ => {}
        }
    }
    if let Some(done) = text {
        let editable = !heading && code_block + code_inline == 0;
        prose_urls(body, done, editable, &mut unread, &mut quoted, &mut links);
    }
    links.extend(definitions.into_iter().filter_map(|(name, mut link)| {
        // An image shows no heading, and without a use nothing is broken.
        if names_a_heading(&link.url) {
            link.editable &= used.contains(&name);
            if !used.contains(&name) && !used_by_image.contains(&name) {
                return None;
            }
        }
        let at = link.range.start;
        let next = skipped.partition_point(|range| range.end <= at);
        let shown = skipped.get(next).is_none_or(|range| at < range.start);
        shown.then_some(link)
    }));
    let (code, unclosed) = highlighted(body);
    if !code.is_empty() {
        links.retain(|link| !code.iter().any(|block| block.contains(&link.range.start)));
    }
    // Nobody can tell what follows, so it is reported and not edited.
    if let Some(from) = unclosed {
        for link in links.iter_mut().filter(|l| l.range.start >= from) {
            link.editable = false;
        }
    }
    if body.contains('$') {
        // Only for this, because a price may look like the start of a formula.
        let options = body_options() | Options::ENABLE_MATH;
        // GitHub is stricter than the parser: `$5 or ($6)` and `[$on]` are text.
        let math = |event: &Event<'_>, range: &Range<usize>| match event {
            Event::DisplayMath(_) => true,
            Event::InlineMath(_) => {
                let before = body[..range.start].chars().next_back();
                let after = body[range.end..].chars().next();
                before.is_none_or(|c| c.is_whitespace() || c == '(')
                    && !after.is_some_and(char::is_alphanumeric)
            }
            _ => false,
        };
        let formulas: Vec<_> = Parser::new_ext(body, options)
            .into_offset_iter()
            .filter(|(event, range)| math(event, range))
            .map(|(_, range)| range)
            .collect();
        links.retain(|link| {
            let next = formulas.partition_point(|range| range.end <= link.range.start);
            formulas
                .get(next)
                .is_none_or(|range| link.range.start < range.start)
        });
    }
    if let Some(from) = raw.doubt {
        for link in links.iter_mut().filter(|l| l.range.start >= from) {
            link.editable = false;
        }
    }
    finish(links, bom)
}

/// The blocks that Jekyll and Hugo show as code, and where one starts that has
/// no end. A tag starts its line, because prose may only mention it.
fn highlighted(body: &str) -> (Vec<Range<usize>>, Option<usize>) {
    let tag = |text: &str| {
        let text = text.trim_start_matches(['-', '<', '%']).trim_start();
        let (text, end) = match text.strip_prefix('/') {
            Some(rest) => (rest.trim_start(), true),
            None => (
                text.strip_prefix("end").unwrap_or(text),
                text.starts_with("end"),
            ),
        };
        let rest = text.strip_prefix("highlight")?;
        rest.starts_with(|c: char| c.is_whitespace() || "%->".contains(c))
            .then_some(end)
    };
    let mut blocks = Vec::new();
    let mut open = None;
    let mut last = 0;
    // How far was read, and whether a tag there is the first text of its line.
    let (mut seen, mut first) = (0, true);
    for (at, _) in body.match_indices('{') {
        let part = &body[seen..at];
        let line = part.rfind('\n').map(|end| &part[end + 1..]);
        let marks = |c: char| c.is_whitespace() || ">-*+".contains(c);
        first = (first || line.is_some()) && line.unwrap_or(part).chars().all(marks);
        seen = at;
        // `{{<` and `{{%` are one tag.
        if at < last {
            continue;
        }
        let rest = &body[at + 1..];
        let inner = ["{<", "{%", "%"]
            .iter()
            .find_map(|start| rest.strip_prefix(start));
        let Some(end) = inner.and_then(tag) else {
            continue;
        };
        last = at + 2;
        match (open, end) {
            (None, false) if first => open = Some(at),
            (Some(from), true) => {
                blocks.push(from..at);
                open = None;
            }
            _ => {}
        }
    }
    (blocks, open)
}

/// What a pass over the text outside code finds before Markdown is parsed.
pub(crate) struct Scan {
    /// The document with its MDX comments blanked and its components not named
    /// like HTML elements that Markdown treats specially. Length, line breaks and
    /// braces stay, so positions are those of the original.
    ///
    /// The filler is `.`: it starts no Markdown construct and slugs drop it.
    pub(crate) text: String,
    /// Where the value of everything that looks like an `id` or `name`
    /// attribute starts. The HTML scanner may be unable to read some of them.
    pub(crate) ids: Vec<usize>,
    /// Text that may be a comment in an expression.
    doubt: Vec<Range<usize>>,
    /// Lines of MDX code samples, outside expressions.
    samples: Vec<Range<usize>>,
}

impl Scan {
    pub(crate) fn new(source: &str, mdx: bool) -> Self {
        let mut ids = Vec::new();
        let mut doubt = Vec::new();
        let mut samples = Vec::new();
        let text = scan(source, mdx, &mut ids, &mut doubt, &mut samples);
        Self {
            text,
            ids,
            doubt,
            samples,
        }
    }

    pub(crate) fn in_doubt(&self, at: usize) -> bool {
        holds(&self.doubt, at)
    }
}

/// Whether one of the sorted ranges contains the position.
fn holds(ranges: &[Range<usize>], at: usize) -> bool {
    let next = ranges.partition_point(|range| range.end <= at);
    ranges.get(next).is_some_and(|range| range.start <= at)
}

/// The length of the MyST directive at the start of `source` that shows its text
/// as written. `text` is its first line without list and quote marks. GitHub and
/// other sites read the same lines as Markdown.
fn colon_code(source: &str, text: &str) -> Option<usize> {
    let colons = run_length(text.as_bytes(), b':');
    let (name, _) = text[colons..]
        .trim_start()
        .strip_prefix('{')?
        .split_once('}')?;
    let mut shown = RST_CODE.iter().chain(&["code-cell", "myst", "eval-rst"]);
    if colons < 3 || !shown.any(|code| code.eq_ignore_ascii_case(name)) {
        return None;
    }
    let mut length = 0;
    for (n, line) in source.split_inclusive('\n').enumerate() {
        length += line.len();
        let line = line.trim_start_matches([' ', '\t', '>']).trim_end();
        if n > 0 && line.len() >= colons && line.bytes().all(|b| b == b':') {
            break;
        }
    }
    Some(length)
}

/// Where the value starts if an `id` or `name` attribute starts at `at`.
fn id_value(bytes: &[u8], at: usize) -> Option<usize> {
    let before = at.checked_sub(1).map_or(b' ', |i| bytes[i]);
    if !before.is_ascii_whitespace() && !matches!(before, b'"' | b'\'' | b'}' | b'/') {
        return None;
    }
    let length = ["id", "name"].iter().find_map(|name| {
        let word = bytes.get(at..at + name.len())?;
        word.eq_ignore_ascii_case(name.as_bytes())
            .then_some(name.len())
    })?;
    let rest = bytes[at + length..].trim_ascii_start();
    let value = rest.strip_prefix(b"=")?.trim_ascii_start();
    let quote = matches!(value.first(), Some(b'"' | b'\''));
    (!matches!(value.first(), Some(b'=' | b'>')))
        .then(|| bytes.len() - value.len() + usize::from(quote))
}

fn scan(
    source: &str,
    mdx: bool,
    ids: &mut Vec<usize>,
    doubt: &mut Vec<Range<usize>>,
    samples: &mut Vec<Range<usize>>,
) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    // Starts of the backtick runs of each length, to pair code spans.
    let mut ticks: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut i = 0;
    while i < bytes.len() {
        let run = run_length(&bytes[i..], b'`');
        if run > 0 {
            ticks.entry(run).or_default().push(i);
        }
        i += run.max(1);
    }

    // Marker, length and blockquote depth of the open code fence.
    let mut fence: Option<(u8, usize, usize)> = None;
    // Where the current paragraph ends, and with it any code span.
    let mut paragraph_end = 0;
    // Bytes of container markers and indentation before the line's text.
    let mut prefix = 0;
    // Open braces, outside comments.
    let mut depth = 0usize;
    // The last `*/`, and the end of the last range in doubt.
    let last_close = source.rfind("*/").unwrap_or(0);
    let mut doubtful = 0;
    let first = strip_bom(source).0;
    let frontmatter = if mdx {
        frontmatter_end(source, first)
    } else {
        first
    };
    let mut quoting = Quoting::new(first);
    i = first;
    while i < bytes.len() {
        if i == first || bytes[i - 1] == b'\n' {
            let line = source[i..].split_inclusive('\n').next().unwrap_or_default();
            if i == frontmatter || is_blank(line) {
                quoting = Quoting::new(i);
            }
            let quoted = line.trim_start_matches([' ', '\t', '>']);
            let quotes = line[..line.len() - quoted.len()].matches('>').count();
            let open = depth;
            if let Some((marker, length, depth)) = fence
                && quotes >= depth
            {
                let run = run_length(quoted.as_bytes(), marker);
                if run >= length && quoted[run..].trim().is_empty() {
                    fence = None;
                }
                let end = i + line.len();
                // Below a tag, Markdown takes this for HTML and MDX for code.
                if mdx && i >= doubtful && open == 0 {
                    samples.push(i..end);
                }
                if mdx && end > doubtful {
                    doubt.push(i.max(doubtful)..end);
                    doubtful = end;
                }
                i = end;
                quoting = Quoting::new(i);
                continue;
            }
            fence = None;
            let text = line.trim_start_matches(|c: char| {
                c.is_ascii_digit() || matches!(c, ' ' | '\t' | '>' | '-' | '*' | '+' | '.' | ')')
            });
            prefix = line.len() - text.len();
            if let Some(length) = colon_code(&source[i..], text) {
                let end = i + length;
                if end > doubtful {
                    doubt.push(i.max(doubtful)..end);
                    doubtful = end;
                }
                i = end;
                quoting = Quoting::new(i);
                continue;
            }
            let marker = text.bytes().next().unwrap_or_default();
            let run = run_length(text.as_bytes(), marker);
            if run >= 3 && (marker == b'~' || (marker == b'`' && !text[run..].contains('`'))) {
                fence = Some((marker, run, quotes));
                i += line.len();
                continue;
            }
        }
        match bytes[i] {
            b'\\' if bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) => i += 2,
            b'`' => {
                if i >= paragraph_end {
                    paragraph_end = i;
                    for line in source[i..].split_inclusive('\n') {
                        if is_blank(line) {
                            break;
                        }
                        paragraph_end += line.len();
                    }
                }
                let run = run_length(&bytes[i..], b'`');
                let same = ticks.get(&run).map_or(&[][..], Vec::as_slice);
                let next = same.get(same.partition_point(|&at| at <= i));
                quoting.read(bytes, i);
                i += run;
                if let Some(&close) = next.filter(|&&at| at < paragraph_end) {
                    // The two may be in different list items or table cells.
                    quoting.unclear |= source[i..close].contains(['\n', '|']);
                    i = close + run;
                } else {
                    quoting.unclear = true;
                }
                quoting.at = i;
            }
            b'{' if mdx => {
                // In a string or in code, `{/*` may not start a comment.
                quoting.read(bytes, i);
                let certain = i >= frontmatter && !quoting.open();
                i += 1;
                depth += 1;
                if !certain && i >= doubtful {
                    // The comments that start the expression, if it is one.
                    let mut end = i;
                    loop {
                        let next = bytes.len() - bytes[end..].trim_ascii_start().len();
                        let rest = &source[next..];
                        end = if rest.starts_with("//") {
                            next + rest.find('\n').unwrap_or(rest.len())
                        } else if next < last_close && rest.starts_with("/*") {
                            let close = rest[2..].find("*/");
                            close.map_or(bytes.len(), |n| next + n + 4)
                        } else {
                            break;
                        };
                    }
                    if end > i {
                        doubt.push(i..end);
                        doubtful = end;
                    }
                }
                loop {
                    if !certain || i < doubtful {
                        break;
                    }
                    let start = i + bytes[i..].len() - bytes[i..].trim_ascii_start().len();
                    if bytes[start..].starts_with(b"//") {
                        i = source[start..]
                            .find('\n')
                            .map_or(bytes.len(), |n| start + n);
                    } else if start < last_close && bytes[start..].starts_with(b"/*") {
                        let Some(length) = source[start + 2..].find("*/") else {
                            break;
                        };
                        let end = start + 2 + length + 2;
                        // Only braces or another comment can follow a comment here.
                        if !matches!(bytes[end..].trim_ascii_start().first(), Some(b'}' | b'/')) {
                            break;
                        }
                        i = end;
                    } else {
                        break;
                    }
                    // Quotes inside the comment open no string after it.
                    quoting = Quoting::new(i);
                    let comment = source[start + 2..i].trim_end_matches("*/").trim();
                    let id = comment.strip_prefix('#').is_some_and(|id| {
                        id.chars()
                            .all(|c| c.is_alphanumeric() || "-_.:".contains(c))
                    });
                    if id && bytes[start + 1] == b'*' {
                        // Docusaurus writes heading ids as `{/* #id */}`.
                        out[start..start + 2].fill(b' ');
                        out[i - 2..i].fill(b' ');
                        continue;
                    }
                    // Keep the indentation and `>` that hold a list or quote open.
                    let mut column = prefix;
                    for byte in &mut out[start..i] {
                        match *byte {
                            b'\r' => {}
                            b'\n' => column = 0,
                            b' ' | b'\t' | b'>' if column < prefix => column += 1,
                            _ => {
                                *byte = b'.';
                                column = prefix;
                            }
                        }
                    }
                }
            }
            b'<' if mdx => {
                // `[x](<Style/a.md>)` and `[x]: <Style/a.md>` are not tags.
                let before = source[..i].trim_end();
                let destination = (before.ends_with("](") || before.ends_with("]:"))
                    && source[before.len()..i].matches('\n').count() < 2;
                i += 1 + usize::from(bytes.get(i + 1) == Some(&b'/'));
                // In MDX a capital makes the name a component.
                if !destination
                    && bytes.get(i).is_some_and(u8::is_ascii_uppercase)
                    && tag_name(
                        &bytes[i..],
                        &["script", "style", "textarea", "title", "pre"],
                    )
                    .is_some()
                {
                    out[i] = b'X';
                }
            }
            b'}' => {
                i += 1;
                depth = depth.saturating_sub(1);
            }
            b'/' if depth > 0 && i >= doubtful && i < last_close && bytes[i + 1] == b'*' => {
                let close = source[i + 2..].find("*/").map_or(i, |n| i + 2 + n);
                doubt.push(i..close);
                doubtful = close;
                i += 1;
            }
            b'i' | b'I' | b'n' | b'N' => {
                ids.extend(id_value(bytes, i));
                i += 1;
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).expect("whole characters were replaced")
}

/// The end of the YAML or TOML frontmatter, or `first` if there is none.
fn frontmatter_end(source: &str, first: usize) -> usize {
    let mut lines = source[first..].split_inclusive('\n');
    // Hugo also reads JSON.
    if source[first..].starts_with("{\n") || source[first..].starts_with("{\r\n") {
        let mut end = first;
        for line in lines.by_ref() {
            end += line.len();
            if line.trim_end() == "}" {
                return end;
            }
        }
        return first;
    }
    let Some(open) = lines
        .next()
        .filter(|l| matches!(l.trim_end(), "---" | "+++"))
    else {
        return first;
    };
    // A rule is followed by an empty line, frontmatter is not.
    if lines.clone().next().is_none_or(is_blank) {
        return first;
    }
    let mut end = first + open.len();
    for line in lines {
        end += line.len();
        let line = line.trim_end();
        if line == open.trim_end() || (line == "..." && open.starts_with('-')) {
            return end;
        }
    }
    first
}

fn is_blank(line: &str) -> bool {
    line.trim_start_matches([' ', '\t', '>']).trim().is_empty()
}

/// Quotes since the last blank line or comment. An odd number may mean that a
/// string is open, on this line or an earlier one.
struct Quoting {
    /// How far the text was read.
    at: usize,
    double: bool,
    single: bool,
    /// A backtick has no pair, or maybe not the one that was found.
    unclear: bool,
}

impl Quoting {
    fn new(at: usize) -> Self {
        Self {
            at,
            double: false,
            single: false,
            unclear: false,
        }
    }

    fn read(&mut self, bytes: &[u8], to: usize) {
        for at in self.at..to {
            let before = at.checked_sub(1).map_or(b' ', |i| bytes[i]);
            match bytes[at] {
                b'"' | b'\'' if before == b'\\' => {}
                b'"' => self.double ^= true,
                // Not the apostrophe inside a word.
                b'\''
                    if !(before.is_ascii_alphanumeric()
                        && bytes.get(at + 1).is_some_and(u8::is_ascii_alphanumeric)) =>
                {
                    self.single ^= true;
                }
                _ => {}
            }
        }
        self.at = to.max(self.at);
    }

    fn open(&self) -> bool {
        self.double || self.single || self.unclear
    }
}

fn run_length(bytes: &[u8], wanted: u8) -> usize {
    bytes.iter().take_while(|&&b| b == wanted).count()
}

/// Directives whose content is code or data.
const RST_CODE: [&str; 17] = [
    "code-tab",
    "ipython",
    "jupyter-execute",
    "graphviz",
    "mermaid",
    "code-block",
    "code",
    "sourcecode",
    "parsed-literal",
    "math",
    "raw",
    "doctest",
    "testcode",
    "testoutput",
    "testsetup",
    "testcleanup",
    "prompt",
];

/// Directives whose content is prose, besides those of a domain, such as
/// `py:function`. Extensions add others for code, so only these are edited.
const RST_PROSE: &[&str] = &[
    "admonition",
    "attention",
    "caution",
    "danger",
    "error",
    "hint",
    "important",
    "note",
    "tip",
    "warning",
    "seealso",
    "todo",
    "deprecated",
    "versionadded",
    "versionchanged",
    "versionremoved",
    "container",
    "compound",
    "topic",
    "sidebar",
    "epigraph",
    "highlights",
    "pull-quote",
    "rubric",
    "centered",
    "class",
    "rst-class",
    "only",
    "hlist",
    "glossary",
    "image",
    "figure",
    "table",
    "list-table",
    "csv-table",
    "replace",
    "contents",
    "toctree",
    "footer",
    "header",
    "function",
    "method",
    "module",
    "attribute",
    "data",
    "exception",
    "option",
    "envvar",
    "tab",
    "tabs",
    "group-tab",
    "tab-set",
    "tab-item",
    "grid",
    "card",
    "grid-item-card",
    "dropdown",
];

/// Extracts `http` and `https` links from reStructuredText, ignoring literal
/// blocks, inline literals and doctest blocks.
pub fn rst(source: &str) -> Vec<Link> {
    let (bom, body) = strip_bom(source);
    let mut links = Vec::new();
    // Indentation of the line that opened the current literal block.
    let mut literal: Option<usize> = None;
    // Whether a doctest block, or an inline literal, is open. Both end at the
    // latest with the paragraph.
    let (mut doctest, mut code) = (false, false);
    // Whether the literal block of a `::` has had no content yet.
    let mut expected = false;
    // Indentation of the directive whose content may be code.
    let mut unknown: Option<usize> = None;
    // End of the last plain address that was skipped.
    let mut unread = 0;
    // Indentation of a target whose address starts on the next line.
    let mut target: Option<usize> = None;
    let mut table = RstTable::default();
    let mut offset = 0;
    let mut lines = body.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let start = offset;
        offset += line.len();
        let trimmed = line.trim();
        let indent = indentation(line);
        let in_table = table.holds(trimmed);
        if trimmed.is_empty() {
            (doctest, code) = (false, false);
            continue;
        }
        if let Some(outer) = literal {
            if indent > outer {
                expected = false;
                continue;
            }
            literal = None;
            // A literal block may also be marked with a sign on every line.
            doctest |= std::mem::take(&mut expected)
                && trimmed.starts_with(|c: char| c.is_ascii_punctuation());
        }
        unknown = unknown.filter(|outer| indent > *outer);
        doctest |= trimmed.starts_with(">>>");
        if doctest {
            continue;
        }
        let next = lines.peek().copied().unwrap_or_default();
        let mut item = trimmed;
        while let Some(rest) = after_bullet(item) {
            item = rest;
        }
        let indent = indent + trimmed.len() - item.len();
        if let Some(directive) = item.strip_prefix(".. ") {
            // `.. |name| image:: url` defines a substitution.
            let directive = directive
                .strip_prefix('|')
                .and_then(|rest| rest.split_once("| "))
                .map_or(directive, |(_, rest)| rest);
            let (name, kind) = directive.split_once("::").unwrap_or_default();
            let name = name.trim_end();
            let named = !name.is_empty() && !name.contains([' ', '`']);
            // Domains of Sphinx itself, whose directives describe an object.
            let object = name.split_once(':').is_some_and(|(domain, _)| {
                ["py", "c", "cpp", "js", "rst", "std"].contains(&domain)
            });
            let prose = |p: &&str| p.eq_ignore_ascii_case(name);
            if unknown.is_none() && named && !object && !RST_PROSE.iter().any(prose) {
                unknown = Some(indent);
            }
            if RST_CODE.iter().any(|code| code.eq_ignore_ascii_case(name)) {
                literal = Some(indent);
                if name.eq_ignore_ascii_case("raw") && kind.trim().eq_ignore_ascii_case("html") {
                    let content: usize = body[offset..]
                        .split_inclusive('\n')
                        .take_while(|l| l.trim().is_empty() || indentation(l) > indent)
                        .map(str::len)
                        .sum();
                    let content = offset..offset + content;
                    let mut found = Vec::new();
                    html_attributes(body, content, 0, &["href", "src"], None, &mut found);
                    found.retain(|link| {
                        link.url.starts_with("http://") || link.url.starts_with("https://")
                    });
                    links.extend(found.into_iter().map(|link| Link {
                        editable: false,
                        ..link
                    }));
                }
            }
        } else if trimmed.ends_with("::") {
            literal = Some(indent);
            expected = true;
        }
        let opened = target.take();
        // The rest of a wrapped address is on the next line.
        let outer = opened.unwrap_or(indent);
        let wrapped = !next.trim().is_empty()
            && indentation(next) > outer
            && !next.trim_start().starts_with(':');
        let label = item.starts_with(".. _") && item.ends_with(':');
        let image =
            item.starts_with(".. ") && ["image::", "figure::"].iter().any(|s| item.ends_with(s));
        if wrapped && (label || image) {
            target = Some(indent);
            continue;
        }
        if let Some(at) = rst_destination(line, item, opened.is_some()) {
            let url = line[at..].trim_end();
            let plain = |c: char| c.is_ascii_graphic() && !"<>\"`{}\\*$".contains(c);
            if !wrapped && url.chars().all(plain) {
                links.push(Link {
                    range: start + at..start + at + url.len(),
                    url: url.to_owned(),
                    editable: !in_table && unknown.is_none(),
                });
            }
            if wrapped {
                literal = Some(outer);
            }
            continue;
        }
        // Editing a title would change its anchor and need another underline.
        let rule = next.trim();
        let title = rule.len() > 1
            && rule.as_bytes()[0].is_ascii_punctuation()
            && run_length(rule.as_bytes(), rule.as_bytes()[0]) == rule.len();
        let editable = !title && !in_table && unknown.is_none();
        let first = links.len();
        let mut at = 0;
        for (mark, _) in line.match_indices("``") {
            let before = line[..mark].chars().next_back().unwrap_or(' ');
            let after = line[mark + 2..].chars().next().unwrap_or(' ');
            // A literal has no space inside its marks and no word around them.
            if mark < at
                || (code && (before.is_whitespace() || after.is_alphanumeric()))
                || (!code && (after.is_whitespace() || before.is_alphanumeric()))
            {
                continue;
            }
            if !code {
                bare_urls(
                    body,
                    start + at..start + mark,
                    RST_END,
                    editable,
                    &mut unread,
                    &mut links,
                );
            }
            code = !code;
            at = mark + 2;
        }
        if !code {
            bare_urls(
                body,
                start + at..offset,
                RST_END,
                editable,
                &mut unread,
                &mut links,
            );
        }
        // The address may go on, up to the `>` on the next line.
        let tail = next.split_whitespace().next().unwrap_or_default();
        let end = start + line.trim_end().len();
        if tail.contains('>')
            && !tail.contains('<')
            && links.len() > first
            && links.last().is_some_and(|l| l.range.end == end)
        {
            links.pop();
        }
    }
    finish(links, bom)
}

/// What follows the bullet or number of a list item.
fn after_bullet(line: &str) -> Option<&str> {
    let number = line.trim_start_matches(|c: char| c.is_ascii_digit() || c == '#');
    let rest = if number.len() < line.len() {
        number.strip_prefix(['.', ')'])
    } else {
        line.strip_prefix(['-', '*', '+'])
    }?;
    rest.starts_with(' ').then(|| rest.trim_start())
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Follows the tables of a reST document. An edit in one could move a column,
/// and docutils then refuses the whole table.
#[derive(Default)]
struct RstTable {
    /// Rules of the current simple table so far.
    rules: usize,
    /// Whether the last line was such a rule.
    after_rule: bool,
}

impl RstTable {
    /// Whether the line belongs to a table.
    fn holds(&mut self, trimmed: &str) -> bool {
        let groups = trimmed.split_whitespace();
        let rule = groups.clone().count() > 1
            && groups.clone().all(|group| group.chars().all(|c| c == '='));
        // A simple table ends with a rule before a blank line. It has two
        // rules, or three with a header.
        if trimmed.is_empty() && self.after_rule && self.rules > 1 {
            self.rules = 0;
        }
        self.after_rule = rule;
        self.rules += usize::from(rule);
        self.rules > 0 || trimmed.starts_with(['|', '+'])
    }
}

/// Where the address starts on a line that holds nothing but one: a target, an
/// image or a `:target:` option. All its characters belong to it.
fn rst_destination(line: &str, text: &str, target: bool) -> Option<usize> {
    let starts = [".. _", "__ ", ".. image:: ", ".. figure:: ", ":target: "];
    let explicit = target
        || starts.iter().any(|start| text.starts_with(start))
        || (text.starts_with(".. |") && text.contains("| image:: "));
    let at = line
        .match_indices("http")
        .map(|(at, _)| at)
        .find(|&at| line[at..].starts_with("http://") || line[at..].starts_with("https://"))?;
    let before = line[..at].trim();
    (explicit && (before.ends_with(':') || before == "__" || (target && before.is_empty())))
        .then_some(at)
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

/// Whether a repair of this address could only change its anchor.
fn names_a_heading(url: &str) -> bool {
    url.contains('#') && !url.starts_with("http")
}

/// The form in which labels of references are compared.
fn label(name: &str) -> String {
    let words: Vec<_> = name.split_whitespace().map(str::to_lowercase).collect();
    words.join(" ")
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

/// Elements whose content HTML reads as text, whatever it looks like.
const RAW_TEXT: [&str; 4] = ["script", "style", "textarea", "title"];

/// A tag of a raw text element that the Markdown parser accepted as HTML.
struct RawTag {
    at: usize,
    name: usize,
    closing: bool,
    /// Start of the paragraph or HTML block that contains it.
    block: usize,
    /// Blank lines before it.
    blanks: usize,
    /// Nothing but indentation or `>` comes before it on its line.
    first: bool,
    /// An odd number of backticks comes before it on its line.
    quoted: bool,
}

/// Whether a tag of a raw text element may be in the document.
pub(crate) fn has_raw_text(source: &str) -> bool {
    source.match_indices('<').any(|(at, _)| {
        let rest = &source.as_bytes()[at + 1..];
        tag_name(rest.strip_prefix(b"/").unwrap_or(rest), &RAW_TEXT).is_some()
    })
}

/// Finds where raw text elements end. Prose often names these tags, so an
/// element counts only when its end is certain. Otherwise nothing is skipped
/// and the links that follow are not editable. The default one skips nothing.
#[derive(Default)]
pub(crate) struct RawText {
    /// End of the content being passed over.
    pub(crate) until: usize,
    /// First element whose end is in doubt.
    doubt: Option<usize>,
    mdx: bool,
    tags: Vec<RawTag>,
}

impl RawText {
    pub(crate) fn new(body: &str, mdx: bool) -> Self {
        let mut tags = Vec::new();
        let (mut first, mut quoted, mut blanks) = (true, false, 0);
        for (at, byte) in body.bytes().enumerate() {
            match byte {
                b'\r' if body[at + 1..].starts_with('\n') => {}
                b'\n' | b'\r' => {
                    blanks += usize::from(first);
                    (first, quoted) = (true, false);
                }
                b' ' | b'\t' | b'>' => {}
                b'<' => {
                    let rest = &body.as_bytes()[at + 1..];
                    let closing = rest.starts_with(b"/");
                    if let Some(name) = tag_name(&rest[usize::from(closing)..], &RAW_TEXT) {
                        tags.push(RawTag {
                            at,
                            name,
                            closing,
                            block: 0,
                            blanks,
                            first,
                            quoted,
                        });
                    }
                    first = false;
                }
                _ => {
                    first = false;
                    quoted ^= byte == b'`';
                }
            }
        }
        let mut accepted = Vec::new();
        if !tags.is_empty() {
            let mut tags = tags.into_iter().peekable();
            let mut block = 0;
            for (event, range) in Parser::new_ext(body, body_options()).into_offset_iter() {
                match event {
                    Event::Start(Tag::HtmlBlock) => block = range.start,
                    Event::InlineHtml(_) => {}
                    Event::Start(
                        Tag::Paragraph | Tag::Heading { .. } | Tag::Item | Tag::TableCell,
                    ) => {
                        block = range.start;
                        continue;
                    }
                    _ => continue,
                }
                while let Some(mut tag) = tags.next_if(|tag| tag.at < range.end) {
                    if tag.at >= range.start {
                        tag.block = block;
                        accepted.push(tag);
                    }
                }
            }
        }
        Self {
            until: 0,
            doubt: None,
            mdx,
            tags: accepted,
        }
    }

    /// Notes the opening tag at `at..end`.
    fn enter(&mut self, at: usize, end: usize, self_closing: bool) {
        let Ok(index) = self.tags.binary_search_by_key(&at, |tag| tag.at) else {
            return;
        };
        // `/>` closes the element in JSX but not in HTML.
        if self_closing && self.mdx {
            return;
        }
        let open = &self.tags[index];
        let next = self.tags[index + 1..].iter().find(|t| t.name == open.name);
        match next {
            Some(close)
                if close.closing
                    && !self_closing
                    && !open.quoted
                    && !close.quoted
                    && (close.block <= at
                        || close.blanks == open.blanks
                        || (open.first && close.first)) =>
            {
                self.until = close.at;
            }
            _ => {
                self.doubt.get_or_insert(end);
            }
        }
    }
}

/// Which of `names` is the tag name at the start of `bytes`.
fn tag_name(bytes: &[u8], names: &[&str]) -> Option<usize> {
    names.iter().position(|name| {
        bytes
            .get(..name.len())
            .is_some_and(|tag| tag.eq_ignore_ascii_case(name.as_bytes()))
            && bytes.get(name.len()).is_some_and(|&b| tag_separator(b))
    })
}

/// Decodes the character references of an HTML attribute value. The flag tells
/// that parsers may disagree on the result.
pub(crate) fn decode_references(value: &str) -> (String, bool) {
    let mut out = String::with_capacity(value.len());
    let mut ambiguous = false;
    // Names seen so far and what they decode to.
    let mut names: HashMap<&str, String> = HashMap::new();
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let alphanumeric = |s: &str| s.bytes().take_while(u8::is_ascii_alphanumeric).count();
        if let Some(number) = rest.strip_prefix("&#") {
            let (radix, digits) = match number.strip_prefix(['x', 'X']) {
                Some(hex) => (16, hex),
                None => (10, number),
            };
            let length = digits.chars().take_while(|c| c.is_digit(radix)).count();
            if length > 0 {
                let code = u32::from_str_radix(&digits[..length], radix).unwrap_or(u32::MAX);
                // HTML reads these as Windows-1252, Markdown does not.
                ambiguous |= (0x80..0xa0).contains(&code);
                out.push(
                    char::from_u32(code)
                        .filter(|&c| c != '\0')
                        .unwrap_or(char::REPLACEMENT_CHARACTER),
                );
                // The semicolon is optional.
                rest = &digits[length..];
                rest = rest.strip_prefix(';').unwrap_or(rest);
                continue;
            }
        } else {
            let end = 1 + alphanumeric(&rest[1..]);
            let name = &rest[..end];
            // The Markdown parser knows the names. None is longer than this.
            let known = (2..40).contains(&end).then(|| {
                names.entry(name).or_insert_with(|| {
                    Parser::new(&format!("{name};"))
                        .filter_map(|event| match event {
                            Event::Text(text) => Some(text.into_string()),
                            _ => None,
                        })
                        .collect::<String>()
                })
            });
            if let Some(known) = known.filter(|known| !known.starts_with(name)) {
                if rest[end..].starts_with(';') {
                    out.push_str(known);
                    rest = &rest[end + 1..];
                    continue;
                }
                // Some names work without the semicolon, but never before `=`.
                ambiguous |= !rest[end..].starts_with('=');
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    (out, ambiguous)
}

/// Finds attribute values in an HTML fragment, skipping comments and, when
/// `raw` is given, the content of raw text elements. Unquoted values are never
/// editable. Returns whether the value of a wanted attribute is ambiguous.
pub(crate) fn html_attributes(
    body: &str,
    range: Range<usize>,
    quotes: usize,
    names: &[&str],
    mut raw: Option<&mut RawText>,
    out: &mut Vec<Link>,
) -> bool {
    let mut ambiguous = false;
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
        if let Some(raw) = &raw
            && range.start + i < raw.until
        {
            i = raw.until - range.start;
            continue;
        }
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
        let tag = i;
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
            // Consume the entire value even when the attribute is not requested.
            let quote = bytes.get(i).filter(|b| matches!(b, b'"' | b'\''));
            let start = i + usize::from(quote.is_some());
            let length = bytes[start..].iter().position(|b| match quote {
                Some(quote) => b == quote,
                None => b.is_ascii_whitespace() || *b == b'>',
            });
            let end = match (length, quote) {
                (Some(length), _) => start + length,
                (None, None) => bytes.len(),
                // The quote never ends, so neither does the tag.
                (None, Some(_)) => return true,
            };
            i = end + usize::from(quote.is_some());
            if !names
                .iter()
                .any(|key| name.eq_ignore_ascii_case(key.as_bytes()))
            {
                continue;
            }
            let value = &html[start..end];
            // JSX expressions, and characters HTML calls an error here.
            if quote.is_none()
                && (value.starts_with('{') || value.contains(['"', '\'', '`', '=', '<']))
            {
                ambiguous = true;
                continue;
            }
            let (url, unclear) = decode_references(value);
            ambiguous |= unclear;
            out.push(Link {
                editable: quote.is_some() && !unclear && url == value,
                range: range.start + start..range.start + end,
                url,
            });
        }
        if let Some(raw) = &mut raw
            && i < bytes.len()
        {
            raw.enter(range.start + tag, range.start + i, bytes[i - 1] == b'/');
        }
    }
    ambiguous
}

fn tag_separator(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>')
}

/// Signs that end the sentence and not the address before them.
const MARKDOWN_END: &str = ".,:;!?*_~";
const RST_END: &str = ".,:;!?*";

/// Finds URLs written as plain text. Template placeholders are skipped, and so
/// is an address of which only a part could be read. What is left of it, up to
/// the next space, may hold another address and is not read either: `unread` is
/// where that ends.
fn bare_urls(
    body: &str,
    range: Range<usize>,
    signs: &str,
    editable: bool,
    unread: &mut usize,
    out: &mut Vec<Link>,
) {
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
        let before = slice[..start].chars().next_back();
        let at = range.start + start;
        if at < *unread || before.is_some_and(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let end = rest
            .find(|c: char| !c.is_ascii_graphic() || "<>\"'`|{}\\^".contains(c))
            .unwrap_or(rest.len());
        // reST has no such links.
        if signs == MARKDOWN_END
            && let Some(until) = refused(body, at, at + end)
        {
            *unread = until;
            continue;
        }
        from = start + end;
        // What follows the URL, looking past this text event.
        let after = &body[range.start + start + end..];
        let mut chars = after.chars();
        let next = chars.next();
        let bracketed = before == Some('<');
        let whole = if bracketed {
            // Without its bracket, the rest is on the next line.
            next == Some('>')
        } else {
            let second = chars.next().unwrap_or(' ');
            let more = second.is_alphanumeric() || second == '_';
            let escaped = next == Some('\\') && !second.is_whitespace();
            let quoted = matches!(next, Some('"' | '\'')) && next == before && !more;
            let cell = end == rest.len() && next == Some('|');
            !escaped && !matches!(next, Some('<' | '{' | '>')) && (quoted || cell || is_end(after))
        };
        let url = if bracketed {
            &rest[..end]
        } else {
            trim_punctuation(&rest[..end], signs)
        };
        // `&nbsp;` may end the address and `&amp;` be a part of it.
        if !whole || has_reference(&rest[..end]) || url.contains(['*', '$']) {
            let left = after.find(char::is_whitespace).unwrap_or(after.len());
            *unread = at + end + left;
            continue;
        }
        if url.len() <= rest.len() - authority.len() {
            continue;
        }
        out.push(Link {
            range: at..at + url.len(),
            url: url.to_owned(),
            editable,
        });
    }
}

/// Where a link ends that Markdown refused for a space in its address, as in
/// `[x](https://a.b/c d)` or `[x]: https://a.b/c d`. The address goes on after
/// `end`, and nothing tells how far.
fn refused(body: &str, at: usize, end: usize) -> Option<usize> {
    let lead = body[..at].trim_end_matches(|c: char| c.is_whitespace() || c == '>');
    if body[lead.len()..at].matches('\n').count() > 1 {
        return None;
    }
    let (address, next) = (&body[at..end], &body[end..]);
    if lead.ends_with("](") {
        // With its own `)` the address is whole.
        let open = address.matches('(').count() >= address.matches(')').count();
        if !open || !next.starts_with(char::is_whitespace) {
            return None;
        }
        let close = end + next.find([')', '\n']).unwrap_or(next.len());
        let joined = body[close..].find(char::is_whitespace);
        return Some(joined.map_or(body.len(), |n| close + n));
    }
    let line = &next[..next.find('\n').unwrap_or(next.len())];
    if !lead.ends_with("]:") || !line.starts_with([' ', '\t']) || line.trim().is_empty() {
        return None;
    }
    // A label has at most 999 characters, and one with `^` is a footnote.
    let back = lead.bytes().rev().take(1002).position(|b| b == b'[')?;
    let label = lead.len() - 1 - back;
    // A definition starts its line, apart from the marks of a quote or a list.
    let mut before = lead.as_bytes()[..label].iter().rev();
    let starts = before
        .by_ref()
        .take_while(|b| **b != b'\n')
        .all(|b| b.is_ascii_whitespace() || b.is_ascii_digit() || b">-*+.)".contains(b));
    (starts && !lead[label..].starts_with("[^")).then_some(end + line.len())
}

/// Follows the tags that hold a command, typed text, output or a log.
fn count_code(html: &str, open: &mut usize) {
    let mut shown = String::new();
    let mut rest = html;
    while let Some((before, comment)) = rest.split_once("<!--") {
        shown.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    shown.push_str(rest);
    for tag in shown.split('<').skip(1) {
        let (name, closes) = tag.strip_prefix('/').map_or((tag, false), |t| (t, true));
        let end = name.find(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        let name = &name[..end.unwrap_or(name.len())];
        let names = ["code", "pre", "kbd", "samp", "tt", "var"];
        if names.iter().any(|n| name.eq_ignore_ascii_case(n)) {
            *open = if closes {
                open.saturating_sub(1)
            } else {
                *open + 1
            };
        }
    }
}

/// Whether the text has a character reference, such as `&amp;` or `&#38;`.
fn has_reference(text: &str) -> bool {
    text.split('&').skip(1).any(|rest| {
        let name = rest.trim_start_matches('#');
        let end = name.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
        end.len() < name.len() && end.starts_with(';')
    })
}

/// Whether only signs that close something come before the next space.
fn is_end(after: &str) -> bool {
    let sign = |c: char| {
        c.is_ascii_punctuation()
            || matches!(c, '\u{ab}' | '\u{bb}' | '\u{2010}'..='\u{205e}' | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{301f}' | '\u{ff01}'..='\u{ff0f}' | '\u{ff1a}'..='\u{ff20}' | '\u{ff3b}'..='\u{ff40}' | '\u{ff5b}'..='\u{ff65}')
    };
    let rest = after.trim_start_matches(sign);
    rest.chars().next().is_none_or(char::is_whitespace)
}

/// Drops trailing sentence punctuation and unmatched closing brackets.
fn trim_punctuation<'a>(mut url: &'a str, signs: &str) -> &'a str {
    let count = |sign: char| url.matches(sign).count();
    let mut round = count(')').saturating_sub(count('('));
    let mut square = count(']').saturating_sub(count('['));
    while let Some(last) = url.chars().next_back() {
        match last {
            ')' if round > 0 => round -= 1,
            ']' if square > 0 => square -= 1,
            _ if signs.contains(last) => {}
            _ => break,
        }
        url = &url[..url.len() - 1];
    }
    url
}
