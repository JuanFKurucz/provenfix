use super::{File, Issue};
use crate::extract::markdown_options;
use pulldown_cmark::{BrokenLink, Event, LinkType, Parser, Tag};
use std::collections::HashSet;

/// `[//]: # (note)` is the usual way to write a comment in Markdown.
fn is_comment(address: &str, title: bool) -> bool {
    matches!(address, "" | "#") && title
}

pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    let text = file.text.as_str();
    if !text.contains('[') {
        return;
    }
    let mut missing = Vec::new();
    let broken = |link: BrokenLink<'_>| {
        if link.link_type == LinkType::Reference {
            missing.push(link.span.start);
        }
        None
    };
    let mut events = Parser::new_with_broken_link_callback(text, markdown_options(), Some(broken))
        .into_offset_iter();
    let mut used = HashSet::new();
    let mut covered = vec![false; text.len()];
    let mut end = 0;
    let mut expanded = 0usize;
    while let Some((event, span)) = events.next() {
        // Nested events share their parent's range. Mark each byte at most once.
        if span.end > end {
            covered[end.max(span.start)..span.end].fill(true);
            end = span.end;
        }
        if let Event::Start(Tag::Link { id, .. } | Tag::Image { id, .. }) = event
            && !id.is_empty()
            && let Some(def) = events.reference_definitions().get(&id)
        {
            used.insert(def.span.start);
            expanded += def.dest.len() + def.title.as_ref().map_or(0, |title| title.len());
        }
    }

    let defs = events.reference_definitions();
    let mut findings = Vec::new();
    for (_, def) in defs.iter() {
        covered[def.span.clone()].fill(true);
        // pulldown-cmark can stop resolving references after its expansion budget.
        if expanded < text.len().max(100_000)
            && !used.contains(&def.span.start)
            && !is_comment(&def.dest, def.title.is_some())
        {
            findings.push((def.span.start, "REF003", "Unused reference definition"));
        }
    }

    // Only the winning definition appears in RefDefs. Reparse single lines in
    // top-level gaps, excluding both rendered content and winning definitions.
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let pos = start;
        start += line.len();
        if !line.trim_start().starts_with('[') || covered[pos..start].contains(&true) {
            continue;
        }
        let candidate = Parser::new_ext(line, markdown_options());
        if let Some((label, def)) = candidate.reference_definitions().iter().next()
            && !is_comment(&def.dest, def.title.is_some())
            && defs.get(label).is_some_and(|first| first.span.start < pos)
        {
            findings.push((pos, "REF001", "Duplicate reference definition"));
        }
    }
    drop(events);
    for pos in missing {
        findings.push((pos, "REF002", "Undefined reference label"));
    }
    findings.sort_unstable();
    let (mut previous, mut line) = (0, 1);
    for (pos, code, message) in findings {
        line += text[previous..pos].bytes().filter(|b| *b == b'\n').count();
        previous = pos;
        out.push(Issue::warning(file, line, code, message));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagnostics(text: &str) -> Vec<(usize, &'static str)> {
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
    fn a_comment_is_no_definition() {
        for text in [
            "[//]: # (a note)\n\n[//]: # (a note)\n",
            "[comment]: <> (a note)\n[comment]: <> (b)\n",
            "[//]: # \"a note\"\n",
        ] {
            assert_eq!(diagnostics(text), [], "{text}");
        }
    }

    #[test]
    fn reports_duplicates_and_missing_links_and_images_in_source_order() {
        let text = "[Read][some label]\r\n\r\n[Some  Label]: a\r\n[SOME LABEL]: b\r\n\
                    [some label]: c\r\n\r\n[See][missing]\r\n![Photo][absent]\r\n\r\n[Unused]: d";
        assert_eq!(
            diagnostics(text),
            [
                (4, "REF001"),
                (5, "REF001"),
                (7, "REF002"),
                (8, "REF002"),
                (10, "REF003")
            ]
        );
    }

    #[test]
    fn counts_shortcut_collapsed_and_image_references() {
        let text = "[one] [TWO][] ![photo][Three]\n\n[ONE]: a\n[two]: b\n[three]: c";
        assert!(diagnostics(text).is_empty());
    }

    #[test]
    fn ignores_literal_and_ambiguous_syntax() {
        let text = r#"---
title: [a][missing]
---
[id]: a

[id] [plain] [empty][] \[a][missing] `[a][missing]`

<!--
[id]: b
[a][missing]
-->

    [id]: b
    [a][missing]

~~~
[id]: b
[a][missing]
~~~

Paragraph
[id]: ordinary text
"#;
        assert!(diagnostics(text).is_empty());
    }
}
