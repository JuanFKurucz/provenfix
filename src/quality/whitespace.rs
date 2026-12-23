use super::{File, Issue};

/// Report only the first occurrence of each whitespace problem in a file.
pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    let markdown = file.is_markdown();
    let mut rest = file.text.as_str();
    let mut line = 1;
    let mut first_ending = None;
    let mut mixed = false;
    let mut trailing = false;

    while !rest.is_empty() {
        let end = rest.find(['\r', '\n']).unwrap_or(rest.len());
        let (body, suffix) = rest.split_at(end);
        let trimmed = body.trim_end_matches([' ', '\t']);
        let hard_break =
            markdown && !suffix.is_empty() && !trimmed.is_empty() && &body[trimmed.len()..] == "  ";
        if !trailing && !hard_break && trimmed.len() != body.len() {
            out.push(Issue::warning(
                file,
                line,
                "WSP003",
                "Review trailing spaces or tabs.",
            ));
            trailing = true;
        }

        if suffix.is_empty() {
            out.push(Issue::warning(file, line, "WSP002", "Add a final newline."));
            break;
        }
        let (ending, next) = suffix.split_at(if suffix.starts_with("\r\n") { 2 } else { 1 });
        if !mixed && *first_ending.get_or_insert(ending) != ending {
            out.push(Issue::warning(
                file,
                line,
                "WSP001",
                "Use consistent line endings.",
            ));
            mixed = true;
        }
        rest = next;
        line += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::super::Severity;
    use super::*;

    fn warnings(path: &str, text: &str) -> Vec<(&'static str, usize)> {
        let file = File {
            path: path.into(),
            text: text.into(),
        };
        let mut issues = Vec::new();
        check(&file, &mut issues);
        issues
            .into_iter()
            .map(|issue| {
                assert!(matches!(issue.severity, Severity::Warning));
                (issue.code, issue.line)
            })
            .collect()
    }

    #[test]
    fn accepts_empty_files_consistent_endings_and_markdown_breaks() {
        for text in ["", "\n", "a\rb\r", "a  \nb\n", "á  \r\nb\r\n", "a\u{a0}\n"] {
            assert!(warnings("a.md", text).is_empty());
        }
    }

    #[test]
    fn reports_each_problem_once_at_the_first_affected_line() {
        assert_eq!(
            warnings("a.md", "a  \r\nb\n  \r\nc\t\rd "),
            [("WSP001", 2), ("WSP003", 3), ("WSP002", 5)]
        );
        assert_eq!(warnings("a.md", "a\rb\r\n"), [("WSP001", 2)]);
    }

    #[test]
    fn distinguishes_trailing_whitespace_from_markdown_breaks() {
        assert_eq!(warnings("a.txt", "a  \nb\n"), [("WSP003", 1)]);
        for text in ["a \n", "a\t\r\n", "a   \n", "  \n"] {
            assert_eq!(warnings("a.md", text), [("WSP003", 1)]);
        }
        assert_eq!(warnings("a.md", "a  "), [("WSP003", 1), ("WSP002", 1)]);
    }
}
