//! Whether a proposed repair passes the checks of its place and its target.
//!
//! The rest of the crate lists what is known to be code, a comment or another
//! page. This lists what is known to be plain text. A repair needs both: what
//! nobody thought of costs a repair here, and not a document.

use crate::extract::{Link, body_options, label, skip_blank_lines, strip_bom, strip_front, within};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

type Doubt = Option<&'static str>;

const OLD_ADDRESS: &str = "the text of the link shows the old address";

/// Links that show their destination, in source order, and the definitions
/// that even one such link uses.
#[derive(Debug, Default)]
struct Shown {
    links: Vec<Range<usize>>,
    labels: HashSet<String>,
}

/// GitHub allows this many open `(` in an address, and the parser one more.
const MAX_BRACKETS: usize = 32;

/// Lines without an empty line between them.
#[derive(Debug)]
struct Block {
    range: Range<usize>,
    doubt: Doubt,
    /// It has a `|` or a line like `:--`, so each line may be the row of a table.
    rows: bool,
}

/// What one reading of a document says about all repairs that touch it.
#[derive(Debug, Default)]
pub(crate) struct Page {
    blocks: Vec<Block>,
    /// Where the first line starts that may not be plain Markdown.
    unknown: Option<usize>,
    /// The headings, by their letters and digits.
    headings: HashMap<String, Vec<String>>,
    /// The words of the text, without those of links to an anchor.
    words: HashSet<String>,
    /// The names of the definitions that a link in plain text uses.
    labels: HashSet<String>,
    /// Where the definitions start. Of two with one name only the first counts.
    definitions: HashSet<usize>,
    shown: Shown,
    /// Text to search for a displayed address, regardless of which target it names.
    rst_text: String,
    rst_shown: Mutex<HashMap<String, bool>>,
    /// Interpreted text between single backticks, whatever its role.
    rst_interpreted: Vec<Range<usize>>,
    /// The lines of reST targets, and where the destination of each one starts.
    rst_targets: Vec<(Range<usize>, usize)>,
}

impl Page {
    pub(crate) fn new(source: &str, rst: bool) -> Self {
        if rst {
            Self::rst(source)
        } else {
            Self::markdown(source)
        }
    }

    fn markdown(source: &str) -> Self {
        let bom = strip_bom(source).0;
        let (front, body) = strip_front(source);
        let mut shown = Shown::default();
        let (fences, uses, definitions) = parse(body, front, &mut shown);
        let mut page = Self {
            unknown: (!plain_front(&source[bom..front], body)).then_some(0),
            definitions,
            shown,
            ..Self::default()
        };
        let mut at = front;
        let mut previous = "";
        // The lines since the last empty line, and whether a footnote goes on.
        let (mut lines, mut footnote) = (0, false);
        // Whether one of these lines looks like a definition.
        let mut defined = false;
        for whole in body.split_inclusive('\n') {
            let line = whole.trim_end_matches(['\n', '\r']);
            let start = at;
            at += whole.len();
            let next = fences.partition_point(|(range, _)| range.end <= start);
            let fence = fences.get(next).filter(|(range, _)| range.start < at);
            if let Some((_, known)) = fence {
                if !known {
                    page.unknown.get_or_insert(start);
                }
                page.blocks.push(Block {
                    range: start..at,
                    doubt: Some("it is in a code block"),
                    rows: false,
                });
                page.end_block(at);
                (previous, lines, defined) = ("", 0, false);
                continue;
            }
            if !is_plain(line) {
                page.unknown.get_or_insert(start);
            }
            if line.trim().is_empty() {
                if lines == 1 && is_mark(previous) {
                    page.unknown.get_or_insert(start);
                }
                (previous, lines, defined) = ("", 0, false);
                page.end_block(at);
                continue;
            }
            footnote = after_marks(line).starts_with("[^") || (footnote && line.starts_with(' '));
            // An item or a heading starts another paragraph.
            if starts_block(line) {
                page.end_block(start);
            }
            // A sign that is common in text, but may be a formula or an escape.
            let odd = line.contains(['$', '\\']) || line.matches('`').count() % 2 == 1;
            let doubt = odd.then_some("the paragraph has a sign that may change its meaning");
            let doubt = doubt.or(footnote.then_some("a footnote may not be shown"));
            // GitHub takes these for text, and what follows them too.
            let text = after_marks(line).trim_end();
            let under = line.trim_matches([' ', '>']);
            defined |= text.contains("]:");
            let ruled = !under.is_empty() && under.chars().all(|c| c == '-');
            let text_on_github = ["[ ]", "[x]", "[X]"].contains(&text)
                || (defined && (ruled || line.matches('(').count() > MAX_BRACKETS));
            let doubt = doubt.or(text_on_github.then_some("GitHub may show its lines as text"));
            let aligns = text.contains(":-") || text.contains("-:");
            let rows = line.contains('|') || (aligns && text.chars().all(|c| ":- ".contains(c)));
            page.add_line(start..at, doubt, rows);
            page.read_words(line);
            let underline = line.trim_end();
            let is_rule = |c| !underline.is_empty() && underline.chars().all(|x| x == c);
            if let Some(text) = heading(line) {
                page.add_heading(text);
            } else if is_rule('=') || is_rule('-') {
                page.add_heading(previous);
            }
            previous = line;
            lines += 1;
        }
        let known = |(at, name): (usize, String)| {
            let block = page.block_at(at)?;
            let plain = page
                .unknown
                .is_none_or(|unknown| unknown >= block.range.end);
            (plain && block.doubt.is_none()).then_some(name)
        };
        page.labels = uses.into_iter().filter_map(known).collect();
        page
    }

    /// In reST, what a directive holds is indented. So only text at the margin
    /// is certain, and lines that hold nothing but a target.
    fn rst(source: &str) -> Self {
        let (mut at, body) = strip_bom(source);
        let mut page = Self {
            rst_interpreted: rst_interpreted(source),
            ..Self::default()
        };
        let mut ranges = page.rst_interpreted.iter();
        let mut next = ranges.next();
        let mut start = 0;
        for part in source.split('`') {
            let end = start + part.len();
            let after = &source[end..];
            let before = &source[..start];
            let literal = before.ends_with("``") && after.starts_with("``");
            let paired = next.is_some_and(|range| range.contains(&start));
            if next.is_some_and(|range| range.end == end) {
                next = ranges.next();
            }
            let name = paired && (after.starts_with("`_") || after.starts_with("`: "));
            let text = match part.rsplit_once('<') {
                Some((label, url))
                    if !label.trim().is_empty()
                        && url.ends_with('>')
                        && after.starts_with("`_") =>
                {
                    label
                }
                _ => part,
            };
            if name {
                page.shown.links.push(start..start + text.len());
            }
            // A scheme outside backquotes marks an address we can edit independently.
            let text = text.replace('\\', "").to_ascii_lowercase();
            if paired || literal {
                for word in text.split_inclusive(char::is_whitespace) {
                    let start = word.find(char::is_alphanumeric).unwrap_or(0);
                    page.rst_text.push_str(&word[..start]);
                    page.rst_text.push_str(rst_address(&word[start..]));
                }
            } else {
                page.rst_text.push_str(&text);
            }
            page.rst_text.push(' ');
            start = end + 1;
        }
        // After `::`, lines that all start with the same sign are code too.
        let mut literal = false;
        for whole in body.split_inclusive('\n') {
            let line = whole.trim_end_matches(['\n', '\r']);
            let start = at;
            at += whole.len();
            if line.trim().is_empty() {
                page.end_block(at);
                continue;
            }
            let signs = ["::", "..", "``", ":`", "`:", "{", "}", "|", "\\", "\t"];
            let text = line.starts_with(|c: char| c.is_alphanumeric() || c == '`')
                && !signs.iter().any(|sign| line.contains(sign));
            let target = line.starts_with(".. _")
                && line.contains(": http")
                && !line.contains(['{', '}', '|', '\\', '\t']);
            let quoted = literal && line.starts_with('`');
            let doubt = (!text && !target || quoted)
                .then_some("only text at the margin is sure to be prose");
            page.add_line(start..at, doubt, false);
            if line.starts_with(".. _") || line.starts_with("__ ") {
                let end = match line {
                    _ if line.starts_with("__ ") => "__ ",
                    _ if line.starts_with(".. _`") => "`: ",
                    _ => ": ",
                };
                let rest = line.split_once(end).map_or("", |(_, rest)| rest);
                let url = start + line.len() - rest.trim_start().len();
                page.rst_targets.push((start..at, url));
            }
            literal = line.trim_end().ends_with("::") || quoted;
        }
        page
    }

    /// The next line starts another block.
    fn end_block(&mut self, at: usize) {
        self.blocks.push(Block {
            range: at..at,
            doubt: None,
            rows: false,
        });
    }

    fn add_line(&mut self, line: Range<usize>, doubt: Doubt, rows: bool) {
        match self.blocks.last_mut() {
            Some(block) if block.range.end == line.start => {
                block.range.end = line.end;
                block.doubt = block.doubt.or(doubt);
                block.rows |= rows;
            }
            _ => self.blocks.push(Block {
                range: line,
                doubt,
                rows,
            }),
        }
    }

    fn read_words(&mut self, line: &str) {
        let part = |c: char| c.is_alphanumeric() || "-_".contains(c);
        let mut before = ' ';
        for piece in line.split_inclusive(|c| !part(c)) {
            let word = piece.trim_end_matches(|c| !part(c));
            if !word.is_empty() && before != '#' && !self.words.contains(word) {
                self.words.insert(word.to_owned());
            }
            before = piece.chars().next_back().unwrap_or(' ');
        }
    }

    fn add_heading(&mut self, text: &str) {
        let text = text.trim();
        let list = self.headings.entry(letters(text)).or_default();
        list.push(text.to_owned());
    }

    fn block_at(&self, at: usize) -> Option<&Block> {
        let next = self.blocks.partition_point(|b| b.range.end <= at);
        self.blocks.get(next).filter(|b| b.range.start <= at)
    }

    /// Why readers may not be able to follow this link. Nothing
    /// from the start of the document to the end of its paragraph may be unknown.
    pub(crate) fn doubt_of_place(&self, source: &str, link: &Link, rst: bool) -> Doubt {
        let range = &link.range;
        let links = &self.shown.links;
        let next = links.partition_point(|link| link.end <= range.start);
        if links.get(next).is_some_and(|r| r.start <= range.start) {
            return Some(OLD_ADDRESS);
        }
        let Some(block) = self.block_at(range.start) else {
            return Some("its place in the document is not clear");
        };
        if self.unknown.is_some_and(|at| at < block.range.end) {
            return Some("the page has something before it that may not be plain Markdown");
        }
        let (Some(before), Some(url), Some(after)) = (
            source.get(block.range.start..range.start),
            source.get(range.clone()),
            source.get(range.end..block.range.end),
        ) else {
            return Some("its place in the document is not clear");
        };
        if rst {
            let embedded = before.ends_with('<')
                && after.strip_prefix(">`_").is_some_and(|rest| {
                    let tail = rest.strip_prefix('_').unwrap_or(rest);
                    !tail.starts_with(|c: char| c == '_' || c.is_alphanumeric())
                });
            if link.bare && !embedded && within(&self.rst_interpreted, range.start) {
                return Some("the address is in interpreted text");
            }
            let targets = &self.rst_targets;
            let next = targets.partition_point(|(line, _)| line.end <= range.start);
            let target = targets
                .get(next)
                .filter(|(line, _)| line.start <= range.start);
            // The name of a target can be an address too.
            if let Some((_, url)) = target
                && (*url != range.start
                    || !after.lines().next().unwrap_or_default().trim().is_empty())
            {
                return Some("the address is only part of the target");
            }
            if (target.is_some() || embedded) && self.rst_shows(url) {
                return Some(OLD_ADDRESS);
            }
        }
        if block.doubt.is_some() || rst {
            return block.doubt;
        }
        if url.matches('(').count() > MAX_BRACKETS {
            return Some("GitHub may not read an address with so many brackets");
        }
        if link.bare {
            return Some(if before.ends_with("](") {
                "the address after ]( is plain text"
            } else {
                "it is not written as a plain Markdown link"
            });
        }
        let (before, after) = match before.strip_suffix('<') {
            Some(before) => (before, after.strip_prefix('>')),
            None => (before, Some(after)),
        };
        if let Some(name) = before.trim_end_matches(' ').strip_suffix("]:") {
            // A label has at most 999 characters.
            let mut last = name.char_indices().rev().take(1000);
            let name = last.find(|(_, c)| *c == '[').and_then(|(at, _)| {
                let line = name[..at].trim_end_matches(' ');
                (line.is_empty() || line.ends_with('\n')).then(|| (&name[at + 1..], at))
            });
            return match name {
                None => Some("the definition is not at the start of its line"),
                Some(_) if block.rows => Some("it may be in a table"),
                Some((_, at)) if !self.definitions.contains(&(block.range.start + at)) => {
                    Some("it is text there, or another definition has the same name")
                }
                Some((name, _)) => {
                    let name = label(name);
                    if self.shown.labels.contains(&name) {
                        return Some(OLD_ADDRESS);
                    }
                    (!self.labels.contains(&name))
                        .then_some("no link in plain text uses the definition")
                }
            };
        }
        // Some sites end a cell at a `|` in the address too.
        let plain = !url.contains('|')
            && is_plain_link(before, block.rows)
            && after.is_some_and(|after| closes_link(after, block.rows));
        (!plain).then_some("it is not written as a plain Markdown link")
    }

    fn rst_shows(&self, url: &str) -> bool {
        let url = url.replace('\\', "").to_ascii_lowercase();
        let address = rst_address(&url);
        let mut shown = self
            .rst_shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *shown
            .entry(address.to_owned())
            .or_insert_with(|| self.rst_contains(address))
    }

    fn rst_contains(&self, address: &str) -> bool {
        let (path, suffix) = path_and_suffix(address);
        // Where the line of the last match starts: a line can hold many.
        let (mut line, mut last) = (0, 0);
        self.rst_text.match_indices(path).any(|(at, found)| {
            if let Some(end) = self.rst_text[last..at].rfind('\n') {
                line = last + end + 1;
            }
            last = at;
            let before = &self.rst_text[line..at];
            let rest = &self.rst_text[at + found.len()..];
            let rest = rest.strip_prefix('/').unwrap_or(rest);
            let Some(rest) = rest.strip_prefix(suffix) else {
                return false;
            };
            let tail = rest.trim_start_matches(|c| "_.,:;!?*".contains(c));
            let end = tail.starts_with(|c: char| {
                c.is_whitespace()
                    || ")]}<>|'\"".contains(c)
                    || !c.is_ascii() && !c.is_alphanumeric()
            });
            end && !before.ends_with("://") && !rst_target(before)
        })
    }

    /// Why `new` may not be what a link to `wanted` in this page means. A second,
    /// simple reading of the whole page has to find the same single heading.
    pub(crate) fn doubt_of_anchor(&self, wanted: &str, new: &str) -> Doubt {
        let simple = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
        if self.unknown.is_some() {
            return Some("the page has something that may not be plain Markdown");
        }
        if !wanted.chars().all(simple) {
            return Some("the name has other signs than letters, digits, `-` and `_`");
        }
        if wanted.eq_ignore_ascii_case(new) {
            return Some("only upper and lower case differ, and some sites keep them");
        }
        if self.words.contains(wanted) {
            return Some("the name is also in the text of the page");
        }
        let Some([text]) = self.headings.get(&letters(new)).map(Vec::as_slice) else {
            return Some("it is not the anchor of a single heading");
        };
        let words = text
            .split(' ')
            .all(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric()));
        let plain = words && text.starts_with(|c: char| c.is_ascii_alphabetic());
        (!plain || text.to_ascii_lowercase().replace(' ', "-") != new)
            .then_some("the heading has more than plain words")
    }
}

/// The first eligible close ends the earliest open backtick in the paragraph.
/// If none closes it, none can close a later opener in that paragraph either.
fn rst_interpreted(source: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut open = None;
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if line.trim().is_empty() {
            open = None;
        }
        for (i, _) in line.match_indices('`') {
            let before = line[..i].chars().next_back().unwrap_or(' ');
            let after = line[i + 1..].chars().next().unwrap_or(' ');
            if matches!(before, '\\' | '`') || after == '`' {
                continue;
            }
            if let Some(start) = open {
                if !before.is_whitespace() && !after.is_alphanumeric() {
                    ranges.push(start..offset + i);
                    open = None;
                }
            } else if !before.is_alphanumeric() && !after.is_whitespace() {
                open = Some(offset + i + 1);
            }
        }
        offset += line.len();
    }
    ranges
}

/// A second scheme can be part of the path or query.
fn rst_address(word: &str) -> &str {
    word.strip_prefix("https://")
        .or_else(|| word.strip_prefix("http://"))
        .unwrap_or(word)
}

/// Whether only the destination of a target can follow this start of a line.
fn rst_target(line: &str) -> bool {
    let line = line.trim_end();
    line == "__" || line.starts_with(".. _") && line.ends_with(':')
}

fn letters(text: &str) -> String {
    let kept = text.chars().filter(|c| c.is_alphanumeric());
    kept.flat_map(char::to_lowercase).collect()
}

fn path_and_suffix(address: &str) -> (&str, &str) {
    let end = address.find(['?', '#']).unwrap_or(address.len());
    let (path, suffix) = address.split_at(end);
    (path.strip_suffix('/').unwrap_or(path), suffix)
}

fn shows_address(text: &str, url: &str) -> bool {
    fn web_address(url: &str) -> Option<&str> {
        let (scheme, address) = url.split_once("://")?;
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            .then_some(address)
    }
    let Some(address) = web_address(url) else {
        return false;
    };
    let text = text.trim();
    // Many links with short labels can share a long address.
    if text.len() + 1 < address.len() {
        return false;
    }
    // Paths, queries and fragments are case-sensitive.
    fn parts(address: &str) -> (&str, &str, &str) {
        let (path, suffix) = path_and_suffix(address);
        let (host, path) = path.split_at(path.find('/').unwrap_or(path.len()));
        (host, path, suffix)
    }
    let (host, path, suffix) = parts(address);
    let same = |word: &str| {
        let (shown, rest, tail) = parts(web_address(word).unwrap_or(word));
        host.eq_ignore_ascii_case(shown) && path == rest && suffix == tail
    };
    // Only drop punctuation outside a pair of brackets or quotes. Inside
    // the address it can belong to the path, query or fragment.
    same(text)
        || text.split_whitespace().any(|word| {
            if same(word) {
                return true;
            }
            let word = word.trim_end_matches(['.', ',', ';', ':', '!', '?']);
            let pairs = [('(', ')'), ('[', ']'), ('<', '>'), ('"', '"'), ('\'', '\'')];
            pairs.iter().any(|&(open, close)| {
                word.split_once(open).is_some_and(|(before, rest)| {
                    !before.contains(['/', '?', '#']) && rest.strip_suffix(close).is_some_and(same)
                })
            })
        })
}

type Fences = Vec<(Range<usize>, bool)>;

/// The fenced code blocks, the names of the definitions that links use, with the
/// place of the link, and where the definitions start. A block is known if it is
/// surely only code: its first word is a plain name, and this reading finds the
/// same end as the parser.
fn parse(
    body: &str,
    offset: usize,
    shown: &mut Shown,
) -> (Fences, Vec<(usize, String)>, HashSet<usize>) {
    let (mut fences, mut uses) = (Vec::new(), Vec::new());
    let mut open = None;
    let mut text = String::new();
    // The description of an image shows no link.
    let mut images = 0;
    let parser = Parser::new_ext(body, body_options());
    let definitions = parser.reference_definitions().iter();
    let definitions = definitions
        .map(|(_, def)| def.span.start + offset)
        .collect();
    for (event, range) in parser.into_offset_iter() {
        let info = match event {
            Event::Start(Tag::Image { .. }) => {
                images += 1;
                continue;
            }
            Event::End(TagEnd::Image) => {
                images -= 1;
                continue;
            }
            Event::Start(Tag::Link { id, dest_url, .. }) if images == 0 => {
                // Readers see no link in `[][name]`.
                if !id.is_empty() && !body[range.start + 1..].trim_start().starts_with(']') {
                    uses.push((range.start + offset, label(&id)));
                }
                open = Some((range, id, dest_url));
                text.clear();
                continue;
            }
            Event::Text(part) | Event::Code(part) if open.is_some() && images == 0 => {
                text.push_str(&part);
                continue;
            }
            Event::SoftBreak | Event::HardBreak if open.is_some() => {
                text.push(' ');
                continue;
            }
            Event::End(TagEnd::Link) if images == 0 => {
                if let Some((range, id, url)) = open.take()
                    && shows_address(&text, &url)
                {
                    if id.is_empty() {
                        shown.links.push(range.start + offset..range.end + offset);
                    } else {
                        shown.labels.insert(label(&id));
                    }
                }
                continue;
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => info,
            _ => continue,
        };
        let name = |c: char| c.is_ascii_alphanumeric() || "+#-_.".contains(c);
        let word = info.split([' ', ',']).next().unwrap_or_default();
        // `eval_rst` and the like put other markup in the page.
        let known = word.chars().all(name)
            && !word.starts_with("eval")
            && !word.starts_with("include")
            && !info.contains(['{', '}']);
        let text = body[range.clone()].trim_end();
        let sign = if text.starts_with('~') { '~' } else { '`' };
        let last = text.lines().next_back().unwrap_or_default();
        let last = last.trim_start_matches([' ', '>']);
        let closed = text.contains('\n') && last.len() > 2 && last.chars().all(|c| c == sign);
        fences.push((range.start + offset..range.end + offset, known && closed));
    }
    (fences, uses, definitions)
}

/// Whether the front matter has only simple `key: value` lines, and none that
/// keeps the page from being published. A rule at the
/// start of the text may be the start of one that was not understood.
fn plain_front(front: &str, body: &str) -> bool {
    let front = front.trim_end();
    if front.is_empty() {
        return !skip_blank_lines(body).starts_with("---");
    }
    // A comment also ends at a lone carriage return.
    let mut lines = front.split(['\r', '\n']).map(str::trim_ascii_end);
    if lines.next() != Some("---") || lines.next_back() != Some("---") {
        return false;
    }
    let mut flag_indent = None;
    for line in lines {
        let text = line.trim_ascii_start();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        // An indented line can continue a plain scalar.
        let indent = line.len() - text.len();
        if flag_indent.take().is_some_and(|previous| indent > previous) {
            return false;
        }
        let (key, value) = line.split_once(':').unwrap_or_default();
        let name = key
            .trim_ascii()
            .trim_matches(['"', '\''])
            .to_ascii_lowercase();
        let harmless = match name.as_str() {
            "draft" | "unlisted" | "hidden" | "private" => ["false", "'false'", "\"false\""],
            "published" | "publish" => ["true", "'true'", "\"true\""],
            _ => {
                let simple = !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_-\"'".contains(c));
                if !line.starts_with([' ', '-']) && !simple {
                    return false;
                }
                continue;
            }
        };
        // Only a single boolean, optionally quoted and followed by a comment.
        let mut words = value.split_ascii_whitespace();
        let word = words.next().unwrap_or_default();
        if !harmless.iter().any(|flag| word.eq_ignore_ascii_case(flag))
            || words.next().is_some_and(|s| !s.starts_with('#'))
        {
            return false;
        }
        if !word.starts_with(['"', '\'']) {
            flag_indent = Some(indent);
        }
    }
    true
}

/// Whether a paragraph of one line may be the start of a sample, as `[code]` or
/// `BEGIN SAMPLE`: it is a word with a sign in it, or it has no lower case letter.
fn is_mark(line: &str) -> bool {
    let text = line.trim();
    let bare = text.trim_end_matches(['.', ':', ',', '!', '?']);
    let sign = !text.contains(' ') && bare.contains(|c: char| !c.is_ascii_alphabetic());
    let upper = !text.contains(|c: char| c.is_ascii_lowercase());
    // Some languages have neither spaces nor lower case.
    text.is_ascii()
        && (sign || upper)
        && text.contains(|c: char| c.is_ascii_alphabetic())
        && after_marks(text) == text
        && heading(text).is_none()
        && !text.starts_with("http")
        && !text.contains(['|', '<'])
        && !text.contains("](")
        && !text.contains("][")
}

/// The text after the marks of quotes, lists and tasks.
fn after_marks(line: &str) -> &str {
    let mut rest = line.trim_start_matches(' ');
    loop {
        let digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let mark = if digits.len() < rest.len() {
            digits.strip_prefix(['.', ')'])
        } else {
            rest.strip_prefix(['-', '*', '+'])
        };
        let mark = mark.filter(|after| after.is_empty() || after.starts_with(' '));
        let Some(after) = mark.or_else(|| rest.strip_prefix('>')) else {
            return rest;
        };
        rest = after.trim_start_matches(' ');
    }
}

/// Whether the line starts a list item or is a heading.
fn starts_block(line: &str) -> bool {
    let text = line.trim_start_matches([' ', '>']);
    heading(text).is_some() || after_marks(text).len() < text.len()
}

/// The text of a heading with `#`. The signs at the end close it only after a
/// space: in `C#` the sign is text.
fn heading(line: &str) -> Option<&str> {
    let line = after_marks(line);
    let text = line.trim_start_matches('#');
    let level = line.len() - text.len();
    let open = text.trim_end().trim_end_matches('#');
    let closed = open.is_empty() || open.ends_with([' ', '\t']);
    (matches!(level, 1..=6) && (text.is_empty() || text.starts_with(' '))).then_some(if closed {
        open
    } else {
        text
    })
}

/// Whether a line is of a kind that every Markdown renderer shows as text. The
/// list is of what is allowed, so a line of any other kind is unknown.
fn is_plain(line: &str) -> bool {
    let text = after_marks(line);
    let Some(first) = text.chars().next() else {
        return !line.contains('\t');
    };
    // A rule, the line below a heading, or the second line of a table.
    let rule = |signs: &str| text.chars().all(|c| signs.contains(c));
    if rule("- ") || rule("* ") || rule("_ ") || rule("=") || (rule("|:- ") && text.contains('-')) {
        return true;
    }
    // The code of an emoji, as in `:warning: Text`.
    let emoji = text.strip_prefix(':').is_some_and(|rest| {
        let name = |c: char| c.is_ascii_alphanumeric() || "_+-".contains(c);
        let after = rest.trim_start_matches(name);
        after.len() < rest.len() && after.starts_with(": ") && !rest.starts_with("include")
    });
    // Words that start a statement of a program, or name another page.
    let statement = ["import", "export", "include-markdown", "from"]
        .iter()
        .any(|word| {
            text.strip_prefix(word).is_some_and(|rest| {
                let rest = rest.trim_start();
                // A line of prose may start with `from`.
                rest.len() + word.len() < text.len()
                    && (*word != "from" || rest.starts_with(['"', '\'']))
            })
        });
    let start = first.is_alphanumeric()
        || "[(|*_`\"'~".contains(first)
        || (!first.is_ascii() && !first.is_control())
        || heading(line).is_some()
        || emoji
        || text.starts_with("![")
        || text.starts_with("<http://")
        || text.starts_with("<https://");
    // A sign that may open something, wherever it is.
    let tag = text.match_indices('<').any(|(at, _)| {
        let after = &text[at + 1..];
        let address = after.starts_with("http://") || after.starts_with("https://");
        !address && !after.starts_with([' ', '=']) && !after.is_empty()
    });
    // `[![` is an image in a link, and `[!` a note of GitHub or an include.
    let note = text
        .match_indices("[!")
        .any(|(at, _)| !text[at + 2..].starts_with('['));
    let signs = ["{", "}", "$$", "[[", "%%", ":::", "8<", ")="];
    start
        && !statement
        && !tag
        && !note
        && !line.contains(char::is_control)
        && !signs.iter().any(|sign| line.contains(sign))
}

/// Whether the text after an address is the end of a link: `)`, or a title and `)`.
/// With `rows`, it has to be on the same line.
fn closes_link(after: &str, rows: bool) -> bool {
    let rest = after.trim_start();
    let title = rest.len() < after.len();
    let end = match rest.chars().next() {
        Some(quote @ ('"' | '\'')) if title => Some(quote),
        Some('(') if title => Some(')'),
        _ => None,
    };
    let rest = match end {
        None => rest,
        Some(end) => match rest[1..].split_once(end) {
            // In a table a `|` ends the cell, and the link with it.
            Some((title, rest))
                if !title.contains(['\\', '|']) && !(end == ')' && title.contains('(')) =>
            {
                rest.trim_start()
            }
            _ => return false,
        },
    };
    let read = &after[..after.len() - rest.len()];
    rest.starts_with(')') && !(rows && read.contains('\n'))
}

/// Whether the text before an address, from the start of its paragraph, ends in
/// `[text](`, and not in the start of an image. With `rows`, on a single line.
fn is_plain_link(before: &str, rows: bool) -> bool {
    let Some(text) = before.strip_suffix("](") else {
        return false;
    };
    let mut depth = 1;
    // shortcut: a longer link text is not certain, raise it if one turns up.
    for (at, c) in text.char_indices().rev().take(1000) {
        match c {
            ']' => depth += 1,
            '[' => depth -= 1,
            // In a table it ends the cell, and the link with it.
            '|' => return false,
            '\n' if rows => return false,
            _ => {}
        }
        if depth == 0 {
            // Readers see no link without a text.
            return !text[..at].ends_with('!') && !text[at + 1..].trim().is_empty();
        }
        // With a link inside, the outer one is only text. An image may be inside.
        if c == '[' && !text[..at].ends_with('!') {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_can_change_case_but_the_path_cannot() {
        let url = "https://Docs.example/Guide/";
        assert!(shows_address("docs.example/Guide", url));
        assert!(shows_address("https://DOCS.example/Guide", url));
        assert!(!shows_address("docs.example/guide", url));
        assert!(!shows_address("docs.example/Guide?other", url));
    }

    #[test]
    fn a_shown_address_can_use_either_web_scheme_or_be_part_of_a_sentence() {
        let url = "https://host/old";
        assert!(shows_address("http://host/old", url));
        assert!(shows_address("Docs (https://host/old)", url));
        assert!(shows_address("See HTTP://HOST/old/ for details", url));
        assert!(shows_address("Docs(https://host/old).", url));
        assert!(shows_address(
            "Docs (https://host/old!)",
            "https://host/old!"
        ));
        assert!(!shows_address("Docs (https://host/old!)", url));
        assert!(!shows_address("https://host/old!", url));
        assert!(!shows_address("https://other/page(https://host/old)", url));
        assert!(!shows_address("Docs (https://otherhost/old)", url));
        assert!(!shows_address("Docs (https://host/old?more)", url));
        assert!(!shows_address("Docs (https://host/old#more)", url));
        assert!(!shows_address("Docs (https://host/old.html)", url));
    }

    #[test]
    fn only_web_addresses_count() {
        assert!(!shows_address("guide.md", "Guide.md"));
        assert!(!shows_address("guide.md", "guide.md"));
        assert!(!shows_address("ftp://docs.example", "ftp://docs.example"));
    }

    #[test]
    fn repeated_rst_targets_share_one_search() {
        let url = "https://docs.example/old";
        let source = format!("See x__.\n\n.. __: {url}\n\n").repeat(20_000);
        let page = Page::new(&source, true);
        for link in crate::extract::rst(&source) {
            assert_eq!(page.doubt_of_place(&source, &link, true), None);
        }
        assert_eq!(page.rst_shown.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_pipe_in_an_address_may_end_a_cell() {
        for (url, plain) in [
            ("https://a.example/b", true),
            ("https://a.example/b|c", false),
        ] {
            let source = format!("See [x](<{url}>) here.\n");
            let link = crate::extract::markdown(&source).pop().unwrap();
            let doubt = Page::new(&source, false).doubt_of_place(&source, &link, false);
            assert_eq!(doubt.is_none(), plain, "{url}: {doubt:?}");
        }
    }
}
