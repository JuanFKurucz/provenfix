//! Check the Markdown outline without rewriting the document.

use super::{File, Issue};
use crate::extract::markdown_options;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::collections::HashSet;

pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    let mut events = Parser::new_ext(&file.text, markdown_options()).into_offset_iter();
    let mut outline: Vec<(usize, usize)> = Vec::new();
    let mut titles = HashSet::new();
    let mut saw_h1 = false;
    let mut line = 1;
    let mut offset = 0;
    while let Some((event, range)) = events.next() {
        let Event::Start(Tag::Heading { level, .. }) = event else {
            continue;
        };
        let level = level as usize;
        let gap = &file.text[offset..range.start];
        line += gap.matches(['\r', '\n']).count() - gap.matches("\r\n").count();
        offset = range.start;

        let mut text = String::new();
        for (inline, _) in events.by_ref() {
            match inline {
                Event::End(TagEnd::Heading(_)) => break,
                Event::Text(t) | Event::Code(t) => text.push_str(&t),
                Event::SoftBreak | Event::HardBreak => text.push(' '),
                _ => {}
            }
        }
        let title = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();

        if let Some(&(previous, _)) = outline.last()
            && level > previous + 1
        {
            out.push(Issue::warning(
                file,
                line,
                "HDG001",
                format!("Heading skips a level from H{previous} to H{level}"),
            ));
        }
        if title.is_empty() {
            out.push(Issue::warning(file, line, "HDG002", "Heading has no text"));
        }
        if level == 1 {
            if saw_h1 {
                out.push(Issue::warning(
                    file,
                    line,
                    "HDG003",
                    "Additional H1 heading",
                ));
            }
            saw_h1 = true;
        }

        // The parent's source line identifies the section even if its title repeats.
        while outline.last().is_some_and(|&(depth, _)| depth >= level) {
            outline.pop();
        }
        let parent = outline.last().map_or(0, |&(_, start)| start);
        if !title.is_empty() && !titles.insert((parent, title)) {
            out.push(Issue::warning(
                file,
                line,
                "HDG004",
                "Repeated heading under the same parent",
            ));
        }
        outline.push((level, line));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warnings(text: &str) -> Vec<(usize, &'static str)> {
        let file = File {
            path: "docs/a.md".into(),
            text: text.into(),
        };
        let mut out = Vec::new();
        check(&file, &mut out);
        out.into_iter()
            .map(|issue| (issue.line, issue.code))
            .collect()
    }

    #[test]
    fn reports_skips_empty_headings_and_extra_h1_on_source_lines() {
        let input = "Title\r\n=====\r\n\r\n### Deep\r\n##\r\n# Next\r\n";
        assert_eq!(
            warnings(input),
            [(4, "HDG001"), (5, "HDG002"), (6, "HDG003")]
        );
    }

    #[test]
    fn compares_visible_titles_only_within_their_parent() {
        let input = "# Guide\n## A\n### [État](a)   *local*\n#### Detail\n\
                     ### état `local` {#other}\n## B\n### État local\n";
        assert_eq!(warnings(input), [(5, "HDG004")]);
    }

    #[test]
    fn ignores_examples_and_allows_fragments_and_returns_to_shallower_levels() {
        let input = "---\n# Metadata\n# Comment\n---\n## Part\n\n~~~md\n# Code\n######\n~~~\n\n\
                     <!-- # Hidden -->\n\n### Item\n#### Detail\n## End\n";
        assert!(warnings(input).is_empty());
    }

    #[test]
    fn compares_multiline_setext_with_atx_from_the_first_source_line() {
        let input = "## Quick start\n\nQuick\nstart\n-----\n";
        assert_eq!(warnings(input), [(3, "HDG004")]);
    }

    #[test]
    fn separates_children_of_repeated_parents_and_skips_blank_duplicates() {
        let input = "# Guide\n## A\n### Item\n## A\n### Item\n##\n##\n";
        assert_eq!(
            warnings(input),
            [(4, "HDG004"), (6, "HDG002"), (7, "HDG002")]
        );
    }
}
