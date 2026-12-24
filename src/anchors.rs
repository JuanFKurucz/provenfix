//! Heading anchors of a Markdown file, and the single-candidate repair rule.

use crate::extract::{RawText, Scan, has_raw_text, html_attributes, markdown_options, strip_bom};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The anchors a Markdown document offers.
#[derive(Debug, Default)]
pub struct Anchors {
    /// Anchors that may be proposed as a replacement.
    canonical: BTreeSet<String>,
    /// Spellings other renderers generate; accepted, never proposed.
    variants: HashSet<String>,
    /// Anchors that may exist, such as those in what looks like a comment. They
    /// prove nothing, but one that is similar to a repair makes it uncertain.
    rivals: HashSet<String>,
    /// An `id` or `name` could not be read, so any link may be valid.
    unreadable: bool,
}

impl Anchors {
    /// Collects the anchors of an MDX document, ignoring comments in braces.
    pub fn of_mdx(source: &str) -> Self {
        let mut anchors = Self::collect(&Scan::new(source, true), true, true);
        // What was taken for a comment may be text on the page, and it may hide
        // the start of a code sample.
        let all = Self::of(source);
        anchors.unreadable |= all.unreadable;
        anchors.confirm(all);
        anchors
    }

    /// Collects heading slugs, explicit heading ids and HTML `id`/`name` values.
    pub fn of(source: &str) -> Self {
        let scan = Scan::new(source, false);
        let mut anchors = Self::collect(&scan, false, true);
        if has_raw_text(source) {
            anchors.confirm(Self::collect(&scan, false, false));
        }
        anchors
    }

    /// Proposes only what another reading of the document has too. An anchor
    /// that only the other one has makes a similar repair uncertain.
    fn confirm(&mut self, other: Self) {
        let (agreed, doubtful) = std::mem::take(&mut self.canonical)
            .into_iter()
            .partition(|a| other.canonical.contains(a));
        self.canonical = agreed;
        for anchor in doubtful {
            self.add(anchor, true);
        }
        let more = other.variants.into_iter();
        self.rivals
            .extend(more.filter(|a| !self.variants.contains(a)));
        self.rivals.extend(other.canonical);
        self.rivals.extend(other.rivals);
    }

    fn collect(scan: &Scan, mdx: bool, skip_raw: bool) -> Self {
        let (bom, body) = strip_bom(&scan.text);
        // Where the values that were read start.
        let mut read = HashSet::new();
        let mut anchors = Self::default();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut heading: Option<String> = None;
        let mut image = 0usize;
        let mut quotes = 0usize;
        let mut raw = if skip_raw {
            RawText::new(body, mdx)
        } else {
            RawText::default()
        };
        // The current heading is in a raw text element or a possible comment.
        let mut hidden = false;
        for (event, range) in Parser::new_ext(body, markdown_options()).into_offset_iter() {
            match event {
                Event::Start(Tag::Heading { id, .. }) => {
                    heading = Some(String::new());
                    hidden = range.start < raw.until || scan.in_doubt(range.start + bom);
                    if let Some(id) = id {
                        anchors.add(id.into_string(), hidden);
                    }
                }
                Event::End(TagEnd::Heading(_)) => {
                    if let Some(text) = heading.take() {
                        anchors.add_heading(&text, hidden, &mut seen);
                    }
                }
                Event::Start(Tag::Image { .. }) => image += 1,
                Event::End(TagEnd::Image) => image = image.saturating_sub(1),
                Event::Text(t) | Event::Code(t) if image == 0 => {
                    if let Some(h) = &mut heading {
                        h.push_str(&t);
                    }
                }
                Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => {
                    let names = &["id", "name"];
                    let mut found = Vec::new();
                    // GitHub escapes raw text tags, which makes their content real.
                    html_attributes(body, range.clone(), quotes, names, None, &mut found);
                    read.extend(found.iter().map(|l| l.range.start + bom));
                    for link in found.drain(..) {
                        anchors.add(link.url, true);
                    }
                    anchors.unreadable |=
                        html_attributes(body, range, quotes, names, Some(&mut raw), &mut found);
                    for link in found {
                        // An unquoted value could be text in a script.
                        let hidden = !link.editable || scan.in_doubt(link.range.start + bom);
                        anchors.add(link.url, hidden);
                    }
                }
                Event::Start(Tag::BlockQuote(_)) => quotes += 1,
                Event::End(TagEnd::BlockQuote(_)) => quotes = quotes.saturating_sub(1),
                _ => {}
            }
        }
        // JSX attributes, or a tag that the Markdown parser takes for text.
        anchors.unreadable |= scan.ids.iter().any(|at| !read.contains(at));
        anchors
    }

    /// Whether the anchor is only in a part that may not be shown.
    pub(crate) fn may_contain(&self, fragment: &str) -> bool {
        self.rivals.contains(fragment)
    }

    fn add(&mut self, anchor: String, hidden: bool) {
        if hidden {
            self.rivals.insert(anchor.clone());
            self.variants.insert(anchor);
        } else {
            self.canonical.insert(anchor);
        }
    }

    fn add_heading(&mut self, text: &str, hidden: bool, seen: &mut HashMap<String, usize>) {
        let base = slug(text);
        let mut unique = base.clone();
        while seen.contains_key(&unique) {
            let n = seen.entry(base.clone()).or_default();
            *n += 1;
            unique = format!("{base}-{n}");
        }
        seen.insert(unique.clone(), 0);
        // Python-Markdown (MkDocs) collapses runs of separators.
        let collapsed: Vec<&str> = unique.split('-').filter(|p| !p.is_empty()).collect();
        self.variants.insert(collapsed.join("-"));
        self.add(unique, hidden);
    }

    /// Whether a (percent-decoded) fragment resolves in this document.
    pub fn contains(&self, fragment: &str) -> bool {
        let fragment = fragment.strip_prefix("user-content-").unwrap_or(fragment);
        let line_reference = fragment
            .strip_prefix('L')
            .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
        fragment.is_empty()
            || fragment.eq_ignore_ascii_case("top")
            || fragment.starts_with(":~:")
            || line_reference
            || self.canonical.contains(fragment)
            || self.variants.contains(fragment)
    }

    /// The only anchor spelling the same letters and digits as `fragment`,
    /// ignoring case and punctuation. `None` when there are zero or several,
    /// also counting those that only may exist, or when the document has an `id` or `name` that could not be read.
    pub fn candidate(&self, fragment: &str) -> Option<&str> {
        if self.unreadable {
            return None;
        }
        let wanted = letters(fragment);
        let mut matches = self.canonical.iter().filter(|a| letters(a) == wanted);
        match (wanted.is_empty(), matches.next(), matches.next()) {
            (false, Some(only), None) => {
                let mut rivals = self.rivals.iter().filter(|a| *a != only);
                (!rivals.any(|a| letters(a) == wanted)).then_some(only)
            }
            _ => None,
        }
    }
}

/// GitHub's heading slug, without the duplicate suffix.
pub fn slug(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

fn letters(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}
