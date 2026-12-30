use super::{File, Issue};
use crate::extract::markdown_options;
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};

const MAX_JSON_BLOCK: usize = 64 * 1024;

pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    if !file.is_markdown() {
        return;
    }
    let mut events = Parser::new_ext(&file.text, markdown_options()).into_offset_iter();
    let (mut previous, mut line) = (0, 1);
    while let Some((event, block)) = events.next() {
        let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = event else {
            continue;
        };
        line += file.text[previous..block.start].matches('\n').count();
        previous = block.start;
        let language = info.split_whitespace().next().unwrap_or_default();
        let json = language.eq_ignore_ascii_case("json");
        let oversized = block.len() > MAX_JSON_BLOCK;
        let mut body = String::new();
        let mut content_end = file.text[block.clone()]
            .find(['\r', '\n'])
            .map_or(block.end, |offset| block.start + offset);
        for (event, span) in events.by_ref() {
            match event {
                Event::End(TagEnd::CodeBlock) => break,
                Event::Text(text) => {
                    content_end = span.end;
                    if json && !oversized {
                        body.push_str(&text);
                    }
                }
                _ => {}
            }
        }

        // Implicit ends emit the same End event. Only an explicit closer leaves
        // a fence after both the opening line and the last literal text event.
        let closed = file
            .text
            .get(content_end..block.end)
            .is_some_and(|tail| tail.contains("```") || tail.contains("~~~"));
        if !closed {
            out.push(Issue::warning(
                file,
                line,
                "FNC001",
                "Add a closing fence to this code block.",
            ));
        }
        if language.is_empty() {
            out.push(Issue::warning(
                file,
                line,
                "FNC002",
                "Specify a language or text on the opening fence.",
            ));
        }
        if !closed || !json {
            continue;
        }
        if oversized {
            out.push(Issue::warning(
                file,
                line,
                "JSON003",
                "This JSON example was not checked because the fenced block exceeds 64 KiB.",
            ));
        } else if let Err(err) = serde_json::from_str::<serde_json::Value>(&body) {
            if super::json::is_parser_limit(&err) {
                out.push(Issue::warning(
                    file,
                    line,
                    "JSON003",
                    "A nesting or number limit prevented a full check of this JSON example.",
                ));
                continue;
            }
            out.push(Issue::error(
                file,
                line,
                "FNC003",
                "Fix the JSON syntax or change the language label.",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(text: &str) -> Vec<(&'static str, usize)> {
        let file = File {
            path: "docs/example.md".into(),
            text: text.into(),
        };
        let mut issues = Vec::new();
        check(&file, &mut issues);
        issues.into_iter().map(|i| (i.code, i.line)).collect()
    }

    #[test]
    fn reports_opening_lines_and_does_not_validate_truncated_json() {
        let text = "Intro\r\n\r\n~~~   \r\n~~~\r\n\r\n````json\r\n{\r\n```";
        assert_eq!(findings(text), [("FNC002", 3), ("FNC001", 6)]);
        assert_eq!(findings("~~~text"), [("FNC001", 1)]);
        assert_eq!(findings("```text\n    ```"), [("FNC001", 1)]);
    }

    #[test]
    fn respects_markdown_containers_and_literal_examples() {
        let text = "    ```\n\n- item\n\n    ~~~json\n    [1]\n    ~~~~\n\n> ````md\n> ```json\n> {\n> ```\n> `````  ";
        assert!(findings(text).is_empty());
        assert_eq!(findings("> ```text\n> content\n\noutside"), [("FNC001", 1)]);
    }

    #[test]
    fn checks_json_only_and_uses_the_parsed_body() {
        let text = "> ~~~json\n> {\n> \"ok\": true\n> }\n> ~~~\n\n```jsonc\n// comment\n```\n\n~~~JSON title\n[1,]\n~~~";
        assert_eq!(findings(text), [("FNC003", 11)]);
        assert_eq!(findings("```json\n```"), [("FNC003", 1)]);
    }

    #[test]
    fn warns_only_above_the_size_limit_for_closed_json_blocks() {
        let body = "x".repeat(MAX_JSON_BLOCK - "~~~json\n\n~~~".len());
        assert_eq!(findings(&format!("~~~json\n{body}\n~~~")), [("FNC003", 1)]);
        assert_eq!(
            findings(&format!("~~~json\n{body}x\n~~~")),
            [("JSON003", 1)]
        );
        assert_eq!(findings(&format!("~~~~json\n{body}\n~~~")), [("FNC001", 1)]);
        assert!(findings(&format!("~~~jsonc\n{body}\n~~~")).is_empty());
    }

    #[test]
    fn parser_limits_warn_even_when_they_hide_a_later_error() {
        let deep = format!("{}{}", "[".repeat(150), "]".repeat(150));
        for body in ["[1e999,]", "1e500", &deep] {
            let file = File {
                path: "example.md".into(),
                text: format!("Intro\n\n~~~json\n{body}\n~~~"),
            };
            let mut issues = Vec::new();
            check(&file, &mut issues);
            assert_eq!(issues.len(), 1, "{body}");
            assert_eq!((issues[0].code, issues[0].line), ("JSON003", 3));
            assert_eq!(issues[0].severity, super::super::Severity::Warning);
        }
    }

    #[test]
    fn ignores_non_markdown() {
        let file = File {
            path: "docs/example.rst".into(),
            text: "```".into(),
        };
        let mut issues = Vec::new();
        check(&file, &mut issues);
        assert!(issues.is_empty());
    }
}
