use super::{File, Issue};

pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    if !is_suite(file) {
        return;
    }
    let mut js = Tokens(&file.text, false, false);
    let mut previous = "";
    let mut line = 1;
    loop {
        let before = js.0;
        let word = js.take();
        if word.is_empty() {
            break;
        }
        let newlines = before[..before.len() - js.0.len()].matches('\n').count();
        line += newlines;
        let statement = matches!(previous, "" | ";" | "{" | "}" | ")")
            || (newlines > 0 && !matches!(previous, "." | "function" | "new"));
        if statement && focused(word, js) {
            out.push(Issue::error(
                file,
                line,
                "TST001",
                "Remove the focused test or suite modifier so the full suite runs.",
            ));
        }
        previous = word;
    }
}

fn is_suite(file: &File) -> bool {
    let path = file.path.to_string_lossy().to_ascii_lowercase();
    let mut parts = path.split(['/', '\\']);
    let name = parts.next_back().unwrap_or_default();
    let Some((stem, _)) = name.rsplit_once('.') else {
        return false;
    };
    let mut suite = matches!(
        stem.rsplit('.').next(),
        Some("test" | "spec" | "cy" | "e2e")
    );
    for part in parts {
        match part {
            "test" | "tests" | "__tests__" | "spec" | "specs" | "e2e" | "playwright" => {
                suite = true
            }
            "example" | "examples" | "sample" | "samples" | "fixtures" | "__fixtures__"
            | "__mocks__" | "__snapshots__" | "docs" | "node_modules" => return false,
            _ => {}
        }
    }
    suite
        && !stem
            .split('.')
            .any(|part| matches!(part, "sample" | "example" | "fixture" | "min"))
}

// Look ahead a fixed number of tokens without consuming the rest of the suite.
fn focused(word: &str, mut js: Tokens<'_>) -> bool {
    let mut playwright_suite = false;
    match word {
        "fit" | "fdescribe" => {}
        "test" | "it" | "describe" => {
            if js.take() != "." {
                return false;
            }
            let mut modifier = js.take();
            if word == "test" && modifier == "describe" && js.take() == "." {
                playwright_suite = true;
                modifier = js.take();
            }
            if (playwright_suite && matches!(modifier, "parallel" | "serial"))
                || (word != "describe" && modifier == "concurrent")
            {
                if js.take() != "." {
                    return false;
                }
                modifier = js.take();
            }
            if modifier != "only" {
                return false;
            }
        }
        _ => return false,
    }
    match js.take() {
        "." => js.take() == "each" && matches!(js.take(), "(" | "`"),
        "(" => match js.take() {
            "'" | "\"" | "`" => js.take() == ",",
            "(" => playwright_suite && js.take() == ")" && js.take() == "=" && js.take() == ">",
            "function" => playwright_suite,
            _ => false,
        },
        _ => false,
    }
}

/// The rest of the text, and whether `/` divides there. After signs and words that
/// need a value it opens a regular expression. Last, whether `.` or `#` came before: in
/// `x.in / 2` the word is a name.
#[derive(Clone, Copy)]
struct Tokens<'a>(&'a str, bool, bool);

impl<'a> Tokens<'a> {
    // Return only the opening delimiter of a literal. Never inspect its contents as code.
    fn take(&mut self) -> &'a str {
        loop {
            self.0 = self.0.trim_start();
            if self.0.starts_with("//") {
                self.0 = self.0.split_once('\n').map_or("", |(_, tail)| tail);
            } else if let Some(rest) = self.0.strip_prefix("/*") {
                self.0 = rest.split_once("*/").map_or("", |(_, tail)| tail);
            } else {
                break;
            }
        }
        let divides = std::mem::replace(&mut self.1, true);
        let member = std::mem::replace(&mut self.2, false);
        if self.0.starts_with('/') && !divides {
            let (mut escaped, mut class) = (false, false);
            let end = self.0[1..]
                .chars()
                .take_while(|&c| c != '\n')
                // shortcut: a longer one is read as a division. It keeps a line of
                // many signs fast, so raise it only a little.
                .take(500)
                .scan(1, |at, c| {
                    *at += c.len_utf8();
                    let last = c == '/' && !escaped && !class;
                    class = !escaped && c == '[' || class && (escaped || c != ']');
                    escaped = !escaped && c == '\\';
                    Some((last, *at))
                })
                .find_map(|(last, at)| last.then_some(at));
            if let Some(end) = end {
                self.0 = &self.0[end..];
                return "/";
            }
        }
        let mut chars = self.0.chars();
        let Some(first) = chars.next() else {
            return "";
        };
        if matches!(first, '\'' | '"' | '`') {
            let quote = &self.0[..1];
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if chars.next() == Some('\r') && chars.as_str().starts_with('\n') {
                        chars.next();
                    }
                } else if ch == '\n' && first != '`' {
                    // Recover at a statement boundary, without accepting a broken title.
                    self.0 = chars.as_str();
                    self.1 = false;
                    return ";";
                } else if ch == first {
                    self.0 = chars.as_str();
                    return quote;
                }
            }
            self.0 = "";
            return "";
        }
        let identifier =
            |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$') || !c.is_ascii();
        // Keep simple JSX tags together: a slash in </p>, <A/> or <p>/ is
        // not a regex. A comparison like x < /pattern/ still needs a value.
        if let Some(tag) = self.0.strip_prefix('<') {
            let name = |c| identifier(c) || matches!(c, '-' | '.' | ':');
            let rest = if let Some(close) = tag.strip_prefix('/') {
                close
                    .trim_start_matches(name)
                    .trim_start()
                    .strip_prefix('>')
            } else if !divides {
                let end = tag.trim_start_matches(|c| name(c) || c.is_ascii_whitespace());
                end.strip_prefix('>').or_else(|| end.strip_prefix("/>"))
            } else {
                None
            };
            if let Some(rest) = rest {
                self.0 = rest;
                return ">";
            }
        }
        let end = if identifier(first) {
            self.0.find(|c| !identifier(c)).unwrap_or(self.0.len())
        } else if matches!(self.0.get(..2), Some("++" | "--" | "/>" | "<<")) {
            2
        } else if self.0.starts_with("...") {
            3
        } else {
            first.len_utf8()
        };
        let (token, rest) = self.0.split_at(end);
        self.0 = rest;
        self.2 = matches!(token, "." | "#");
        if member && identifier(first) {
            return token;
        }
        // Compound operators end in one of these signs. Postfix ++, -- and
        // TypeScript's non-null assertion leave a value on the left of division.
        self.1 = !matches!(
            token,
            "(" | ","
                | "="
                | ":"
                | "["
                | "+"
                | "-"
                | "*"
                | "/"
                | "%"
                | "<"
                | "<<"
                | ">"
                | "~"
                | "^"
                | "..."
                | "&"
                | "|"
                | "?"
                | "{"
                | ";"
                | "return"
                | "typeof"
                | "case"
                | "in"
                | "instanceof"
                | "of"
                | "new"
                | "extends"
                | "default"
                | "delete"
                | "void"
                | "throw"
                | "else"
                | "do"
                | "await"
                | "yield"
        ) && (token != "!" || divides);
        token
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(path: &str, text: &str) -> Vec<Issue> {
        let mut out = vec![];
        check(
            &File {
                path: path.into(),
                text: text.into(),
            },
            &mut out,
        );
        out
    }

    #[test]
    fn reports_each_declaration_on_its_start_line() {
        let issues = findings(
            "src/cart.spec.ts",
            r#"/* setup */
describe.only("suite", () => {
    it /* reason */ .
      only('case', run);
    test.concurrent.only.each(rows)('row', run);
    fit(`case`, run); fdescribe("suite", run);
});"#,
        );
        assert!(issues.iter().all(|issue| issue.code == "TST001"));
        assert_eq!(
            issues.iter().map(|i| i.line).collect::<Vec<_>>(),
            [2, 3, 5, 6, 6]
        );
    }

    fn assert_only_focus(text: &str, line: usize) {
        let issues = findings("a.test.js", text);
        assert_eq!(issues.len(), 1, "{text:?}");
        assert_eq!(
            (issues[0].code, issues[0].line),
            ("TST001", line),
            "{text:?}"
        );
    }

    #[test]
    fn a_regex_after_plus_does_not_hide_the_next_test() {
        assert_only_focus(
            r#"const n = 1 + /don't/.test(s);
test.only("x", run);"#,
            2,
        );
    }

    #[test]
    fn operators_and_keywords_that_need_a_value_allow_a_regex() {
        let prefixes = "x+ x- x* x** x/ x% x<< x>> x>>> x< x> x<= x>= x== x!= x=== x!==
            x& x| x^ x&& x|| x?? x= x+= x-= x*= x**= x/= x%= x<<= x>>= x>>>=
            x&= x|= x^= x&&= x||= x??= x? x?y: x, x=> ! ~ [... in instanceof of
            return throw case typeof void delete new await yield yield* do else extends default";
        for prefix in prefixes.split_whitespace() {
            let text =
                format!("{prefix} /;test.only('fake', run);don't/;\ntest.only('real', run);");
            assert_only_focus(&text, 2);
        }
        assert_only_focus("x</don't/; test.only('real', run);", 1);
    }

    #[test]
    fn a_slash_in_a_regex_class_does_not_end_the_regex() {
        let text = r#"x + /* ;test.only('comment', run); */ /[/];test.only('fake', run);don't/;
test.only("real", run);"#;
        assert_only_focus(text, 2);
    }

    #[test]
    fn division_does_not_expose_a_call_inside_a_string() {
        for value in [
            "x",
            "1",
            "'x'",
            "`x`",
            "f()",
            "xs[0]",
            "{}",
            "x++",
            "x--",
            "x!",
            "x.in",
            "x.instanceof",
            "x.#default",
            "x /* comment */",
            "<A/>",
            "<p>x</p>",
        ] {
            let text = format!(
                "const n = {value} / \"a/;test.only('fake', run);\";\ntest.only('real', run);"
            );
            assert_only_focus(&text, 2);
        }
    }

    #[test]
    fn jsx_slashes_do_not_expose_calls_in_strings() {
        for text in [
            r#"<A new/>; const s = "a/;test.only('fake', run);";"#,
            r#"<p>/ {"a/;test.only('fake', run);"}</p>"#,
            r#"x + />;test.only('fake', run);/;"#,
            r#"x<<y> /;test.only('fake', run);/;"#,
            r#"x</foo/> /;test.only('fake', run);/;"#,
            r#"x<// comment > ;test.only('fake', run);"#,
        ] {
            assert_only_focus(&format!("{text}\ntest.only('real', run);"), 2);
        }
    }

    #[test]
    fn only_templates_and_continued_strings_can_span_lines() {
        for newline in ["\n", "\r\n"] {
            for start in ["'unfinished", "\"unfinished", "'even\\\\"] {
                let text = format!("{start}{newline}test.only('real', run);");
                assert_only_focus(&text, 2);
            }
            for (start, end, quote) in [
                ("'continued\\", "'", "\""),
                ("\"continued\\", "\"", "'"),
                ("`template", "`", "'"),
            ] {
                let text = format!(
                    "{start}{newline}test.only({quote}fake{quote}, run);{end};{newline}test.only('real', run);"
                );
                assert_only_focus(&text, 3);
            }
            assert_only_focus(
                &format!("test.only('broken{newline}, run); test.only('real', run);"),
                2,
            );
        }
    }

    #[test]
    fn a_quote_in_a_regular_expression_opens_no_string() {
        for text in [
            "expect(x).toMatch(/don't/);\ntest.only('x', run);",
            "const a = s => /it's/.test(s);\ntest.only('x', run);",
            "const a = /[/'\"]\\/`/g;\ntest.only('x', run);",
            "const a = b / c; const d = 'e' / 2;\ntest.only('x', run);",
            "i++ / 2; const s = \"a/b\";\ntest.only('x', run);",
            "const a = b! / 2; const s = \"a/b\";\ntest.only('x', run);",
            "const a = b!/2; const s = \"a/b\";\ntest.only('x', run);",
            "const n = x.in / 2; const s = \"a/b\";\ntest.only('x', run);",
            "if (!/don't/.test(s)) {}\ntest.only('x', run);",
            "const a = ! /don't/.test(s);\ntest.only('x', run);",
            "r(<Input v={v} /><Link to=\"/home\">x</Link>);\ntest.only('x', run);",
            "r(<p>x</p> <img src=\"/a.png\" />);\ntest.only('x', run);",
        ] {
            assert_eq!(findings("a.test.js", text).len(), 1, "{text}");
        }
    }

    #[test]
    fn a_line_of_open_signs_is_read_in_linear_time() {
        let text = format!("{}\ntest.only('x', run);", "=/[".repeat(100_000));
        let start = std::time::Instant::now();
        assert_eq!(findings("a.test.js", &text).len(), 1);
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    }

    #[test]
    fn recognizes_playwright_groups_and_suite_paths() {
        for path in [
            "tests/cart.mjs",
            "ui\\__tests__\\cart.jsx",
            "cart.test.tsx",
            "e2e/a.cjs",
        ] {
            let issues = findings(
                path,
                "test.only('case', run); test.describe.only(() => {});\n\
                test.describe.serial.only('suite', run); test.describe.parallel.only('group', run)",
            );
            assert_eq!(issues.len(), 4, "{path}");
        }
    }

    #[test]
    fn ignores_literals_comments_unrelated_names_and_references() {
        let text = r#"// test.only('case', run)
/* describe.only("group", run)
fit('case', run); */
const source = `
test.only('case', run)
`;
const sample = "escaped \"; fit('case', run)";
const alias = it.only;
obj.test.only('case', run);
other.
  describe.only('case', run);
function fit(value, size) {}
fit(width, height); outfit('case', run); $fit('case', run);
it.onlyIf('case', run); test.describe.parallel('suite', run);
describe('group', () => { test.skip('case', run); });
"#;
        assert!(findings("tests/a.js", text).is_empty());
    }

    #[test]
    fn skips_non_suites_and_samples() {
        for path in [
            "src/a.ts",
            "contest/a.js",
            "examples/demo.spec.js",
            "tests/fixtures/a.ts",
            "tests/a.sample.js",
        ] {
            assert!(findings(path, "test.only('case', run)").is_empty());
        }
    }
}
