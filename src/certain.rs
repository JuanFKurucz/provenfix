//! Whether a proposed repair passes the checks of its place and its target.
//!
//! The rest of the crate lists what is known to be code, a comment or another
//! page. This lists what is known to be plain text. A repair needs both: what
//! nobody thought of costs a repair here, and not a document.

use crate::extract::{body_options, label, strip_bom, strip_front};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

type Doubt = Option<&'static str>;

/// Lines without an empty line between them.
#[derive(Debug)]
struct Block {
    range: Range<usize>,
    doubt: Doubt,
    /// It has a `|`, so each line may be the row of a table.
    rows: bool,
}

/// What one reading of a document says about all repairs that touch it.
#[derive(Debug)]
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
        let (fences, uses) = parse(body, front);
        let mut page = Self {
            blocks: Vec::new(),
            unknown: (!plain_front(&source[bom..front], body)).then_some(0),
            headings: HashMap::new(),
            words: HashSet::new(),
            labels: HashSet::new(),
        };
        let mut at = front;
        let mut previous = "";
        // The lines since the last empty line, and whether a footnote goes on.
        let (mut lines, mut footnote) = (0, false);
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
                (previous, lines) = ("", 0);
                continue;
            }
            if !is_plain(line) {
                page.unknown.get_or_insert(start);
            }
            if line.trim().is_empty() {
                if lines == 1 && is_mark(previous) {
                    page.unknown.get_or_insert(start);
                }
                (previous, lines) = ("", 0);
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
            page.add_line(start..at, doubt, line.contains('|'));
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
        let bom = strip_bom(source).0;
        let mut page = Self {
            blocks: Vec::new(),
            unknown: None,
            headings: HashMap::new(),
            words: HashSet::new(),
            labels: HashSet::new(),
        };
        let mut at = bom;
        // After `::`, lines that all start with the same sign are code too.
        let mut literal = false;
        for whole in source[bom..].split_inclusive('\n') {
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

    /// Why the text at `range` may not be a link that a reader follows. Nothing
    /// from the start of the document to the end of its paragraph may be unknown.
    pub(crate) fn doubt_of_place(&self, source: &str, range: &Range<usize>, rst: bool) -> Doubt {
        let Some(block) = self.block_at(range.start) else {
            return Some("its place in the document is not clear");
        };
        if self.unknown.is_some_and(|at| at < block.range.end) {
            return Some("the page has something before it that may not be plain Markdown");
        }
        if block.doubt.is_some() || rst {
            return block.doubt;
        }
        let before = &source[block.range.start..range.start];
        let after = &source[range.end..block.range.end];
        let (before, after) = match before.strip_suffix('<') {
            Some(before) => (before, after.strip_prefix('>')),
            None => (before, Some(after)),
        };
        if let Some(name) = before.trim_end_matches(' ').strip_suffix("]:") {
            // A label has at most 999 characters.
            let mut last = name.char_indices().rev().take(1000);
            let name = last.find(|(_, c)| *c == '[').and_then(|(at, _)| {
                let line = name[..at].trim_end_matches(' ');
                (line.is_empty() || line.ends_with('\n')).then(|| (&name[at + 1..], line))
            });
            return match name {
                None => Some("the definition is not at the start of its line"),
                Some((_, above)) if !may_define_below(above) => {
                    Some("a definition right below text is text too")
                }
                Some((name, _)) => (!self.labels.contains(&label(name)))
                    .then_some("no link in plain text uses the definition"),
            };
        }
        // Some sites end a cell at a `|` in the address too.
        let plain = !source[range.clone()].contains('|')
            && is_plain_link(before, block.rows)
            && after.is_some_and(|after| closes_link(after, block.rows));
        (!plain).then_some("it is not written as a plain Markdown link")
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

fn letters(text: &str) -> String {
    let kept = text.chars().filter(|c| c.is_alphanumeric());
    kept.flat_map(char::to_lowercase).collect()
}

type Fences = Vec<(Range<usize>, bool)>;

/// The fenced code blocks, and the names of the definitions that links use, with
/// the place of the link. A block is known if it is surely only code: its first
/// word is a plain name, and this reading finds the same end as the parser.
fn parse(body: &str, offset: usize) -> (Fences, Vec<(usize, String)>) {
    let (mut fences, mut uses) = (Vec::new(), Vec::new());
    // The description of an image shows no link.
    let mut images = 0;
    for (event, range) in Parser::new_ext(body, body_options()).into_offset_iter() {
        let info = match event {
            Event::Start(Tag::Image { .. }) => {
                images += 1;
                continue;
            }
            Event::End(TagEnd::Image) => {
                images -= 1;
                continue;
            }
            Event::Start(Tag::Link { id, .. }) if images == 0 && !id.is_empty() => {
                // Readers see no link in `[][name]`.
                if !body[range.start + 1..].trim_start().starts_with(']') {
                    uses.push((range.start + offset, label(&id)));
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
    (fences, uses)
}

/// Whether the front matter has only simple `key: value` lines, and none that
/// keeps the page from being published. A rule at the
/// start of the text may be the start of one that was not understood.
fn plain_front(front: &str, body: &str) -> bool {
    let front = front.trim_end();
    if front.is_empty() {
        return !body.starts_with("---");
    }
    let key = |line: &str| {
        let key = line.split_once(':').map_or("", |(key, _)| key);
        !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-\"'".contains(c))
    };
    let unpublished = |line: &str| {
        let line = line.to_ascii_lowercase().replace([' ', '"', '\''], "");
        [
            "draft:true",
            "unlisted:true",
            "hidden:true",
            "private:true",
            "published:false",
            "publish:false",
        ]
        .iter()
        .any(|setting| line.starts_with(setting))
    };
    let lines: Vec<&str> = front.lines().map(str::trim_end).collect();
    let [first, inner @ .., last] = lines.as_slice() else {
        return false;
    };
    let rule = |line: &str| line == "---";
    rule(first)
        && rule(last)
        && inner
            .iter()
            .all(|line| line.is_empty() || line.starts_with([' ', '-', '#']) || key(line))
        && !inner.iter().any(|line| unpublished(line))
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

/// Whether the lines above, in the same paragraph, are a heading, a rule or
/// definitions. Below text, a definition is text as well.
fn may_define_below(above: &str) -> bool {
    // shortcut: a longer list of definitions is not certain, raise it if one turns up.
    for (at, line) in above.lines().rev().take(1000).enumerate() {
        let signs = line.trim_end();
        let rule = |sign: char| signs.len() > 2 && signs.chars().all(|c| c == sign);
        if heading(line).is_some() || rule('-') || rule('*') || rule('_') {
            return true;
        }
        if rule('=') {
            // It makes a heading of one line of text.
            let mut titles = above.lines().rev().skip(at + 1);
            let title = titles.next().filter(|_| titles.next().is_none());
            return title.is_some_and(|line| !starts_block(line) && !is_definition(line));
        }
        if !is_definition(line) {
            return false;
        }
    }
    above.lines().nth(1000).is_none()
}

/// Whether a line is a whole definition: `[name]: address`, and maybe a title.
fn is_definition(line: &str) -> bool {
    line.trim_start_matches(' ')
        .strip_prefix('[')
        .filter(|name| !name.starts_with('^'))
        .and_then(|name| name.split_once(']'))
        .and_then(|(_, rest)| rest.strip_prefix(':'))
        .is_some_and(|rest| {
            let rest = rest.trim();
            let (address, title) = rest.split_once([' ', '\t']).unwrap_or((rest, ""));
            let title = title.trim_start();
            let whole = [('"', '"'), ('\'', '\''), ('(', ')')]
                .iter()
                .any(|&(open, close)| {
                    title
                        .strip_prefix(open)
                        .and_then(|title| title.split_once(close))
                        .is_some_and(|(title, more)| more.is_empty() && !title.contains(open))
                });
            !address.is_empty() && (title.is_empty() || whole)
        })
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
    fn a_pipe_in_an_address_may_end_a_cell() {
        for (url, plain) in [
            ("https://a.example/b", true),
            ("https://a.example/b|c", false),
        ] {
            let source = format!("See [x](<{url}>) here.\n");
            let at = source.find(url).unwrap();
            let doubt =
                Page::new(&source, false).doubt_of_place(&source, &(at..at + url.len()), false);
            assert_eq!(doubt.is_none(), plain, "{url}: {doubt:?}");
        }
    }
}
