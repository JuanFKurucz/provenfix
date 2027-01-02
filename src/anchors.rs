//! Heading anchors of a Markdown file, and the single-candidate repair rule.

use crate::certain::Page;
use crate::extract::{
    RawText, Scan, body_options, decode_references, has_raw_text, html_attributes, samples,
    statements, strip_front, within,
};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

/// Why an anchor may be proposed.
#[derive(Debug)]
struct Proof {
    /// The [`key`] of the heading or id that the anchor belongs to.
    key: String,
    /// All generators known here give this heading the same anchor.
    plain: bool,
}

/// The anchors a Markdown document offers.
#[derive(Debug, Default)]
pub struct Anchors {
    /// Anchors that may be proposed as a replacement.
    canonical: BTreeMap<String, Proof>,
    /// Spellings other renderers generate; accepted, never proposed.
    variants: HashSet<String>,
    /// Spellings that count only if the site is not built like GitHub's.
    foreign: HashSet<String>,
    /// Anchors that Pandoc (Quarto) creates.
    pandoc: HashSet<String>,
    /// Anchors that may exist, such as those in what looks like a comment, with
    /// their keys. They prove nothing, but one that is similar to a repair makes
    /// it uncertain.
    rivals: BTreeSet<(String, String)>,
    /// For each key, the anchors that match it: those in `canonical`, then those
    /// in `rivals`. Filled at the first repair, when both are complete.
    by_key: OnceCell<HashMap<String, [Vec<String>; 2]>>,
    /// Words that may be ids in a form that is not read, such as `id={"x"}`.
    declared: HashSet<String>,
    /// Those that follow the name of an `id`, or have another form of an id.
    ids: HashSet<String>,
    /// An `id` or `name` could not be read, so any link may be valid.
    unreadable: bool,
    /// The document includes another one, which may have the anchor.
    pub(crate) partial: bool,
    /// The page shows a component of another file, which may bring headings.
    pub(crate) components: bool,
    /// The site is built by a generator with its own anchor rules.
    pub(crate) other_generator: bool,
    /// The settings of the site change its anchors.
    pub(crate) custom: bool,
    /// Sphinx builds the site, where an anchor may be defined in any page.
    pub(crate) sphinx: bool,
    /// Hexo may build the site, and it keeps the case of a heading.
    pub(crate) hexo: bool,
    /// A second reading, only needed for a repair.
    pub(crate) page: OnceCell<Page>,
    /// Even renderers with the same rules may differ on a heading here.
    uncertain: bool,
    /// Generators differ on how they write letters that are not ASCII.
    not_ascii: bool,
}

impl Anchors {
    /// Collects the anchors of an MDX document, ignoring comments in braces.
    pub fn of_mdx(source: &str) -> Self {
        let scan = Scan::new(source, true);
        let mut anchors = Self::collect(&scan, true, true);
        // What was taken for a comment may be text on the page, and it may hide
        // the start of a code sample.
        anchors.confirm(Self::of(source));
        anchors.components = shows_imports(source, &scan.text);
        anchors
    }

    /// Collects heading slugs, explicit heading ids and HTML `id`/`name` values.
    pub fn of(source: &str) -> Self {
        let scan = Scan::new(source, false);
        let mut anchors = Self::collect(&scan, false, true);
        if has_raw_text(source) {
            anchors.confirm(Self::collect(&scan, false, false));
        }
        anchors.components = shows_imports(source, &scan.text);
        anchors
    }

    /// Proposes only what another reading of the document has too. An anchor
    /// that only the other one has makes a similar repair uncertain.
    fn confirm(&mut self, other: Self) {
        for (anchor, proof) in std::mem::take(&mut self.canonical) {
            if other.canonical.contains_key(&anchor) {
                self.canonical.insert(anchor, proof);
            } else {
                self.hide(anchor, proof.key);
            }
        }
        for anchor in other.variants {
            if !self.variants.contains(&anchor) {
                let key = key(&anchor);
                self.rivals.insert((anchor, key));
            }
        }
        let more = other.canonical.into_iter();
        self.rivals.extend(more.map(|(a, proof)| (a, proof.key)));
        self.rivals.extend(other.rivals);
        self.foreign.extend(other.foreign);
        self.pandoc.extend(other.pandoc);
        self.declared.extend(other.declared);
        self.ids.extend(other.ids);
        self.unreadable |= other.unreadable;
        self.partial |= other.partial;
        self.uncertain |= other.uncertain;
        self.not_ascii |= other.not_ascii;
    }

    fn collect(scan: &Scan, mdx: bool, skip_raw: bool) -> Self {
        let (bom, body) = strip_front(&scan.text);
        // Where the values that were read start.
        let mut read = HashSet::new();
        let mut page = Self {
            declared: declared(&scan.text).0,
            ids: declared(&scan.text).1,
            partial: includes(&scan.text),
            // A term of a definition list has an anchor in some generators.
            uncertain: scan.text.lines().any(|line| line.starts_with(": ")),
            ..Self::default()
        };
        // What is only in code that the site shows, and is no anchor there.
        let mut code = Self::default();
        let mut seen: [HashMap<String, usize>; 2] = Default::default();
        // The numbers of repeated headings where the tags mean nothing.
        let mut together = HashMap::new();
        let mut plain = Vec::new();
        let mut heading: Option<String> = None;
        // The same heading with the text of its images, as Docusaurus reads it.
        let mut with_images = String::new();
        let mut image = 0usize;
        let mut quotes = 0usize;
        let mut raw = if skip_raw {
            RawText::new(body, mdx)
        } else {
            RawText::default()
        };
        // The current heading is in a raw text element or a possible comment.
        let mut hidden = false;
        // Something in the heading is not read like GitHub or a generator does.
        let mut unsure = false;
        for (event, range) in Parser::new_ext(body, body_options()).into_offset_iter() {
            let [on_page, in_code] = &mut seen;
            let (anchors, seen) = if scan.code.has_block(&(range.start + bom..range.end + bom)) {
                (&mut code, in_code)
            } else {
                (&mut page, on_page)
            };
            match event {
                Event::Start(Tag::Heading { id, .. }) => {
                    heading = Some(String::new());
                    with_images.clear();
                    unsure = false;
                    hidden = range.start < raw.until || scan.may_hide(range.start + bom);
                    if let Some(id) = id {
                        anchors.add_id(id.into_string(), hidden);
                    }
                }
                Event::End(TagEnd::Heading(_)) => {
                    if let Some(text) = heading.take() {
                        // Braces are text on GitHub and hold an id elsewhere.
                        let braces = body[range.clone()].rfind('{').map(|at| {
                            let rest = &body[range.start + at..range.end];
                            rest.split('}').next().unwrap_or_default()
                        });
                        if let Some(braces) = braces {
                            let whole = format!("{} {braces}", text.trim());
                            anchors.variants.insert(slug(&whole));
                        }
                        if with_images != text {
                            anchors.foreign.insert(slug(&with_images));
                        }
                        let hidden = hidden || unsure || braces.is_some();
                        anchors.add_heading(&text, hidden, seen);
                        plain.push(number(&slug(&text), &mut together).0);
                    }
                }
                Event::Start(Tag::Image { .. }) => image += 1,
                Event::End(TagEnd::Image) => image = image.saturating_sub(1),
                Event::Text(t) | Event::Code(t) => {
                    if let Some(h) = &mut heading {
                        with_images.push_str(&t);
                        if image == 0 {
                            h.push_str(&t);
                        }
                    }
                }
                Event::SoftBreak | Event::HardBreak => {
                    if let Some(h) = &mut heading {
                        // Renderers write the line break in different ways.
                        h.push(' ');
                        with_images.push(' ');
                        unsure = true;
                    }
                }
                Event::FootnoteReference(_) => unsure = true,
                Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => {
                    unsure = true;
                    for text in html_headings(body, &range) {
                        anchors.hide(slug(&text), key(&text));
                    }
                    let names = &["id", "name"];
                    let mut found = Vec::new();
                    // GitHub escapes raw text tags, which makes their content real.
                    html_attributes(body, range.clone(), quotes, names, None, &mut found);
                    read.extend(found.iter().map(|l| l.range.start + bom));
                    for link in found.drain(..) {
                        let key = key(&link.url);
                        anchors.hide(link.url, key);
                    }
                    let start = range.start;
                    anchors.unreadable |=
                        html_attributes(body, range, quotes, names, Some(&mut raw), &mut found);
                    let mut previous = None;
                    for link in found {
                        // An unquoted value could be text in a script.
                        let hidden = !link.editable || scan.may_hide(link.range.start + bom);
                        // A browser reads the first of two equal attributes, and
                        // `name` only on a link.
                        let attribute = attribute(body, start, link.range.start);
                        let counts = attribute.is_some_and(|(_, name, a)| a || !name)
                            && attribute != previous;
                        previous = attribute;
                        anchors.add_id(link.url, hidden || !counts);
                    }
                }
                Event::Start(Tag::BlockQuote(_)) => quotes += 1,
                Event::End(TagEnd::BlockQuote(_)) => quotes = quotes.saturating_sub(1),
                _ => {}
            }
        }
        if !seen[1].is_empty() {
            let more = plain.into_iter().filter(|anchor| !page.contains(anchor));
            let more: Vec<_> = more.map(|anchor| (anchor.clone(), key(&anchor))).collect();
            page.rivals.extend(more);
        }
        page.unreadable |= code.unreadable;
        page.rivals.extend(code.rivals);
        let shown = code.canonical.into_iter();
        page.rivals.extend(shown.map(|(a, proof)| (a, proof.key)));
        // JSX attributes, or a tag that the Markdown parser takes for text. In
        // the front matter, or before any sign that opens something, they are no
        // attributes.
        let first = body.find(['<', '{']).map_or(usize::MAX, |at| at + bom);
        page.unreadable |= scan.ids.iter().any(|at| *at > first && !read.contains(at));
        page
    }

    /// Whether the anchor is only in a part that may not be shown.
    pub(crate) fn may_contain(&self, fragment: &str) -> bool {
        let from = (fragment.to_owned(), String::new());
        let next = self.rivals.range(from..).next();
        next.is_some_and(|(anchor, _)| anchor == fragment)
    }

    fn add_id(&mut self, id: String, hidden: bool) {
        let key = key(&id);
        if hidden {
            self.hide(id, key);
        } else {
            self.canonical.insert(id, Proof { key, plain: true });
        }
    }

    /// Accepts an anchor that must not be proposed.
    fn hide(&mut self, anchor: String, key: String) {
        self.rivals.insert((anchor.clone(), key));
        self.variants.insert(anchor);
    }

    fn add_heading(&mut self, text: &str, hidden: bool, seen: &mut HashMap<String, usize>) {
        let base = slug(text);
        let (unique, number) = number(&base, seen);
        let join = |s: &str, trim: bool| {
            let mut joined = String::new();
            for c in s.chars() {
                if c != '-' || !joined.ends_with('-') {
                    joined.push(c);
                }
            }
            if trim {
                joined = joined.trim_matches('-').to_owned();
            }
            joined
        };
        // Python-Markdown (MkDocs) collapses runs of separators.
        self.variants.insert(join(&unique, true));
        self.variants.insert(join(&unique, false));
        // GitHub keeps the space next to a tag or comment that shows nothing.
        self.variants.insert(slug_untrimmed(text));
        if number > 0 {
            let first = join(&base, false);
            self.foreign.insert(format!("{first}_{number}"));
        }
        // VitePress puts a hyphen for each ASCII sign or quote, keeps the rest,
        // and puts `_` before a first digit.
        let signs = |c: char| {
            let sign = c.is_whitespace() || c.is_ascii_punctuation();
            if sign || matches!(c, '\u{2018}'..='\u{201d}') {
                '-'
            } else {
                c
            }
        };
        let vitepress: String = text.to_lowercase().chars().map(signs).collect();
        let vitepress = join(&vitepress, true);
        let digit = vitepress.starts_with(|c: char| c.is_ascii_digit());
        // kramdown (Jekyll) starts with the first letter.
        let letter = base.trim_start_matches(|c: char| !c.is_alphabetic());
        self.foreign.insert(letter.to_owned());
        // Pandoc does too, and it keeps periods.
        let kept = |c: &char| c.is_alphanumeric() || " -_.".contains(*c);
        let pandoc: String = text.to_lowercase().chars().filter(kept).collect();
        let pandoc = pandoc.split_whitespace().collect::<Vec<_>>().join("-");
        let pandoc = pandoc.trim_start_matches(|c: char| !c.is_alphabetic());
        self.pandoc.insert(pandoc.to_owned());
        self.foreign.insert(if digit {
            format!("_{vitepress}")
        } else {
            vitepress
        });
        // The renderers differ in which of these characters they keep.
        let unsure = |c: char| {
            !c.is_ascii() && !c.is_alphabetic() && !joins(c) && (!removed(c) || c.is_numeric())
        };
        let hidden = hidden || text.chars().any(unsure);
        self.not_ascii |= !text.is_ascii();
        if base.chars().all(|c| c == '-') {
            // mdBook and Hugo.
            self.foreign.extend(["section".into(), "heading".into()]);
        }
        if text.chars().any(unsure) {
            self.uncertain = true;
            let all = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii();
            let kept = text.trim().to_lowercase().replace(' ', "-");
            self.variants
                .insert(kept.chars().filter(|&c| all(c)).collect());
        }
        // The number of a repeated heading depends on the ones before it.
        if hidden || number > 0 {
            let key = key(if number > 0 { &unique } else { text });
            self.hide(unique, key);
        } else {
            let plain = text.starts_with(|c: char| c.is_ascii_alphabetic())
                && text
                    .split(' ')
                    .all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric()));
            let key = key(text);
            self.canonical.insert(unique, Proof { key, plain });
        }
    }

    /// Whether a (percent-decoded) fragment resolves in this document.
    pub fn contains(&self, fragment: &str) -> bool {
        // `#id:~:text=...` names an id and a text to highlight.
        let fragment = fragment.split(":~:").next().unwrap_or_default();
        let has = |anchor: &str| {
            self.canonical.contains_key(anchor)
                || self.variants.contains(anchor)
                || (self.other_generator && self.foreign.contains(anchor))
        };
        fragment.is_empty()
            || fragment.eq_ignore_ascii_case("top")
            || is_line_reference(fragment)
            || has(fragment)
            || fragment.strip_prefix("user-content-").is_some_and(has)
    }

    /// Why a link to this anchor may work, although the anchor was not found.
    pub(crate) fn doubt(&self, fragment: &str) -> Option<&'static str> {
        if self.unreadable || self.ids.contains(fragment) {
            Some("an id may be set in a form that is not read")
        } else if self.custom {
            Some("the settings of the site change its anchors")
        } else if self.created_elsewhere(fragment) {
            Some("some site generators create it")
        } else if self.only_letters_differ(fragment) {
            Some("site generators write some of its headings in different ways")
        } else {
            None
        }
    }

    /// Whether the only doubt is how a heading of this document is written.
    fn only_letters_differ(&self, fragment: &str) -> bool {
        (self.uncertain || (self.other_generator && self.not_ascii))
            && !self.unreadable
            && !self.custom
            && !self.ids.contains(fragment)
            && !self.created_elsewhere(fragment)
    }

    /// Whether some site generator creates it for a heading of this document.
    fn created_elsewhere(&self, fragment: &str) -> bool {
        self.foreign.contains(fragment) || (self.other_generator && self.pandoc.contains(fragment))
    }

    /// An anchor is listed under its own key and under that of its heading or id.
    fn by_key(&self) -> &HashMap<String, [Vec<String>; 2]> {
        self.by_key.get_or_init(|| {
            let mut found = HashMap::<_, [Vec<String>; 2]>::new();
            let canonical = self.canonical.iter().map(|(a, proof)| (0, a, &proof.key));
            let rivals = self.rivals.iter().map(|(a, of)| (1, a, of));
            for (list, anchor, of) in canonical.chain(rivals) {
                let own = key(anchor);
                // Once for each key, or it would count as two anchors.
                if own != *of {
                    found.entry(of.clone()).or_default()[list].push(anchor.clone());
                }
                found.entry(own).or_default()[list].push(anchor.clone());
            }
            found
        })
    }

    /// The only anchor whose heading or id has the same letters, digits and
    /// signs as `fragment`. `None` when there are zero or several, also counting
    /// those that only may exist, or when the document has an id that could not
    /// be read.
    pub fn candidate(&self, fragment: &str) -> Option<&str> {
        if self.doubt(fragment).is_some() && !self.only_letters_differ(fragment) {
            return None;
        }
        if self.partial || self.components || self.declared.contains(fragment) {
            return None;
        }
        let wanted = key(fragment);
        if !wanted.contains(char::is_alphanumeric) {
            return None;
        }
        let [matches, rivals] = self.by_key().get(&wanted)?;
        let [only] = matches.as_slice() else {
            return None;
        };
        let (only, proof) = self.canonical.get_key_value(only)?;
        let rival = rivals.iter().any(|a| a != only);
        // The anchor may have lost a sign that the heading has, as in C# or 1.2.
        let lost = proof.key != wanted;
        (!rival && !lost && (proof.plain || !self.other_generator)).then_some(only)
    }
}

/// `L10`, `L10C2`, `L10-L20` or `L10C2-L20C4`, which name lines of a file.
fn is_line_reference(fragment: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let place = |s: &str| {
        let (line, column) = s.split_once('C').unwrap_or((s, "1"));
        number(line) && number(column)
    };
    fragment.strip_prefix('L').is_some_and(|rest| {
        let (from, to) = rest.split_once('-').unwrap_or((rest, "1"));
        place(from) && place(to.strip_prefix('L').unwrap_or(to))
    })
}

/// Whether the text includes another document, in the syntax of any generator.
/// One that is only shown in a code sample counts too: generators read these
/// before the Markdown, and the only cost is an anchor that is `UNVERIFIED`.
fn includes(text: &str) -> bool {
    // `{% include`, `{{< include`, `{{#include`, `<!--#include`, `[!INCLUDE` or
    // ` ```{include}`, anywhere.
    let signs = |c: char| c.is_whitespace() || "{}:`~<![-%#@".contains(c);
    let words = ["include", "INCLUDE"].into_iter();
    let tag = words
        .flat_map(|word| text.match_indices(word))
        .any(|(at, word)| {
            let before = &text[..at];
            let run = &before[before.trim_end_matches(signs).len()..];
            let run = run.rsplit('}').next().unwrap_or_default().trim_end();
            // `{include}` is text, `{#include}` an id, and `{ include: x }` a value.
            let value = text[at + word.len()..].starts_with(':');
            let brace = run.find('{').map(|open| &run[open..]);
            brace.is_some_and(|tag| !matches!(tag, "{" | "{#") && !value)
                || ["<!-", "[!"].iter().any(|sign| run.contains(sign))
                || ["```{", "~~~{", ":::{"]
                    .iter()
                    .any(|sign| run.ends_with(sign))
        });
    tag || text.lines().any(|line| {
        // It may be in a list or a quote.
        let line = line.trim_start_matches(|c: char| c.is_whitespace() || "-*+>".contains(c));
        let import = (line.starts_with("import ") && line.contains(['"', '\'']))
            || ["from '", "from \""].iter().any(|from| line.contains(from));
        (import && line.contains(".md"))
            || line.starts_with("8<-")
            || line.starts_with("include-markdown ")
                || line.split("{!").skip(1).any(|part| part.contains("!}"))
            // docsify: `[x](page.md ':type=markdown :include')`
            || [" :include", "':include", "\":include"].iter().any(|s| line.contains(s))
            || ((line.starts_with(['{', ':', '<']) || line.starts_with("```")) && {
                let word = line.trim_start_matches(|c: char| "{}:`<!-%#@ ".contains(c));
                word.starts_with("include")
            })
    })
}

/// Modules whose components only lay out what the page itself holds.
const LAYOUT: [&str; 11] = [
    "@astrojs/starlight/components",
    "@docusaurus/Link",
    "@docusaurus/Translate",
    "@theme/Admonition",
    "@theme/CodeBlock",
    "@theme/Details",
    "@theme/IdealImage",
    "@theme/TabItem",
    "@theme/Tabs",
    "@theme/ThemedImage",
    "nextra/components",
];

/// Files that hold no text with headings.
const ASSETS: [&str; 10] = [
    "avif", "css", "gif", "jpeg", "jpg", "less", "png", "scss", "svg", "webp",
];

/// Whether the page shows a component that it imports from another file, which
/// may bring headings. `text` is the source with its comments blanked, at the
/// same positions.
fn shows_imports(source: &str, text: &str) -> bool {
    let mut code = String::from("\n");
    code.extend(statements(text).into_iter().map(|range| &text[range]));
    let word = |c: char| c.is_alphanumeric() || "_$".contains(c);
    let mut names = HashSet::new();
    for statement in code.split("\nimport ").skip(1) {
        let Some((clause, rest)) = statement.split_once(['"', '\'']) else {
            continue;
        };
        let module = rest.split(['"', '\'']).next().unwrap_or_default();
        let asset = module
            .rsplit_once('.')
            .is_some_and(|(_, extension)| ASSETS.contains(&extension));
        if !asset && !LAYOUT.contains(&module) {
            let words = clause.split(|c| !word(c));
            names.extend(words.filter(|word| word.starts_with(char::is_uppercase)));
        }
    }
    if names.is_empty() {
        return false;
    }
    // A component in a code sample is not shown.
    let samples = samples(text);
    // A comment has no `<` in `text`. The name is read from `source`, because
    // `text` does not keep the names of all components.
    text.match_indices('<').any(|(at, _)| {
        let tag = &source[at + 1..];
        let (name, rest) = tag.split_at(tag.find(|c| !word(c)).unwrap_or(tag.len()));
        names.contains(name)
            && rest.starts_with(|c: char| c.is_whitespace() || "/>.".contains(c))
            && !within(&samples, at)
    })
}

/// The anchor of a heading, with its number if there were others like it.
fn number(base: &str, seen: &mut HashMap<String, usize>) -> (String, usize) {
    let mut unique = base.to_owned();
    let mut number = 0;
    while seen.contains_key(&unique) {
        let n = seen.entry(base.to_owned()).or_default();
        *n += 1;
        number = *n;
        unique = format!("{base}-{n}");
    }
    seen.insert(unique.clone(), 0);
    (unique, number)
}

/// The form in which MyST compares labels.
pub(crate) fn label_key(name: &str) -> String {
    let words: Vec<_> = name.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

/// The labels that a page defines for MyST: `(name)=` alone on a line, and not in
/// a code block or in HTML.
pub(crate) fn labels(source: &str) -> Vec<String> {
    if !source.contains(")=") {
        return Vec::new();
    }
    let (_, body) = strip_front(source);
    let hidden = Parser::new_ext(body, body_options())
        .into_offset_iter()
        .filter(|(event, _)| matches!(event, Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock)))
        .map(|(_, range)| range);
    let mut found = Vec::new();
    let mut from = 0;
    for range in hidden.chain(std::iter::once(body.len()..body.len())) {
        let shown = body.get(from..range.start).unwrap_or_default();
        found.extend(shown.lines().filter_map(|line| {
            let label = line.trim().strip_prefix('(')?.strip_suffix(")=")?;
            Some(label_key(label))
        }));
        from = range.end;
    }
    found
}

/// The words where an id would be: right after a quote or `=`, after a `#` in
/// braces or in a comment, and in `(id)=` at the start of a line. The second set
/// leaves out quotes and `=` after another name.
fn declared(source: &str) -> (HashSet<String>, HashSet<String>) {
    // With `#` no two words share a part, so this is linear.
    let ends = |c: char| c.is_whitespace() || "\"'`<>{}=#".contains(c);
    let (mut words, mut ids) = (HashSet::new(), HashSet::new());
    for line in source.lines() {
        if let Some((id, _)) = line
            .trim_start()
            .strip_prefix('(')
            .and_then(|l| l.split_once(")="))
        {
            words.insert(id.to_owned());
            ids.insert(id.to_owned());
        }
    }
    let mut previous = ' ';
    // Whether a brace is open on this line.
    let mut brace = false;
    for (at, c) in source.char_indices() {
        brace = (brace || c == '{') && !matches!(c, '}' | '\n');
        let id = c == '#'
            && (previous == '{' || previous == ':' || previous.is_whitespace())
            && (brace || source[..at].trim_end().ends_with("<!--"));
        let opens = matches!(c, '"' | '\'' | '=') || (previous == '{' && c == '`') || id;
        previous = c;
        if opens {
            let word = source[at + 1..].split(ends).next().unwrap_or_default();
            if !word.is_empty() {
                let before = source[..at].trim_end_matches(|c: char| "\"'`{= ".contains(c));
                let named = ["id", "name"].iter().any(|name| {
                    before.strip_suffix(name).is_some_and(|rest| {
                        !rest.ends_with(|c: char| c.is_alphanumeric() || "-_".contains(c))
                    })
                });
                if id || named {
                    ids.insert(word.to_owned());
                }
                words.insert(word.to_owned());
            }
        }
    }
    (words, ids)
}

/// The text of the `<h1>` to `<h6>` elements that open in `range`.
fn html_headings(body: &str, range: &Range<usize>) -> Vec<String> {
    let html = &body[range.clone()];
    let mut found = Vec::new();
    for (at, _) in html.match_indices(['h', 'H']) {
        let bytes = html.as_bytes();
        let level = matches!(bytes.get(at + 1), Some(b'1'..=b'6'));
        let ends = matches!(bytes.get(at + 2), Some(b) if b.is_ascii_whitespace() || *b == b'>');
        if at == 0 || bytes[at - 1] != b'<' || !level || !ends {
            continue;
        }
        // shortcut: a longer heading is not seen, raise it if one turns up.
        let text = body[range.start + at..]
            .chars()
            .take(1000)
            .collect::<String>();
        let shown: String = text
            .split('<')
            .take_while(|part| !part.starts_with("/h") && !part.starts_with("/H"))
            .filter_map(|part| part.split_once('>').map(|(_, shown)| shown))
            .collect();
        found.push(decode_references(shown.trim()).0);
    }
    found
}

/// For the attribute value at `at`: where its tag starts, whether the attribute
/// is `name`, and whether the tag is `<a>`.
fn attribute(body: &str, from: usize, at: usize) -> Option<(usize, bool, bool)> {
    let bytes = body.as_bytes();
    // shortcut: ids further into a tag are not proposed, raise it if one is.
    let from = from.max(at.saturating_sub(1000));
    let tag = from + bytes[from..at].iter().rposition(|&b| b == b'<')?;
    let before = bytes[tag..at].trim_ascii_end();
    let before = before
        .strip_suffix(b"\"")
        .or(before.strip_suffix(b"'"))
        .unwrap_or(before)
        .trim_ascii_end();
    let before = before.strip_suffix(b"=")?.trim_ascii_end();
    let name = before.len() >= 4 && before[before.len() - 4..].eq_ignore_ascii_case(b"name");
    let link = matches!(bytes.get(tag + 1), Some(b'a' | b'A'))
        && bytes.get(tag + 2).is_some_and(u8::is_ascii_whitespace);
    Some((tag, name, link))
}

/// GitHub's heading slug, without the duplicate suffix.
pub fn slug(heading: &str) -> String {
    slug_untrimmed(heading.trim())
}

fn slug_untrimmed(heading: &str) -> String {
    heading
        .to_lowercase()
        .chars()
        .filter(|&c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') || joins(c))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// Accents written as their own character and the emoji selector, which GitHub
/// keeps.
fn joins(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{fe0f}')
}

/// Punctuation, symbols and emoji that all renderers here drop.
fn removed(c: char) -> bool {
    matches!(c,
        '\u{a1}'..='\u{a9}' | '\u{ab}'..='\u{b1}' | '\u{b4}' | '\u{b6}'..='\u{b8}'
        | '\u{bb}' | '\u{bf}' | '\u{d7}' | '\u{f7}' | '\u{2010}'..='\u{2027}'
        | '\u{2030}'..='\u{205e}' | '\u{20a0}'..='\u{20cf}' | '\u{2190}'..='\u{23ff}'
        | '\u{2500}'..='\u{2bff}' | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}'
        | '\u{ff01}'..='\u{ff0f}' | '\u{ff1a}'..='\u{ff20}' | '\u{1f000}'..='\u{1faff}')
}

/// What must be equal in a link and in the heading or id that it means: the
/// letters and digits without case, where numbers split, a minus before a
/// number, and `+` and `#`, as in C++ and C#.
fn key(s: &str) -> String {
    #[cfg(test)]
    tests::KEYS.set(tests::KEYS.get() + 1);
    let mut key = String::new();
    let mut split = false;
    let mut chars = s.chars().flat_map(char::to_lowercase).peekable();
    let mut previous = ' ';
    while let Some(c) = chars.next() {
        let digit = |c: Option<char>| c.is_some_and(char::is_numeric);
        if c.is_alphanumeric() || joins(c) && c != '\u{fe0f}' {
            if split && c.is_numeric() && digit(key.chars().next_back()) {
                key.push('.');
            }
            key.push(c);
            split = false;
        } else {
            split = true;
            let minus = c == '-' && !previous.is_alphanumeric() && digit(chars.peek().copied());
            if minus || matches!(c, '+' | '#') {
                key.push(c);
            }
        }
        previous = c;
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::sample::select;
    use std::cell::Cell;

    thread_local! {
        /// How many keys this test has worked out.
        pub(super) static KEYS: Cell<usize> = const { Cell::new(0) };
    }

    /// The rule of [`Anchors::candidate`] in its plain form, which works out the
    /// key of every anchor again for each link.
    fn plain<'a>(anchors: &'a Anchors, fragment: &str) -> Option<&'a str> {
        if anchors.doubt(fragment).is_some() && !anchors.only_letters_differ(fragment) {
            return None;
        }
        if anchors.partial || anchors.declared.contains(fragment) {
            return None;
        }
        let wanted = key(fragment);
        if !wanted.contains(char::is_alphanumeric) {
            return None;
        }
        let same = |anchor: &str, of: &str| of == wanted || key(anchor) == wanted;
        let mut matches = anchors.canonical.iter().filter(|(a, p)| same(a, &p.key));
        let (Some((only, proof)), None) = (matches.next(), matches.next()) else {
            return None;
        };
        let rival = anchors.rivals.iter().any(|(a, k)| a != only && same(a, k));
        let lost = proof.key != wanted;
        (!rival && !lost && (proof.plain || !anchors.other_generator)).then_some(only)
    }

    #[test]
    fn the_keys_of_a_page_are_worked_out_once() {
        let page: String = (0..200).map(|n| format!("# Part {n} end\n\n")).collect();
        let anchors = Anchors::of(&page);
        assert_eq!(anchors.candidate("Part_0_end"), Some("part-0-end"));
        KEYS.set(0);
        for n in 1..200 {
            let expected = format!("part-{n}-end");
            let found = anchors.candidate(&format!("Part_{n}_end"));
            assert_eq!(found, Some(expected.as_str()));
        }
        assert_eq!(KEYS.get(), 199, "one key for each link");
    }

    #[test]
    fn a_rival_or_a_lost_sign_stops_a_repair() {
        for (page, link, expected) in [
            ("# Foo Bar\n\n<h2>Other</h2>\n", "Foo_Bar", Some("foo-bar")),
            ("# Foo Bar\n\n<h2>FooBar</h2>\n", "Foo_Bar", None),
            ("# Foo Bar\n\n# FooBar\n", "Foo_Bar", None),
            ("# Foo C\n", "Foo_C", Some("foo-c")),
            ("# Foo C#\n", "Foo_C", None),
            ("# Foo C#\n", "Foo_C#", Some("foo-c")),
        ] {
            let anchors = Anchors::of(page);
            assert_eq!(anchors.candidate(link), expected, "{page}");
            assert_eq!(plain(&anchors, link), expected, "{page}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 4000,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn a_candidate_is_the_one_of_the_plain_rule(
            parts in prop::collection::vec(select(vec![
                "# Foo Bar", "# Foo-Bar", "# FooBar", "# Foo Bar+", "# Foo  Bar!",
                "# Foo C", "# Foo C#", "# Foo 1.2", "# Foo 12", "# Foo -1", "# Foo 1",
                "# \u{c9}lan Bar", "# Foo Bar {#foo-c}", "# Foo <b>Bar</b>", "# Foo Bar 1",
                "<a id=\"foo_bar\"></a>", "<a name=\"Foo.Bar\"></a>", "<a id=\"foo-c\"></a>",
                "<h2>Foo bar</h2>", "<h2>Foo C#</h2>", "<!--\n\n# FooBar\n\n-->",
                "```\n# Foo Bar\n```", "```html\n<a id=\"fooc\"></a>\n```", "{/*", "*/}",
            ]), 0..6),
            links in prop::collection::vec(select(vec![
                "Foo_Bar", "FooBar", "foo.bar", "FOO-BAR-1", "foo_bar+", "foobar1", "Foo_C",
                "Foo_C#", "fooc", "Foo_12", "Foo_1_2", "foo_1.2", "Foo_-1", "Foo_1",
                "\u{c9}lan_Bar", "foo", "_", "",
            ]), 1..6),
            other_generator: bool,
        ) {
            let page = parts.join("\n\n");
            for mut anchors in [Anchors::of(&page), Anchors::of_mdx(&page)] {
                anchors.other_generator = other_generator;
                for link in &links {
                    let found = anchors.candidate(link);
                    prop_assert_eq!(found, plain(&anchors, link), "{} {}", &page, link);
                }
            }
        }
    }
}
