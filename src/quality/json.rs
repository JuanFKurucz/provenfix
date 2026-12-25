use super::{File, Issue};
use serde::de::{Deserialize, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use std::collections::HashSet;
use std::fmt;

const MAX_FINDINGS: usize = 20;
const DUPLICATE: &str = "duplicate JSON key";

pub(super) fn check(file: &File, out: &mut Vec<Issue>) {
    if file.extension().eq_ignore_ascii_case("jsonl") {
        // A run of warnings must never hide a later syntax error or consume
        // the entire budget for a different rule selected with --only.
        let mut counts = std::collections::HashMap::new();
        for (offset, record) in file.text.lines().enumerate() {
            let before = out.len();
            check_record(file, record, offset, out);
            if let Some(issue) = out.get(before) {
                let count = counts.entry(issue.code).or_insert(0);
                *count += 1;
                if *count > MAX_FINDINGS {
                    out.pop();
                }
            }
        }
    } else if file.extension().eq_ignore_ascii_case("json") && !allows_comments(file) {
        check_record(file, &file.text, 0, out);
    }
}

fn allows_comments(file: &File) -> bool {
    let Some(name) = file.path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    ["tsconfig", "jsconfig", "appsettings"]
        .iter()
        .any(|start| name.starts_with(start))
        || matches!(
            name.as_str(),
            ".devcontainer.json"
                | "devcontainer.json"
                | ".eslintrc.json"
                | "angular.json"
                | "turbo.json"
                | "api-extractor.json"
        )
        || file.path.parent().is_some_and(|p| p.ends_with(".vscode"))
}

fn check_record(file: &File, text: &str, offset: usize, out: &mut Vec<Issue>) {
    let Err(mut error) = serde_json::from_str::<Unique>(text) else {
        return;
    };
    if error.is_data() && error.to_string().starts_with(DUPLICATE) {
        // A repeated key can precede a syntax error. Prefer the syntax error.
        match serde_json::from_str::<serde_json::Value>(text) {
            Ok(_) => {
                out.push(Issue::warning(
                    file,
                    offset + error.line().max(1),
                    "JSON002",
                    format!(
                        "Duplicate object key at byte column {}. Keep each key only once.",
                        error.column().max(1)
                    ),
                ));
                return;
            }
            Err(syntax) => error = syntax,
        }
    }

    let line = offset + error.line().max(1);
    let column = error.column().max(1);
    let reason = error.to_string();
    if reason.starts_with("recursion limit exceeded") || reason.starts_with("number out of range") {
        out.push(Issue::warning(
            file,
            line,
            "JSON003",
            format!("JSON exceeds the parser's nesting or number limit near byte column {column}."),
        ));
    } else {
        out.push(Issue::error(
            file,
            line,
            "JSON001",
            format!("Invalid JSON near byte column {column}. Expected one complete JSON value."),
        ));
    }
}

// Let serde_json decode key escapes and track the position of the second key.
struct Unique;

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self)
    }
}

impl<'de> Visitor<'de> for Unique {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self, M::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(M::Error::custom(DUPLICATE));
            }
            map.next_value::<Self>()?;
        }
        Ok(self)
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self, S::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issues(path: &str, text: &str) -> Vec<Issue> {
        let mut out = Vec::new();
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
    fn decoded_keys_are_unique_within_each_object_only() {
        let valid = r#"[{"a":{"a":true}},{"a":null,"A":[-4,0,0.5,"a"]}]"#;
        assert!(issues("a.json", valid).is_empty());
        let duplicate = r#"[
            {"hidden": 1,
             "\u0068idden": "omitted"}
        ]"#;
        let found = issues("a.JSON", duplicate);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].code, found[0].line), ("JSON002", 3));
        assert!(found[0].message.contains("column"));
        assert!(!found[0].message.contains("hidden"));
        assert!(!found[0].message.contains("omitted"));
    }

    #[test]
    fn syntax_takes_priority_and_strict_json_requires_one_value() {
        for text in ["", "{} {}", "// comment\n{}", r#"{"a":1,"a":}"#, "[1,]"] {
            assert_eq!(issues("package.json", text)[0].code, "JSON001");
        }
        assert_eq!(issues("a.json", "{\n\"a\": false,\n}")[0].line, 3);
        for path in [
            "tsconfig.app.json",
            "tsconfig-base.json",
            ".vscode/settings.json",
            ".vscode/mcp.json",
            "turbo.json",
            "api-extractor.json",
            "src/appsettings.Development.json",
            "a.jsonc",
        ] {
            assert!(issues(path, "// comment\n{}").is_empty());
        }
    }

    #[test]
    fn jsonl_reports_physical_lines_and_limits_noise() {
        let records = "true\r\n\r\n[]\r\n{} {}\r\n{\"x\":0,\"x\":1}\r\nnull\r\n";
        let found = issues("a.JSONL", records);
        assert_eq!(found.len(), 3);
        assert_eq!((found[0].code, found[0].line), ("JSON001", 2));
        assert_eq!((found[1].code, found[1].line), ("JSON001", 4));
        assert_eq!((found[2].code, found[2].line), ("JSON002", 5));
        assert_eq!(issues("a.jsonl", &"!\n".repeat(50)).len(), MAX_FINDINGS);
    }

    #[test]
    fn repeated_warnings_never_mask_errors_in_later_records() {
        let mut records = "{\"x\":1,\"x\":2}\n".repeat(MAX_FINDINGS + 1);
        records.push_str("{\n");
        let found = issues("data.jsonl", &records);
        assert_eq!(found.len(), MAX_FINDINGS + 1);
        assert_eq!(found[MAX_FINDINGS].code, "JSON001");
        assert_eq!(found[MAX_FINDINGS].line, MAX_FINDINGS + 2);
    }

    #[test]
    fn valid_values_beyond_parser_limits_are_not_syntax_errors() {
        let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
        assert_eq!(issues("a.json", &deep)[0].code, "JSON003");
        assert_eq!(issues("a.json", "1e999")[0].code, "JSON003");
    }
}
