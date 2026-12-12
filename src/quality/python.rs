use super::{File, Issue};

const MAX_TOKENS: usize = 4096;

struct Token<'a> {
    word: &'a str,
    line: usize,
    depth: usize,
}

/// Inspect logical lines without evaluating Python or resolving names.
pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    let mut source = file.text.as_str();
    let mut tokens = Vec::new();
    let mut line = 1;
    let mut depth = 0usize;
    while let Some(&byte) = source.as_bytes().first() {
        let start = line;
        let len = match byte {
            b'#' => {
                source = &source[source.find('\n').unwrap_or(source.len())..];
                continue;
            }
            b'\\' if source.starts_with("\\\n") || source.starts_with("\\\r\n") => {
                source = source.split_once('\n').unwrap().1;
                line += 1;
                continue;
            }
            b'\n' => {
                if depth == 0 {
                    inspect(file, &tokens, out);
                    tokens.clear();
                }
                line += 1;
                source = &source[1..];
                continue;
            }
            b' ' | b'\t' | b'\r' | 12 => {
                source = &source[1..];
                continue;
            }
            b'!' | b'=' | b'>' | b'<' | b':' if source.as_bytes().get(1) == Some(&b'=') => 2,
            b'\'' | b'"' => {
                let Some(len) = quoted_len(source.as_bytes()) else {
                    return;
                };
                line += source[..len].bytes().filter(|&b| b == b'\n').count();
                len
            }
            _ => source
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || !b.is_ascii())
                .count()
                .max(1),
        };
        let (word, rest) = source.split_at(len);
        source = rest;
        if matches!(word, ")" | "]" | "}") {
            depth = depth.saturating_sub(1);
        }
        // Bound storage even for generated files with huge literals.
        if tokens.len() <= MAX_TOKENS {
            tokens.push(Token {
                word,
                line: start,
                depth,
            });
        }
        if matches!(word, "(" | "[" | "{") {
            depth += 1;
        }
    }
    if depth == 0 {
        inspect(file, &tokens, out);
    }
}

fn quoted_len(bytes: &[u8]) -> Option<usize> {
    let width = if bytes.starts_with(&[bytes[0]; 3]) {
        3
    } else {
        1
    };
    let mut i = width;
    while i < bytes.len() {
        if bytes[i..].starts_with(&bytes[..width]) {
            return Some(i + width);
        }
        i += if bytes[i] == b'\\' { 2 } else { 1 };
    }
    None
}

fn inspect(file: &File, tokens: &[Token<'_>], out: &mut Vec<Issue>) {
    if tokens.len() > MAX_TOKENS {
        return;
    }
    let mut top = tokens.iter().enumerate().filter(|(_, t)| t.depth == 0);
    let Some((_, first)) = top.next() else { return };
    let open = match first.word {
        "except" if top.next().is_some_and(|(_, t)| t.word == ":") => {
            out.push(Issue::warning(
                file,
                first.line,
                "PY002",
                "Bare except catches interrupts and exits. Specify the expected exceptions.",
            ));
            return;
        }
        "async" if top.next().is_some_and(|(_, t)| t.word == "def") => {
            top.find(|(_, t)| t.word == "(")
        }
        "def" => top.find(|(_, t)| t.word == "("),
        "if" | "elif" | "while" => top.next(),
        _ => return,
    };
    let Some((open, Token { word: "(", .. })) = open else {
        return;
    };
    let Some((close, Token { word: ")", .. })) = top.next() else {
        return;
    };
    let inner: Vec<_> = tokens[open + 1..close]
        .iter()
        .filter(|t| t.depth == 1)
        .collect();
    if inner.iter().any(|t| t.word == "lambda") {
        return;
    }
    if matches!(first.word, "def" | "async") {
        for param in inner.split(|t| t.word == ",") {
            if let [.., eq, value, end] = param
                && eq.word == "="
                && matches!((value.word, end.word), ("[", "]") | ("{", "}"))
            {
                out.push(Issue::warning(file, value.line, "PY001", "Mutable default is shared across calls. Create it inside the function instead."));
            }
        }
    } else if top.next().is_some_and(|(_, t)| t.word == ":")
        && inner.iter().any(|t| t.word == ",")
        && !inner.iter().any(|t| matches!(t.word, "for" | "*"))
    {
        out.push(Issue::warning(
            file,
            first.line,
            "PY003",
            "A nonempty tuple is always truthy. Check the condition for an unintended comma.",
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warnings(source: &str) -> Vec<(&'static str, usize)> {
        let file = File {
            path: "sample.py".into(),
            text: source.into(),
        };
        let mut out = Vec::new();
        check(&file, &mut out);
        out.into_iter().map(|i| (i.code, i.line)).collect()
    }

    #[test]
    fn reports_each_literal_at_its_own_line() {
        let source = "async def f(\r\n  x: list[int] = [1, 2], # ]\r\n  *, d={'a': (1, 2)}, s={3},\r\n): ...";
        assert_eq!(warnings(source), [("PY001", 2), ("PY001", 3), ("PY001", 3)]);
        assert_eq!(
            warnings("def f(a=[], b={}): ..."),
            [("PY001", 1), ("PY001", 1)]
        );
    }

    #[test]
    fn checks_whole_conditions_and_handlers() {
        let source =
            "if (a,): pass\nelif (b, c): pass\nwhile (\n d, e\n): break\ntry: run()\nexcept : pass";
        assert_eq!(
            warnings(source),
            [("PY003", 1), ("PY003", 2), ("PY003", 3), ("PY002", 7)]
        );
    }

    #[test]
    fn ignores_strings_comments_and_escaped_quotes() {
        let source = r#"r"""
def misleading(x=[]):
    except:
"""
# if (a, b):
value = 'can\'t # except:'
text = '''if (x,):
except:'''
def valid(s="[]"): ...
def flagged(s=[]): ..."#;
        assert_eq!(warnings(source), [("PY001", 10)]);
    }

    #[test]
    fn declines_ambiguous_or_nested_expressions() {
        let source = r#"def f(x: tuple[int, str] = (), y=make(a=[]), z=[1][0], w={} or None): ...
def g(cb=lambda a, b=[]: b): ...
def h(a=items == [], b=items != {}, c=items <= []): ...
async with make(a=[]): pass
if (call(a, b)): pass
if (a, b) == pair: pass
if (lambda a, b: a): pass
if (x for x, y in rows): pass
if (*items,): pass
while (): pass
try: run()
except (A, B): pass
except Exception: pass"#;
        assert!(warnings(source).is_empty());
    }

    #[test]
    fn skips_oversized_logical_lines_and_resumes_at_next_statement() {
        let source = format!("if ({}): pass\ndef f(α=[]): ...", "x,".repeat(MAX_TOKENS));
        assert_eq!(warnings(&source), [("PY001", 2)]);
        assert!(warnings("'''unterminated\nexcept: pass").is_empty());
    }
}
