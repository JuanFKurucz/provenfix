use std::fmt::Write;
use std::path::Path;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_encode};
use serde_json::{Value, json};

use super::{Format, Issue, Report, Severity};

fn level(issue: &Issue) -> &'static str {
    match issue.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    }
}

fn unsafe_display(c: char) -> bool {
    c.is_control()
        || matches!(c, '\x60' | '\u{061c}' | '\u{200e}' | '\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn uri(path: &Path) -> String {
    // Encode each segment, retaining literal backslashes on Unix.
    const ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    path.iter()
        .map(|segment| percent_encode(segment.as_encoded_bytes(), ESCAPE).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

fn sarif_result(issue: &Issue) -> Value {
    let message = issue.message.replace('{', "{{").replace('}', "}}");
    json!({
        "ruleId": issue.code,
        "level": level(issue),
        "message": {"text": message},
        "locations": [{"physicalLocation": {
            "artifactLocation": {"uri": uri(&issue.path)},
            "region": {"startLine": issue.line}
        }}]
    })
}

fn json_issue(issue: &Issue) -> Value {
    json!({
        "path": path_text(&issue.path),
        "line": issue.line,
        "severity": level(issue),
        "code": issue.code,
        "message": issue.message
    })
}

pub(super) fn render(report: &Report, format: Format) -> String {
    let errors = report
        .issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .count();
    let warnings = report.issues.len() - errors;
    let files = report.files;
    let skipped = report.skipped;
    let mut out = String::new();
    let document = match format {
        Format::Text => {
            for issue in &report.issues {
                let path = path_text(&issue.path).replace(unsafe_display, "?");
                let message = issue.message.replace(unsafe_display, "?");
                let _ = writeln!(
                    out,
                    "{} {} {path}:{}  {message}",
                    level(issue),
                    issue.code,
                    issue.line
                );
            }
            let _ = writeln!(
                out,
                "{files} files, {errors} errors, {warnings} warnings, {skipped} skipped"
            );
            return out;
        }
        Format::Json | Format::Summary => {
            let mut doc = json!({
                "files": files, "skipped": skipped, "errors": errors, "warnings": warnings
            });
            if format == Format::Summary {
                let mut counts = std::collections::BTreeMap::new();
                for issue in &report.issues {
                    *counts.entry(issue.code).or_insert(0usize) += 1;
                }
                doc["rules"] = json!(counts);
            } else {
                doc["issues"] = report.issues.iter().map(json_issue).collect();
            }
            doc
        }
        Format::Sarif => {
            let mut doc = json!({
                "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
                "version": "2.1.0",
                "runs": [{"tool": {"driver": {"name": "provenfix", "version": env!("CARGO_PKG_VERSION")}}}]
            });
            doc["runs"][0]["results"] = report.issues.iter().map(sarif_result).collect();
            doc
        }
    };
    // JSON leaves DEL, C1 and bidi characters literal. Escape without changing the data.
    for c in document.to_string().chars() {
        if unsafe_display(c) {
            let _ = write!(out, "\\u{:04x}", c as u32);
        } else {
            out.push(c);
        }
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Report {
        Report {
            files: 3,
            skipped: 1,
            issues: vec![
                Issue {
                    path: "docs/a #%?é.md".into(),
                    line: 1,
                    code: "DOC002",
                    message: "Check {0}".into(),
                    severity: Severity::Warning,
                },
                Issue {
                    path: "z.md".into(),
                    line: 42,
                    code: "DOC001",
                    message: "Missing heading".into(),
                    severity: Severity::Error,
                },
            ],
        }
    }

    fn parse(report: &Report, format: Format) -> Value {
        serde_json::from_str(&render(report, format)).unwrap()
    }

    #[test]
    fn text_and_json_preserve_order_and_counts() {
        let report = sample();
        assert_eq!(
            render(&report, Format::Text),
            concat!(
                "warning DOC002 docs/a #%?é.md:1  Check {0}\n",
                "error DOC001 z.md:42  Missing heading\n",
                "3 files, 1 errors, 1 warnings, 1 skipped\n"
            )
        );
        assert_eq!(
            parse(&report, Format::Json),
            json!({
                "files": 3, "skipped": 1, "errors": 1, "warnings": 1,
                "issues": [
                    {"path":"docs/a #%?é.md", "line":1, "severity":"warning", "code":"DOC002", "message":"Check {0}"},
                    {"path":"z.md", "line":42, "severity":"error", "code":"DOC001", "message":"Missing heading"}
                ]
            })
        );
    }

    #[test]
    fn sarif_has_relative_encoded_locations_and_literal_braces() {
        let doc = parse(&sample(), Format::Sarif);
        assert_eq!(doc["version"], "2.1.0");
        let run = &doc["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], "provenfix");
        let results = &run["results"];
        assert_eq!(results[0]["ruleId"], "DOC002");
        assert_eq!(results[0]["message"]["text"], "Check {{0}}");
        assert_eq!(results[0]["level"], "warning");
        let location = &results[0]["locations"][0]["physicalLocation"];
        assert_eq!(
            location["artifactLocation"]["uri"],
            "docs/a%20%23%25%3F%C3%A9.md"
        );
        assert_eq!(location["region"]["startLine"], 1);
        assert_eq!(results[1]["level"], "error");
        assert_eq!(
            results[1]["locations"][0]["physicalLocation"]["region"]["startLine"],
            42
        );
    }

    #[test]
    fn no_line_or_terminal_injection_and_json_round_trips() {
        let mut report = sample();
        let name = "a\r\n::warning::\x1b[31m\u{202e}\x60.md";
        let message = "a\"\\\t\u{85}\u{2028}b";
        report.issues[0].path = name.into();
        report.issues[0].message = message.into();
        for format in [Format::Text, Format::Json, Format::Sarif] {
            let output = render(&report, format);
            assert!(!output.chars().any(|c| c != '\n' && unsafe_display(c)));
            assert_eq!(
                output.lines().count(),
                if format == Format::Text { 3 } else { 1 }
            );
        }
        let data = parse(&report, Format::Json);
        assert_eq!(data["issues"][0]["path"], name);
        assert_eq!(data["issues"][0]["message"], message);
    }

    #[test]
    fn empty_results_are_arrays() {
        let report = Report {
            files: 0,
            skipped: 0,
            issues: vec![],
        };
        assert_eq!(parse(&report, Format::Json)["issues"], json!([]));
        assert_eq!(
            parse(&report, Format::Sarif)["runs"][0]["results"],
            json!([])
        );
        assert_eq!(
            render(&report, Format::Text),
            "0 files, 0 errors, 0 warnings, 0 skipped\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn sarif_preserves_non_utf8_bytes_and_literal_backslashes() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(OsStr::from_bytes(b"docs/a\\b\xff.md"));
        assert_eq!(uri(path), "docs/a%5Cb%FF.md");
    }
}
