//! Complete Git conflict hunks outside documentation examples.

use super::{File, Issue};
use pulldown_cmark::{Event, Parser, Tag};

pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    if !file.text.contains("<<<") {
        return;
    }
    let markdown = if file.is_markdown() {
        file.text.as_str()
    } else {
        ""
    };
    let mut examples = Parser::new_ext(markdown, crate::extract::markdown_options())
        .into_offset_iter()
        .filter_map(|(event, range)| {
            matches!(event, Event::Start(Tag::CodeBlock(_))).then_some(range)
        })
        .peekable();

    let mut opening = None;
    // The end of a code block that shows the start of a hunk of its own.
    let mut shown = None;
    let mut offset = 0;
    for (index, raw) in file.text.split_inclusive('\n').enumerate() {
        let start = offset;
        offset += raw.len();
        let Some((symbol, width)) = marker(raw.trim_end()) else {
            continue;
        };
        while examples.next_if(|range| range.end <= start).is_some() {}
        if let Some(block) = examples.peek().filter(|range| range.contains(&start)) {
            if symbol == b'<' {
                shown = Some(block.end);
            }
            // One side of an open conflict can start a fence that the other side never
            // closes. Its markers are then inside the block, but they are real.
            if opening.is_none() || shown == Some(block.end) {
                continue;
            }
        }

        // A diff3 ancestor section belongs to the first side of the same hunk.
        match (symbol, opening) {
            (b'<', _) => opening = Some((index + 1, width, false)),
            (b'=', Some((line, size, _))) if width == size => opening = Some((line, size, true)),
            (b'>', Some((line, size, true))) if width == size => {
                out.push(Issue::error(
                    file,
                    line,
                    "MRG001",
                    "Resolve the Git merge conflict and remove its markers.",
                ));
                opening = None;
            }
            _ => {}
        }
    }
}

fn marker(line: &str) -> Option<(u8, usize)> {
    let symbol = *line.as_bytes().first()?;
    if !matches!(symbol, b'<' | b'=' | b'>') {
        return None;
    }
    let width = line.bytes().take_while(|&byte| byte == symbol).count();
    let suffix = &line[width..];
    let labeled = symbol != b'=' && suffix.starts_with([' ', '\t']);
    (width >= 3 && (suffix.is_empty() || labeled)).then_some((symbol, width))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(path: &str, text: &str) -> Vec<Issue> {
        let file = File {
            path: path.into(),
            text: text.into(),
        };
        let mut out = Vec::new();
        check(&file, &mut out);
        out
    }

    #[test]
    fn reports_each_opening_including_diff3_and_custom_widths() {
        let text = "title\r\n<<<<<<< HEAD\r\na\r\n=======\r\nb\r\n>>>>>>> topic\r\n\
                    <<<<<<<<< HEAD\nlocal\n||||||||| base\nold\n=========\nremote\n>>>>>>>>> topic\n\
                    <<<<\n====\n>>>>";
        let out = findings("config.yml", text);
        assert_eq!(
            out.iter().map(|issue| issue.line).collect::<Vec<_>>(),
            [2, 7, 14]
        );
        assert!(out.iter().all(|issue| issue.code == "MRG001"));
    }

    #[test]
    fn ignores_documented_hunks_but_checks_after_the_fence() {
        let hunk = "<<<<<<< ours\na\n=======\nb\n>>>>>>> theirs";
        let text = format!("Café\n~~~~txt\n{hunk}\n~~~\n~~~~\n```\n{hunk}\n```\n{hunk}");
        let out = findings("doc.md", &text);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].line, 17);
        let indented = hunk.replace('\n', "\n   ");
        assert!(findings("doc.rst", &format!("Example::\n\n   {indented}")).is_empty());
    }

    #[test]
    fn finds_a_conflict_on_the_line_that_opens_a_fence() {
        let hunk =
            "<<<<<<< HEAD\n```bash\ncargo run\n=======\n```sh\ncargo test\n>>>>>>> topic\n```\n";
        let diff3 = hunk.replace("=======", "||||||| base\n```\nold\n=======");
        for hunk in [hunk, &hunk.replace('\n', "\r\n"), &diff3] {
            let text = format!("# Title\n\n{hunk}\nText.\n");
            let out = findings("doc.md", &text);
            assert_eq!(out.len(), 1, "{text}");
            assert_eq!(out[0].line, 3);
        }
    }

    #[test]
    fn a_stray_opening_does_not_join_an_example() {
        let hunk = "```\n<<<<<<< ours\na\n=======\nb\n>>>>>>> theirs\n```\n";
        let text = format!("<<<<<<< HEAD\n\nText.\n\n{hunk}");
        assert!(findings("doc.md", &text).is_empty());
        // A conflict around an example is still one conflict.
        let text = format!("<<<<<<< HEAD\n\n{hunk}\n=======\nb\n>>>>>>> topic\n");
        assert_eq!(findings("doc.md", &text).len(), 1);
    }

    #[test]
    fn refuses_headings_separators_and_incomplete_or_mismatched_hunks() {
        for text in [
            "Heading\n=======\n\n>>>>>>> quoted text",
            "<<<<<<< HEAD\n=======\n",
            "<<<<<<< HEAD\n>>>>>>> branch",
            "<<<<<<< HEAD\n======\n>>>>>>> branch",
            "<<<<<<< HEAD\n=======\n>>>>>>>> branch",
            "<<<<<<<label\n=======\n>>>>>>> branch",
            "<<<<<<< HEAD\n======= label\n>>>>>>> branch",
            "<<<<<<< HEAD\n=======\n>>>>>>>label",
            "<<\n==\n>>",
        ] {
            assert!(findings("doc.md", text).is_empty());
        }
    }
}
