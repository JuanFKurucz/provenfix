use super::{File, Issue};

pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    if file.path.ends_with("tests.rs") || file.path.iter().any(|part| part == "tests") {
        return;
    }

    let mut tokens = tokens(&file.text).peekable();
    while let Some((word, line)) = tokens.next() {
        if word == "#" {
            let inner = tokens.next_if(|t| t.0 == "!").is_some();
            if tokens.next_if(|t| t.0 == "[").is_some() && test_attribute(&mut tokens) {
                skip_test(&mut tokens, inner);
            }
            continue;
        }
        if word == "mod" && tokens.next_if(|t| t.0 == "tests").is_some() {
            skip_test(&mut tokens, false);
            continue;
        }
        let (code, message) = match word {
            "dbg" => ("RST001", "Remove the dbg! call before shipping."),
            "todo" => (
                "RST002",
                "Replace the todo! placeholder with an implementation.",
            ),
            "unimplemented" => (
                "RST003",
                "Check whether unimplemented! can still be reached.",
            ),
            _ => continue,
        };
        if tokens.next_if(|t| t.0 == "!").is_some()
            && tokens
                .peek()
                .is_some_and(|t| matches!(t.0, "(" | "[" | "{"))
        {
            out.push(Issue::warning(file, line, code, message));
        }
    }
}

fn test_attribute<'a>(tokens: &mut impl Iterator<Item = (&'a str, usize)>) -> bool {
    let mut depth = 1;
    let mut prefix = Vec::new();
    for (word, _) in tokens {
        match word {
            "[" => depth += 1,
            "]" => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            break;
        }
        if prefix.len() < 5 {
            prefix.push(word);
        }
    }
    matches!(
        prefix.as_slice(),
        ["test"] | ["cfg", "(", "test", ")"] | [_, ":", ":", "test", ..]
    )
}

// An outer test attribute applies to one item. An inner one applies to its container.
fn skip_test<'a>(tokens: &mut impl Iterator<Item = (&'a str, usize)>, inner: bool) {
    let mut depth = 0usize;
    for (word, _) in tokens {
        match word {
            "{" | "(" | "[" => depth += 1,
            "}" if depth == 0 || (!inner && depth == 1) => break,
            ";" if !inner && depth == 0 => break,
            "}" | ")" | "]" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
}

// Comments act as whitespace. Literals stay as opaque tokens between identifiers.
fn tokens(mut source: &str) -> impl Iterator<Item = (&str, usize)> {
    let mut line = 1;
    std::iter::from_fn(move || {
        while !source.is_empty() {
            let start = line;
            let bytes = source.as_bytes();
            let whitespace = bytes[0].is_ascii_whitespace();
            let comment = source.starts_with("//") || source.starts_with("/*");
            let len = if whitespace {
                bytes.iter().take_while(|b| b.is_ascii_whitespace()).count()
            } else if source.starts_with("//") {
                source.find('\n').unwrap_or(source.len())
            } else if source.starts_with("/*") {
                block_comment_len(bytes)
            } else if let Some(len) = literal_len(source) {
                len
            } else {
                bytes
                    .iter()
                    .take_while(|&&b| b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii())
                    .count()
                    .max(1)
            };
            let (word, rest) = source.split_at(len);
            source = rest;
            line += word.bytes().filter(|&b| b == b'\n').count();
            if !whitespace && !comment {
                return Some((word, start));
            }
        }
        None
    })
}

fn block_comment_len(bytes: &[u8]) -> usize {
    let mut depth = 1;
    let mut i = 2;
    while i + 1 < bytes.len() {
        match &bytes[i..i + 2] {
            b"/*" => depth += 1,
            b"*/" => depth -= 1,
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
        if depth == 0 {
            return i;
        }
    }
    bytes.len()
}

fn literal_len(source: &str) -> Option<usize> {
    let s = source.strip_prefix(['b', 'c']).unwrap_or(source);
    if let Some(raw) = s.strip_prefix('r') {
        let hashes = raw.bytes().take(256).take_while(|&b| b == b'#').count();
        let body = raw[hashes..].strip_prefix('"')?;
        let end = format!("\"{}", "#".repeat(hashes));
        return Some(
            body.find(&end)
                .map_or(source.len(), |i| source.len() - body.len() + i + end.len()),
        );
    }
    if let Some(body) = s.strip_prefix('"') {
        let mut chars = body.char_indices();
        while let Some((i, ch)) = chars.next() {
            match ch {
                '"' => return Some(source.len() - body.len() + i + 1),
                '\\' => {
                    chars.next();
                }
                _ => {}
            }
        }
        return Some(source.len());
    }
    // A lifetime or label has no closing apostrophe.
    let body = s.strip_prefix('\'')?;
    let ch = body.strip_prefix('\\').unwrap_or(body);
    let len = ch.chars().next()?.len_utf8();
    ch[len..]
        .starts_with('\'')
        .then_some(source.len() - ch.len() + len + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warnings(path: &str, text: &str) -> Vec<(&'static str, usize)> {
        let mut out = Vec::new();
        check(
            &File {
                path: path.into(),
                text: text.into(),
            },
            &mut out,
        );
        out.into_iter().map(|i| (i.code, i.line)).collect()
    }

    #[test]
    fn reports_macro_start_lines_across_comments_and_delimiters() {
        let text = "fn f<'a>() {\r\n std::dbg /* why */ !(\n todo!\n []);\n unimplemented!{} }";
        assert_eq!(
            warnings("src/lib.rs", text),
            [("RST001", 2), ("RST002", 3), ("RST003", 5)]
        );
    }

    #[test]
    fn skips_literals_comments_and_similar_names() {
        let text = r###"// dbg!(x)
/* outer /* nested */ todo!() */
let a = br##" "##;
let b = r##"text "#
    dbg!() "##;
let c = "escaped \" todo!()"; let d = '"';
my_dbg!(); πtodo!(); unimplemented != false; dbg!invalid;
dbg!(true);"###;
        assert_eq!(warnings("src/lib.rs", text), [("RST001", 8)]);
    }

    #[test]
    fn skips_only_the_test_item_and_resumes_at_normal_code() {
        let text = r#"#[cfg(test)] mod checks { fn f() { dbg!("}"); } }
#[test] #[ignore] fn f() { todo!() }
#[tokio::test] async fn g() { unimplemented!() }
mod tests { fn h() { todo!() } }
#[cfg(not(test))] fn run() { dbg!(1); }"#;
        assert_eq!(warnings("src/lib.rs", text), [("RST001", 5)]);
        assert!(warnings("tests/check.rs", text).is_empty());
        assert!(warnings("src/tests.rs", text).is_empty());
        assert!(warnings("src/lib.rs", "#![cfg(test)]\nfn f() { todo!() }").is_empty());
    }
}
