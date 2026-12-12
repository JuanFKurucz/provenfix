use super::{File, Issue};
use crate::extract::markdown_options;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

#[derive(Default)]
struct Label {
    line: usize,
    text: String,
    uncertain: bool,
}

impl Label {
    // Keep a bounded amount of text per nested image or link.
    fn append(&mut self, text: &str) {
        if self.text.len() + text.len() > 128 {
            self.uncertain = true;
        } else {
            self.text.push_str(text);
        }
    }
}

pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    if !file.is_markdown() {
        return;
    }
    let mut open = Vec::new();
    let (mut offset, mut line) = (0, 1);
    let parser = Parser::new_ext(&file.text, markdown_options());
    for (event, range) in parser.into_offset_iter() {
        match event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => {
                let prefix = &file.text[offset..range.start];
                line += prefix.matches(['\r', '\n']).count() - prefix.matches("\r\n").count();
                offset = range.start;
                open.push(Label {
                    line,
                    ..Label::default()
                });
            }
            Event::End(kind @ (TagEnd::Link | TagEnd::Image)) => {
                let Some(label) = open.pop() else { continue };
                // An image's alternative text contributes to its enclosing link's name.
                if let Some(parent) = open.last_mut() {
                    parent.append(&label.text);
                    parent.uncertain |= label.uncertain;
                }
                if label.uncertain {
                    continue;
                }
                let name = label.text.trim();
                if kind == TagEnd::Image && name.is_empty() {
                    out.push(Issue::warning(
                        file,
                        label.line,
                        "A11Y001",
                        "Add alternative text unless this image is decorative.",
                    ));
                } else if kind == TagEnd::Link && name.is_empty() {
                    out.push(Issue::warning(
                        file,
                        label.line,
                        "A11Y002",
                        "Give this link descriptive text or a named image.",
                    ));
                } else if kind == TagEnd::Link && generic(name) {
                    out.push(Issue::warning(
                        file,
                        label.line,
                        "A11Y003",
                        "Replace generic link text with a description of the destination.",
                    ));
                }
            }
            _ => {
                let Some(label) = open.last_mut() else {
                    continue;
                };
                match event {
                    Event::Text(text) => label.append(&text),
                    Event::SoftBreak | Event::HardBreak => label.append(" "),
                    Event::InlineHtml(_) | Event::FootnoteReference(_) | Event::Code(_) => {
                        label.uncertain = true;
                    }
                    _ => {}
                }
            }
        }
    }
}

fn generic(name: &str) -> bool {
    let normalized = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    matches!(
        normalized.trim_end_matches(['.', '!', '…']),
        "here"
            | "click here"
            | "read more"
            | "learn more"
            | "this link"
            | "aquí"
            | "aqui"
            | "acá"
            | "aca"
            | "clic aquí"
            | "click aquí"
            | "haz clic aquí"
            | "haga clic aquí"
            | "hacé clic acá"
            | "leer más"
            | "ver más"
            | "más información"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(text: &str) -> Vec<(&'static str, usize)> {
        let file = File {
            path: "docs/a.md".into(),
            text: text.into(),
        };
        let mut out = Vec::new();
        check(&file, &mut out);
        out.iter().map(|issue| (issue.code, issue.line)).collect()
    }

    #[test]
    fn reports_empty_names_on_the_opening_lines() {
        let text = "Intro\r\n\r\n![ ](chart)\r\n[\n ](guide)\n\n![][ref]\n\n[ref]: chart";
        assert_eq!(
            findings(text),
            [("A11Y001", 3), ("A11Y002", 4), ("A11Y001", 7)]
        );
    }

    #[test]
    fn uses_image_alt_for_the_parent_link() {
        assert!(findings("[![Setup guide](icon)](guide)").is_empty());
        assert_eq!(findings("[![](icon) Setup](guide)"), [("A11Y001", 1)]);
        assert_eq!(
            findings("[![](icon)](guide)"),
            [("A11Y001", 1), ("A11Y002", 1)]
        );
    }

    #[test]
    fn only_matches_whole_generic_names() {
        let text =
            "[**Click**\nhere!](a)\n[VER   MÁS](b)\n[Haz clic aqu&iacute;][ref]\n\n[ref]: guide";
        assert_eq!(
            findings(text),
            [("A11Y003", 1), ("A11Y003", 3), ("A11Y003", 4)]
        );
        assert!(findings("[Click here for setup](guide) [Ver más ejemplos](examples)").is_empty());
    }

    #[test]
    fn skips_code_unresolved_references_and_ambiguous_markup() {
        let text = "`![](img)` [`here`](api) [<img alt='Guide' src='i'>](guide)\n\n```md\n[](a)\n```\n\n[][missing]";
        assert!(findings(text).is_empty());
        assert!(findings(&format!("[{}here](a)", "x".repeat(256))).is_empty());
    }
}
