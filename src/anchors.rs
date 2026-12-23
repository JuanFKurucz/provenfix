//! Heading anchors of a Markdown file, and the single-candidate repair rule.

use crate::extract::{RawText, html_attributes, markdown_options, mask_mdx_comments, strip_bom};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The anchors a Markdown document offers.
#[derive(Debug, Default)]
pub struct Anchors {
    /// Anchors that may be proposed as a replacement.
    canonical: BTreeSet<String>,
    /// Spellings other renderers generate; accepted, never proposed.
    variants: HashSet<String>,
    /// An HTML `id` or `name` could not be read, so any link may be valid.
    unreadable: bool,
}

impl Anchors {
    /// Collects the anchors of an MDX document, ignoring `{/* comments */}`.
    pub fn of_mdx(source: &str) -> Self {
        Self::of(&mask_mdx_comments(source))
    }

    /// Collects heading slugs, explicit heading ids and HTML `id`/`name` values.
    pub fn of(source: &str) -> Self {
        let (_, body) = strip_bom(source);
        let mut anchors = Self::default();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut heading: Option<String> = None;
        let mut image = 0usize;
        let mut quotes = 0usize;
        let mut raw = RawText::new(body);
        // The current heading is inside a raw text element.
        let mut hidden = false;
        for (event, range) in Parser::new_ext(body, markdown_options()).into_offset_iter() {
            match event {
                Event::Start(Tag::Heading { id, .. }) => {
                    heading = Some(String::new());
                    hidden = raw.open.is_some();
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
                    anchors.variants.extend(found.drain(..).map(|l| l.url));
                    anchors.unreadable |=
                        html_attributes(body, range, quotes, names, Some(&mut raw), &mut found);
                    anchors.canonical.extend(found.into_iter().map(|l| l.url));
                }
                Event::Start(Tag::BlockQuote(_)) => quotes += 1,
                Event::End(TagEnd::BlockQuote(_)) => quotes = quotes.saturating_sub(1),
                _ => {}
            }
        }
        anchors
    }

    fn add(&mut self, anchor: String, hidden: bool) {
        if hidden {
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
            || fragment == "top"
            || fragment.starts_with(":~:")
            || line_reference
            || self.canonical.contains(fragment)
            || self.variants.contains(fragment)
    }

    /// The only anchor spelling the same letters and digits as `fragment`,
    /// ignoring case and punctuation. `None` when there are zero or several, or
    /// when the document has an HTML `id` or `name` that could not be read.
    pub fn candidate(&self, fragment: &str) -> Option<&str> {
        if self.unreadable {
            return None;
        }
        let wanted = letters(fragment);
        let mut matches = self.canonical.iter().filter(|a| letters(a) == wanted);
        match (wanted.is_empty(), matches.next(), matches.next()) {
            (false, Some(only), None) => Some(only),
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
