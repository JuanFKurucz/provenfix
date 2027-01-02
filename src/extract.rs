//! Link extraction with exact byte positions.
//!
//! A link is *editable* only when the bytes in the file are literally the URL.
//! Links written with escapes, entities or without quotes in HTML are still
//! checked, never rewritten.

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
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
    /// Whether the address was found by scanning plain text.
    pub bare: bool,
    /// Whether `range` may be replaced to change the destination.
    pub editable: bool,
    /// Whether it is where readers may see no link: in a block that a site may
    /// show as code, in a statement of MDX, in a formula, or in the description of
    /// an image. Such a link is never edited or called broken, and never left out
    /// of the report.
    pub unseen: bool,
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
    if let Some(between) = scan.between_tags(source) {
        let mut more = links(&between.text, true, true);
        more.retain_mut(|link| {
            link.editable = false;
            let at = link.range.clone();
            // An address with a tag in it is not known.
            within(&between.read, at.start) && between.text.get(at.clone()) == scan.text.get(at)
        });
        found.extend(more);
        found = finish(found, 0);
    }
    scan.code.mark(&mut found);
    found
}

/// Extracts links from Markdown, ignoring code blocks and code spans.
pub fn markdown(source: &str) -> Vec<Link> {
    let mut found = links(source, false, true);
    if has_raw_text(source) {
        confirm(&mut found, links(source, false, false));
    }
    Code::new(source, source, false).mark(&mut found);
    found
}

/// Keeps a link editable only if another reading of the document agrees. What
/// one reading skips can move the point where the text after it is understood.
fn confirm(found: &mut [Link], other: Vec<Link>) {
    let agreed: HashSet<_> = other
        .into_iter()
        .filter(|link| link.editable)
        .map(|link| (link.range.start, link.url, link.bare))
        .collect();
    for link in found {
        link.editable &= agreed.contains(&(link.range.start, link.url.clone(), link.bare));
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
    // Addresses shown in a heading are part of its anchor and must stay.
    let mut heading = false;
    // Blockquote nesting, whose markers may sit inside a multi-line HTML tag.
    let mut quotes = 0usize;
    let mut definitions = Vec::new();
    for (name, def) in parser.reference_definitions().iter() {
        let span = def.span.clone();
        let after = after_ref_label(body, &span);
        definitions.push((label(name), destination(body, span, after, &def.dest)));
    }
    // Labels used by links, not only by images or in their descriptions.
    let (mut used, mut used_by_image) = (HashSet::new(), HashSet::new());
    let mut used_unseen = HashSet::new();
    // Depth of images, whose description shows no link.
    let mut images = 0usize;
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
        if matches!(event, Event::Text(_)) {
            if quiet == 0 && range.start >= raw.until {
                match &mut text {
                    Some(t) if t.end == range.start => t.end = range.end,
                    _ => {
                        if let Some(done) = text.replace(range) {
                            bare_urls(body, done, MARKDOWN_END, !heading, &mut unread, &mut links);
                        }
                    }
                }
            }
            continue;
        }
        if let Some(done) = text.take() {
            bare_urls(body, done, MARKDOWN_END, !heading, &mut unread, &mut links);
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
                    let of = match (images, image) {
                        (0, true) => &mut used_by_image,
                        (0, false) => &mut used,
                        _ => &mut used_unseen,
                    };
                    of.insert(label(&id));
                }
                quiet += 1;
                // Reference uses are checked once, at their definition.
                let real = range.start >= raw.until;
                if real && link_type == LinkType::Autolink {
                    let mut link = destination(body, range.clone(), Some(range.start), &dest_url);
                    link.unseen = images > 0;
                    link.editable &= !heading && !link.unseen;
                    links.push(link);
                }
                images += usize::from(image);
                // The link text ends at its last child; until a child is seen
                // it ends right after the opening `[` (or `![`).
                last_end = range.start + 1 + usize::from(image);
                open.push((real && link_type == LinkType::Inline).then_some((range, dest_url)));
            }
            Event::End(end @ (TagEnd::Link | TagEnd::Image)) => {
                quiet = quiet.saturating_sub(1);
                images = images.saturating_sub(usize::from(end == TagEnd::Image));
                if let Some(Some((element, dest))) = open.pop() {
                    // The destination follows the `](` that closes the text, not
                    // a `](` that happens to sit inside the title.
                    let after = body
                        .get(previous_end..element.end)
                        .is_some_and(|rest| rest.starts_with("]("))
                        .then_some(previous_end + 2);
                    let mut link = destination(body, element, after, &dest);
                    link.unseen = images > 0;
                    link.editable &= end == TagEnd::Link || !names_a_heading(&link.url);
                    link.editable &= !link.unseen;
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
        bare_urls(body, done, MARKDOWN_END, !heading, &mut unread, &mut links);
    }
    links.extend(definitions.into_iter().filter_map(|(name, mut link)| {
        // An image shows no heading, and without a use nothing is broken.
        if names_a_heading(&link.url) {
            link.editable &= used.contains(&name);
            if !used.contains(&name) && !used_by_image.contains(&name) {
                link.unseen = true;
                if !used_unseen.contains(&name) {
                    return None;
                }
            }
        }
        let at = link.range.start;
        let next = skipped.partition_point(|range| range.end <= at);
        let shown = skipped.get(next).is_none_or(|range| at < range.start);
        shown.then_some(link)
    }));
    if body.contains('$') {
        // Only for this, because a price may look like the start of a formula.
        let options = body_options() | Options::ENABLE_MATH;
        // GitHub is stricter than the parser: `$5 or ($6)` and `[$on]` are text.
        let formulas: Vec<_> = Parser::new_ext(body, options)
            .into_offset_iter()
            .filter(|(event, _)| matches!(event, Event::DisplayMath(_) | Event::InlineMath(_)))
            .map(|(_, range)| range)
            .filter(|range| {
                let before = body[..range.start].chars().next_back();
                let after = body[range.end..].chars().next();
                before.is_none_or(|c| c.is_whitespace() || "(|>*_".contains(c))
                    && !after.is_some_and(|c| c.is_alphanumeric() || "_{(".contains(c))
            })
            .collect();
        for link in &mut links {
            let at = link.range.start;
            let next = formulas.partition_point(|range| range.end <= at);
            if formulas.get(next).is_some_and(|range| range.start <= at) {
                link.unseen = true;
                link.editable = false;
            }
        }
    }
    if let Some(from) = raw.doubt {
        for link in links.iter_mut().filter(|l| l.range.start >= from) {
            link.editable = false;
        }
    }
    finish(links, bom)
}

/// What a site shows as code, or does not show at all, although a Markdown
/// parser reads it as text. Links and anchors both use this answer.
#[derive(Clone, Default)]
pub(crate) struct Code {
    /// The `highlight` blocks of Jekyll and Hugo. A tag in a code sample of
    /// Markdown is an example here.
    blocks: Vec<Range<usize>>,
    /// The same, if a tag in a sample starts or ends a block too. A site may read
    /// its tags before the Markdown.
    maybe: Vec<Range<usize>>,
    /// Where a block starts that has no end.
    open: Option<usize>,
    /// The `import` and `export` statements of MDX.
    statements: Vec<Range<usize>>,
}

impl Code {
    /// `text` is the source without the comments of MDX, at the same positions.
    fn new(source: &str, text: &str, mdx: bool) -> Self {
        let mut code = Self::default();
        if text.contains("highlight") {
            (code.maybe, _) = highlighted(text, &[]);
            (code.blocks, code.open) = highlighted(text, &samples(text));
        }
        if mdx {
            code.statements = statements(source);
        }
        code
    }

    /// Whether a part of the text at `range` is in a `highlight` block.
    pub(crate) fn has_block(&self, range: &Range<usize>) -> bool {
        let next = self.blocks.partition_point(|b| b.end <= range.start);
        self.blocks.get(next).is_some_and(|b| b.start < range.end)
    }

    /// Whether the text at `at` may be code that only a site generator knows.
    fn hides(&self, at: usize) -> bool {
        let known = [&self.blocks, &self.maybe, &self.statements];
        // Without an end, nobody can tell what the rest is.
        known.iter().any(|ranges| within(ranges, at)) || self.open.is_some_and(|open| at >= open)
    }

    fn mark(&self, links: &mut [Link]) {
        for link in links {
            let at = link.range.start;
            link.unseen |= within(&self.blocks, at) || within(&self.statements, at);
            link.editable &= !self.hides(link.range.start);
        }
    }
}

/// The blocks between the `highlight` tags that are not in `samples`, and where
/// one without an end starts.
fn highlighted(source: &str, samples: &[Range<usize>]) -> (Vec<Range<usize>>, Option<usize>) {
    let (offset, body) = strip_front(source);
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
    let (mut blocks, mut open) = (Vec::new(), None);
    let mut last = 0;
    for (at, _) in body.match_indices('{') {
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
        let at = at + offset;
        match (open, end) {
            _ if within(samples, at) => {}
            (None, false) => open = Some(at),
            (Some(from), true) => {
                blocks.push(from..at);
                open = None;
            }
            _ => {}
        }
    }
    (blocks, open)
}

/// Whether one of the ranges, which are in order, has `at` in it.
pub(crate) fn within(ranges: &[Range<usize>], at: usize) -> bool {
    let next = ranges.partition_point(|range| range.end <= at);
    ranges.get(next).is_some_and(|range| range.start <= at)
}

/// The fenced code blocks and code spans, whose tags are only shown.
fn samples(source: &str) -> Vec<Range<usize>> {
    let (offset, body) = strip_front(source);
    let sample = |(event, range): (Event, Range<usize>)| {
        let fenced = matches!(
            event,
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_)))
        );
        (fenced || matches!(event, Event::Code(_)))
            .then(|| range.start + offset..range.end + offset)
    };
    let events = Parser::new_ext(body, body_options()).into_offset_iter();
    events.filter_map(sample).collect()
}

/// The `import` and `export` statements of MDX.
fn statements(source: &str) -> Vec<Range<usize>> {
    let mut code = Vec::new();
    let (mut at, body) = strip_front(source);
    let (mut start, mut statement) = (true, false);
    // The marks of an open code block, whose lines are no statements.
    let mut fence = "";
    for line in body.split_inclusive('\n') {
        let blank = is_blank(line);
        // It may be in a list or a quote.
        let mark = |c: char| c.is_whitespace() || c.is_ascii_digit() || "-*+>.)".contains(c);
        let text = line.trim_start_matches(mark).trim_end();
        let marker = text.bytes().next().unwrap_or_default();
        let marks = run_length(text.as_bytes(), marker);
        if !statement
            && fence.is_empty()
            && marks >= 3
            && (marker == b'~' || (marker == b'`' && !text[marks..].contains('`')))
        {
            fence = &text[..marks];
        } else if marks == text.len() && !fence.is_empty() && text.starts_with(fence) {
            fence = "";
        }
        let opens =
            fence.is_empty() && (line.starts_with("import ") || line.starts_with("export "));
        statement = !blank && (statement || (start && opens));
        if statement {
            code.push(at..at + line.len());
        }
        start = blank;
        at += line.len();
    }
    code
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
    pub(crate) code: Code,
    /// Only from [`Scan::between_tags`]: the lines of HTML blocks that are surely
    /// Markdown, and the start of the first one that is not.
    read: Vec<Range<usize>>,
    unread: usize,
}

impl Scan {
    pub(crate) fn new(source: &str, mdx: bool) -> Self {
        let mut ids = Vec::new();
        let mut doubt = Vec::new();
        let text = scan(source, mdx, &mut ids, &mut doubt);
        let code = Code::new(source, &text, mdx);
        Self {
            text,
            ids,
            doubt,
            code,
            read: Vec::new(),
            unread: usize::MAX,
        }
    }

    /// The same text with Markdown in place of its HTML blocks, if it has any. MDX
    /// reads Markdown between tags, and the Markdown parser does not. From the
    /// first block that is not certain, only the headings of the blocks are left.
    pub(crate) fn between_tags(&self, source: &str) -> Option<Self> {
        let (offset, body) = strip_front(&self.text);
        let mut out = self.text.clone().into_bytes();
        let (mut read, mut unread, mut certain) = (Vec::new(), usize::MAX, true);
        for (event, range) in Parser::new_ext(body, body_options()).into_offset_iter() {
            let text = &body[range.clone()];
            if let Event::Start(Tag::Paragraph) = event {
                // What it opens may go on after an empty line.
                let count = |part: &str| text.matches(part).count();
                certain &= count("{") == count("}")
                    && count("`") % 2 == 0
                    && count("\"") % 2 == 0
                    && count("\"}\"") + count("'}'") == 0
                    && count("<code") == count("</code");
            }
            if !matches!(event, Event::Start(Tag::HtmlBlock)) {
                continue;
            }
            let mut at = range.start + offset;
            let tags = certain.then(|| tags(text, &source.as_bytes()[at..]));
            let tags = tags.flatten();
            certain = tags.is_some();
            for tag in tags.into_iter().flatten() {
                let tag = &mut out[at + tag.start..at + tag.end];
                let shown = tag.iter_mut().filter(|b| !b.is_ascii_whitespace());
                shown.for_each(|b| *b = 0);
            }
            for line in text.split_inclusive('\n') {
                let end = at + line.len();
                let bytes = &mut out[at..end];
                let marks = line.trim_start_matches([' ', '\t', '>']);
                let level = run_length(marks.as_bytes(), b'#');
                let heading = (1..=6).contains(&level) && marks[level..].starts_with([' ', '\t']);
                let margin = line.len() - line.trim_start().len();
                let indented = margin > 3 || line[..margin].contains('\t');
                if certain && !(heading && indented) {
                    // A line of tags ends a paragraph. Dots keep the other lines
                    // as they are, and start no Markdown construct.
                    let only = bytes.iter().all(|b| *b == 0 || b.is_ascii_whitespace());
                    let filler = if only { b' ' } else { b'.' };
                    let blank = bytes.iter_mut().filter(|b| **b == 0);
                    blank.for_each(|b| *b = filler);
                    read.push(at..end);
                } else {
                    unread = unread.min(at);
                    if heading {
                        // The parser takes it for code if it is indented.
                        bytes[..line.trim_end().len()].rotate_left(margin);
                    } else {
                        let shown = bytes.iter_mut().filter(|b| !b.is_ascii_whitespace());
                        shown.for_each(|b| *b = b' ');
                    }
                }
                at = end;
            }
        }
        (!read.is_empty() || unread < usize::MAX).then(|| Self {
            text: String::from_utf8(out).expect("whole characters were replaced"),
            ids: Vec::new(),
            doubt: self.doubt.clone(),
            code: self.code.clone(),
            read,
            unread,
        })
    }

    /// Whether a heading at `at` may be no heading, or have another number.
    pub(crate) fn is_unread(&self, at: usize) -> bool {
        at >= self.unread && !within(&self.read, at)
    }

    /// Whether the text at `at` may not be on the page.
    pub(crate) fn may_hide(&self, at: usize) -> bool {
        self.in_doubt(at) || self.code.hides(at)
    }

    fn in_doubt(&self, at: usize) -> bool {
        within(&self.doubt, at)
    }
}

/// The tags of an HTML block, if nothing in it may be code. `source` is the
/// original text from there on, with the real names of the tags.
fn tags(text: &str, source: &[u8]) -> Option<Vec<Range<usize>>> {
    // In a quote, the `>` of the next line does not end a tag.
    let uncertain = |line: &str| {
        line.starts_with("import ")
            || line.starts_with("export ")
            || line.trim_start().starts_with('>')
    };
    if text.contains(['{', '}', '`', '~']) || text.lines().any(uncertain) {
        return None;
    }
    let (mut tags, mut i) = (Vec::new(), 0);
    while let Some(found) = text[i..].find('<') {
        let at = i + found;
        i = at + 1;
        if !text[i..].starts_with(|c: char| c.is_ascii_alphabetic() || "/>!?".contains(c)) {
            continue;
        }
        let code = ["code", "pre", "script", "style", "textarea", "title"];
        if tag_name(&source[i..], &code).is_some() {
            return None;
        }
        i = at + tag_end(&text.as_bytes()[at..])?;
        tags.push(at..i);
    }
    Some(tags)
}

/// The length of the tag at the start of `bytes`, if its form is certain.
fn tag_end(bytes: &[u8]) -> Option<usize> {
    let mut i = 1;
    loop {
        match *bytes.get(i)? {
            b'>' => return Some(i + 1),
            quote @ (b'"' | b'\'') if bytes[..i].trim_ascii_end().ends_with(b"=") => {
                i += 1 + bytes[i + 1..].iter().position(|&b| b == quote)?;
            }
            b if b.is_ascii_whitespace() || b.is_ascii_alphanumeric() => {}
            b'/' | b'=' | b'-' | b'_' | b':' | b'.' | b'$' => {}
            _ => return None,
        }
        i += 1;
    }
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

fn scan(source: &str, mdx: bool, ids: &mut Vec<usize>, doubt: &mut Vec<Range<usize>>) -> String {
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
            if let Some((marker, length, depth)) = fence
                && quotes >= depth
            {
                let run = run_length(quoted.as_bytes(), marker);
                if run >= length && quoted[run..].trim().is_empty() {
                    fence = None;
                }
                i += line.len();
                quoting = Quoting::new(i);
                continue;
            }
            fence = None;
            let text = line.trim_start_matches(|c: char| {
                c.is_ascii_digit() || matches!(c, ' ' | '\t' | '>' | '-' | '*' | '+' | '.' | ')')
            });
            prefix = line.len() - text.len();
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
                // In MDX a capital makes the name a component, and `/>` closes
                // every element.
                if !destination
                    && tag_name(
                        &bytes[i..],
                        &["script", "style", "textarea", "title", "pre"],
                    )
                    .is_some()
                    && (bytes[i].is_ascii_uppercase() || closes_itself(&bytes[i..]))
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

/// Whether the tag whose name starts `bytes` ends with `/>`.
fn closes_itself(bytes: &[u8]) -> bool {
    let (mut quote, mut previous) = (None, b' ');
    // shortcut: a longer tag counts as open, raise it if one turns up.
    for &byte in bytes.iter().take(1000) {
        match byte {
            _ if quote == Some(byte) => quote = None,
            _ if quote.is_some() => {}
            b'"' | b'\'' | b'`' => quote = Some(byte),
            b'>' => return previous == b'/',
            _ => {}
        }
        previous = byte;
    }
    false
}

/// Hugo skips empty lines before front matter. A no-break space is text.
pub(crate) fn skip_blank_lines(source: &str) -> &str {
    let blank = source
        .split_inclusive('\n')
        .take_while(|line| line.trim_ascii().is_empty());
    &source[blank.map(str::len).sum::<usize>()..]
}

/// The end of the YAML or TOML frontmatter, or `start` if there is none.
fn frontmatter_end(source: &str, start: usize) -> usize {
    // Hugo also reads JSON.
    if source[start..].starts_with("{\n") || source[start..].starts_with("{\r\n") {
        let mut end = start;
        for line in source[start..].split_inclusive('\n') {
            end += line.len();
            if line.trim_end() == "}" {
                return end;
            }
        }
        return start;
    }
    let rest = skip_blank_lines(&source[start..]);
    let mut end = source.len() - rest.len();
    let mut lines = rest.split_inclusive('\n');
    let Some(open) = lines
        .next()
        .filter(|l| matches!(l.trim_end(), "---" | "+++"))
    else {
        return start;
    };
    // A rule is followed by an empty line, frontmatter is not.
    if lines.clone().next().is_none_or(is_blank) {
        return start;
    }
    end += open.len();
    for line in lines {
        end += line.len();
        let line = line.trim_end();
        if line == open.trim_end() || (line == "..." && open.starts_with('-')) {
            return end;
        }
    }
    start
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
    // End of the last plain address that was skipped.
    let mut unread = 0;
    // Indentation of a target whose address starts on the next line, and whether
    // options may follow the address.
    let mut target: Option<(usize, bool)> = None;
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
            (doctest, code, target) = (false, false, None);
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
        doctest |= trimmed.starts_with(">>>");
        if doctest {
            continue;
        }
        let next = lines.peek().copied().unwrap_or_default();
        let mut item = trimmed;
        while let Some(rest) = after_bullet(item) {
            item = rest;
        }
        // Other marks count only before a directive, because prose has them too.
        let start_of = |rest: &str| column(&line[..line.trim_end().len() - rest.len()]);
        let mut indent = start_of(item);
        // Where the text around a sample starts. The sample is right of it.
        let mut around = indent;
        let mut marked = false;
        if let Some((mark, rest)) = before_directive(item) {
            // What belongs to a field is only right of its mark.
            let field = mark.find(':').map(|from| &item[from..]);
            indent = start_of(field.unwrap_or(rest));
            around = match field {
                Some(_) => field_text(&body[offset..], indent),
                None => indent,
            };
            marked = true;
            item = rest;
        }
        if let Some(markup) = explicit_markup(item) {
            let (name, kind) = directive(markup);
            if RST_CODE.iter().any(|code| code.eq_ignore_ascii_case(name)) {
                literal = Some(around);
                if name.eq_ignore_ascii_case("raw") && kind.trim().eq_ignore_ascii_case("html") {
                    let content: usize = body[offset..]
                        .split_inclusive('\n')
                        .take_while(|l| l.trim().is_empty() || indentation(l) > around)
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
            } else if marked && !kind.trim().is_empty() && opens_a_sample(kind) {
                literal = Some(around);
                expected = true;
            }
        } else if opens_a_sample(trimmed) {
            literal = Some(indent);
            expected = true;
        }
        let opened = target.take();
        let markup = explicit_markup(item).unwrap_or_default();
        // Only an image has options. All lines of a `.. _name:` are its address,
        // and so are those of a `__` or a `:target:`.
        let anonymous = item.split_whitespace().next() == Some("__");
        let options = !(anonymous || markup.starts_with('_') || target_option(line).is_some());
        let (outer, options) = opened.unwrap_or((indent, options));
        // The rest of a wrapped address is on the next line.
        let wrapped = !next.trim().is_empty()
            && indentation(next) > outer
            && !(options && is_option(next.trim()));
        let label = item == "__" || (markup.starts_with('_') && item.ends_with(':'));
        let image = image_argument(markup).is_some_and(str::is_empty);
        if wrapped && (label || image || target_option(line).is_some_and(str::is_empty)) {
            target = Some((indent, options));
            continue;
        }
        if wrapped && (anonymous || opened.is_some()) {
            literal = Some(outer);
            continue;
        }
        if let Some(at) = rst_destination(line, item, opened.is_some()) {
            let url = line[at..].trim_end();
            let plain = |c: char| c.is_ascii_graphic() && !"<>\"`{}\\*$".contains(c);
            if !wrapped && url.chars().all(plain) {
                links.push(Link {
                    range: start + at..start + at + url.len(),
                    url: url.to_owned(),
                    bare: false,
                    editable: !in_table,
                    unseen: false,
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
        let editable = !title && !in_table;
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
        // A backslash says that the address is no link, unless it is itself escaped.
        let found = links.split_off(first);
        links.extend(found.into_iter().filter(|link| {
            let before = &body[..link.range.start];
            (before.len() - before.trim_end_matches('\\').len()) % 2 == 0
        }));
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
    rest.starts_with([' ', '\t']).then(|| rest.trim_start())
}

/// The mark before a directive on the same line, such as `a.`, `(1)` or
/// `:Example:`, and the directive.
fn before_directive(line: &str) -> Option<(&str, &str)> {
    let (at, _) = line.match_indices("..").find(|&(at, _)| {
        line[..at].ends_with([' ', '\t']) && explicit_markup(&line[at..]).is_some()
    })?;
    let mark = line[..at].trim_end();
    // The name of a field may have spaces.
    let (before, after) = match (mark.find(':'), mark.rfind(':')) {
        (Some(from), Some(to)) if from < to => (&mark[..from], &mark[to + 1..]),
        _ => (mark, ""),
    };
    let number = |word: &str| {
        let word = word.strip_prefix('(').unwrap_or(word);
        word.strip_suffix(['.', ')']).is_some_and(|n| {
            !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '#')
        })
    };
    before
        .split_whitespace()
        .chain(after.split_whitespace())
        .all(|word| ["-", "*", "+"].contains(&word) || number(word))
        .then(|| (mark, &line[at..]))
}

/// What follows the two dots of a directive, a target or a comment.
fn explicit_markup(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("..")?;
    rest.starts_with([' ', '\t']).then(|| rest.trim_start())
}

/// The name of a directive and what follows its colons. There may be a space
/// before the colons, and `.. |name| image:: url` defines a substitution.
fn directive(markup: &str) -> (&str, &str) {
    let text = markup
        .strip_prefix('|')
        .and_then(|rest| rest.split_once("| ").or_else(|| rest.split_once("|\t")))
        .map_or(markup, |(_, rest)| rest.trim_start());
    let (name, rest) = text.split_once("::").unwrap_or_default();
    (name.trim_end(), rest)
}

/// Whether a line ends with `::`, and no backslash before it takes its meaning away.
fn opens_a_sample(line: &str) -> bool {
    line.trim_end()
        .strip_suffix("::")
        .is_some_and(|text| (text.len() - text.trim_end_matches('\\').len()) % 2 == 0)
}

/// The options of an image and of a figure.
const RST_OPTIONS: &[&str] = &[
    "align", "alt", "class", "figclass", "figname", "figwidth", "height", "loading", "name",
    "scale", "target", "width",
];

/// Whether a line sets an option of an image, such as `:alt: text`. Any other
/// line may be the rest of an address, as `:8080/path` is.
fn is_option(line: &str) -> bool {
    line.strip_prefix(':')
        .and_then(|rest| rest.split_once(':'))
        .is_some_and(|(name, value)| {
            RST_OPTIONS.iter().any(|o| o.eq_ignore_ascii_case(name))
                && (value.is_empty() || value.starts_with([' ', '\t']))
        })
}

/// What follows the `:target:` of an image. At the margin or after the mark of
/// a list it is a field, whose text may be a sentence.
fn target_option(line: &str) -> Option<&str> {
    let (name, rest) = line.trim().split_at_checked(":target:".len())?;
    (line.starts_with([' ', '\t']) && name.eq_ignore_ascii_case(":target:")).then_some(rest)
}

/// What follows the colons of an image or a figure. The case of the name does
/// not matter.
fn image_argument(markup: &str) -> Option<&str> {
    let (name, rest) = directive(markup);
    ["image", "figure"]
        .iter()
        .any(|image| image.eq_ignore_ascii_case(name))
        .then_some(rest)
}

/// The column where the text of a line starts.
fn indentation(line: &str) -> usize {
    column(&line[..line.len() - line.trim_start().len()])
}

/// The column after a text at the start of a line. A tab goes to the next
/// multiple of 8.
fn column(text: &str) -> usize {
    text.chars()
        .fold(0, |at, c| if c == '\t' { at / 8 * 8 + 8 } else { at + 1 })
}

/// The column of the text of a field that starts with a sample, if there is text
/// after the sample, and otherwise the column of the field.
fn field_text(after: &str, field: usize) -> usize {
    let mut columns = after
        .split_inclusive('\n')
        .filter(|line| !line.trim().is_empty())
        .map(indentation)
        .take_while(|&at| at > field);
    let sample = columns.next().unwrap_or(field);
    columns.min().filter(|&text| text < sample).unwrap_or(field)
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
    let markup = explicit_markup(text).unwrap_or_default();
    let spaced = |rest: &str| rest.starts_with([' ', '\t']);
    let explicit = target
        || markup.starts_with('_')
        || image_argument(markup).is_some_and(spaced)
        || target_option(line).is_some_and(spaced)
        || text.strip_prefix("__").is_some_and(spaced);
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
pub(crate) fn label(name: &str) -> String {
    // Only both ways make `ẞ` and `SS` equal.
    let fold = |word: &str| word.to_lowercase().to_uppercase();
    let words: Vec<_> = name.split_whitespace().map(fold).collect();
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
        bare: false,
        editable: !range.is_empty() && &body[range.clone()] == dest,
        unseen: false,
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
            // A browser drops the line breaks of an address. The markers of a quote
            // are no part of it either, and they are blank in `bytes`.
            let wrapped = quotes > 0 && value.contains('\n') && names.contains(&"href");
            let (url, unclear) = if wrapped {
                let text = String::from_utf8_lossy(&bytes[start..end]);
                decode_references(&text.lines().map(str::trim_start).collect::<String>())
            } else {
                decode_references(value)
            };
            ambiguous |= unclear;
            out.push(Link {
                bare: false,
                editable: quote.is_some() && !unclear && url == value,
                unseen: false,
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
            // A reST role can follow the closing backtick without a space.
            let role = signs == RST_END && after.starts_with("`:");
            !escaped
                && !matches!(next, Some('<' | '{' | '>'))
                && (quoted || cell || role || is_end(after))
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
            bare: true,
            editable,
            unseen: false,
        });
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
