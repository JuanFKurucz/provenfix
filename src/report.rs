//! Findings of a run and their plain-text form.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::ops::Range;
use std::path::PathBuf;

/// Outcome of checking one link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The link works. Not listed in reports.
    Ok,
    /// A replacement is proven.
    Fix {
        /// The new destination.
        new: String,
        /// Why the replacement is correct.
        evidence: String,
    },
    /// The destination does not exist; no replacement is proven.
    Broken(String),
    /// The check was inconclusive (rate limit, server error, timeout).
    Unverified(String),
    /// A replacement was found, but it is not certain that it is right, or that
    /// the text is a link. It is listed as unverified.
    Uncertain(String),
    /// The security policy refused to request it.
    Blocked(String),
    /// Works, but something is worth a human look.
    Notice(String),
}

/// A link that needs attention.
#[derive(Debug, Clone)]
pub struct Finding {
    /// File path relative to the scanned root.
    pub file: PathBuf,
    /// 1-based line.
    pub line: usize,
    /// Byte range of the link in the file.
    pub range: Range<usize>,
    /// The destination as found.
    pub url: String,
    /// What the check concluded.
    pub verdict: Verdict,
}

/// Result of a run, ordered by file and position.
#[derive(Debug, Default)]
pub struct Report {
    /// Documents scanned.
    pub files: usize,
    /// The working tree contained no matching documents, even skipped ones.
    pub no_documents: bool,
    /// Links found in them.
    pub links: usize,
    /// Distinct external URLs found, checked unless the run was cut short.
    pub external: usize,
    /// How many of them had a request that the time limit stopped. Such a link
    /// can still have a repair.
    pub cut_short: usize,
    /// Everything that is not simply working.
    pub findings: Vec<Finding>,
    /// Documents not scanned, with the reason.
    pub skipped: Vec<(PathBuf, String)>,
    /// Original text of every document that has a proven fix.
    pub(crate) originals: BTreeMap<PathBuf, String>,
}

/// Whether a sign does something else than show itself: it controls the terminal,
/// ends the line or turns the direction of the text.
pub(crate) fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Makes text from a repository or a server safe for terminals, CI logs and
/// fenced Markdown blocks.
pub(crate) fn clean(text: &str) -> String {
    let show = |c| match c {
        '`' => '\'',
        c if hidden(c) => '?',
        c => c,
    };
    let text: String = text.chars().map(show).collect();
    // A CI log reads `##[` as its own command. The copy in scripts/open-pr.sh looks
    // for an address inside a line, so replace the sign that cannot be its end.
    text.replace("##[", "##?")
}

/// `clean` for text that starts a line, where a CI log also reads `::` after
/// spaces. Not for the old address of a repair, which scripts/open-pr.sh looks for.
fn clean_line(text: &str) -> String {
    let text = clean(text);
    if text.trim_start().starts_with("::") {
        text.replacen("::", "?:", 1)
    } else {
        text
    }
}

/// A path with `/` between folders. On Unix a backslash is part of the name.
fn file_label(file: &std::path::Path) -> String {
    clean(
        &file
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/"),
    )
}

/// A diff for people, with `?` for the signs that a terminal does not show.
pub fn readable(diff: &str) -> String {
    let show = |c| {
        if hidden(c) && !matches!(c, '\n' | '\t') {
            '?'
        } else {
            c
        }
    };
    // Without the end of a Windows line, which is no sign of the text.
    diff.replace("\r\n", "\n").chars().map(show).collect()
}

impl Report {
    /// Whether anything is broken or fixable.
    pub fn has_problems(&self) -> bool {
        self.findings
            .iter()
            .any(|f| matches!(f.verdict, Verdict::Fix { .. } | Verdict::Broken(_)))
    }

    /// Explains missing documents, skipped files and inconclusive or blocked checks.
    pub fn incomplete(&self) -> Option<String> {
        if self.no_documents && self.skipped.is_empty() {
            return Some("no documents found".to_owned());
        }
        let mut unverified = 0;
        let mut blocked = 0;
        for finding in &self.findings {
            match finding.verdict {
                Verdict::Unverified(_) | Verdict::Uncertain(_) => unverified += 1,
                Verdict::Blocked(_) => blocked += 1,
                _ => {}
            }
        }
        let skipped = self.skipped.len();
        let mut why = format!("{unverified} unverified, {blocked} blocked, {skipped} skipped");
        if self.cut_short > 0 {
            why.push_str(", the time limit was reached");
        }
        if self.no_documents {
            why.push_str(", no documents found");
        }
        (unverified > 0 || blocked > 0 || skipped > 0 || self.cut_short > 0).then_some(why)
    }

    /// The report as plain text, with notices ahead of inconclusive checks.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let mut counts = [0usize; 5];
        for (rank, count) in counts.iter_mut().enumerate() {
            for finding in &self.findings {
                let (kind, label, detail) = match &finding.verdict {
                    Verdict::Fix { evidence, .. } => (0, "FIX", evidence),
                    Verdict::Broken(why) => (1, "BROKEN", why),
                    Verdict::Notice(why) => (2, "NOTE", why),
                    Verdict::Unverified(why) | Verdict::Uncertain(why) => (3, "UNVERIFIED", why),
                    Verdict::Blocked(why) => (4, "BLOCKED", why),
                    Verdict::Ok => continue,
                };
                if kind != rank {
                    continue;
                }
                *count += 1;
                let file = file_label(&finding.file);
                let url = &finding.url;
                // Writing to a String cannot fail.
                let _ = writeln!(out, "{label} {file}:{}", finding.line);
                if let Verdict::Fix { new, .. } = &finding.verdict {
                    let _ = writeln!(out, "  - {}\n  + {}", clean(url), clean(new));
                } else {
                    let _ = writeln!(out, "  {}", clean_line(url));
                }
                let _ = writeln!(out, "  {}", clean_line(detail));
            }
        }
        for (file, why) in &self.skipped {
            let file = file_label(file);
            let _ = writeln!(out, "SKIPPED {file}\n  {}", clean_line(why));
        }
        if self.cut_short > 0 {
            let _ = writeln!(
                out,
                "CUT SHORT: the run reached its time limit; {} of {} external URLs were not fully checked",
                self.cut_short, self.external
            );
        }
        let [fixes, broken, notes, unverified, blocked] = counts;
        let uncertain = |f: &&Finding| matches!(f.verdict, Verdict::Uncertain(_));
        let uncertain = self.findings.iter().filter(uncertain).count();
        let _ = writeln!(
            out,
            "{} files, {} links, {} distinct external URLs: {fixes} fixable, {broken} broken, \
             {unverified} unverified ({uncertain} uncertain repairs), {blocked} blocked, \
             {notes} notes, {} files skipped; unverified links fail only with check --strict",
            self.files,
            self.links,
            self.external,
            self.skipped.len()
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_come_before_inconclusive_checks_without_changing_totals() {
        let verdicts = [
            Verdict::Blocked("policy".into()),
            Verdict::Unverified("timeout".into()),
            Verdict::Uncertain("ambiguous".into()),
            Verdict::Notice("moved".into()),
            Verdict::Broken("missing".into()),
            Verdict::Fix {
                new: "guide.md".into(),
                evidence: "renamed".into(),
            },
        ];
        let mut report = Report {
            files: 1,
            links: verdicts.len(),
            ..Report::default()
        };
        for (index, verdict) in verdicts.into_iter().enumerate() {
            report.findings.push(Finding {
                file: "example.md".into(),
                line: index + 1,
                range: 0..4,
                url: "link".into(),
                verdict,
            });
        }
        let rendered = report.render();
        let headers: Vec<_> = rendered
            .lines()
            .filter(|line| line.contains(" example.md:"))
            .collect();
        assert_eq!(
            headers,
            [
                "FIX example.md:6",
                "BROKEN example.md:5",
                "NOTE example.md:4",
                "UNVERIFIED example.md:2",
                "UNVERIFIED example.md:3",
                "BLOCKED example.md:1",
            ]
        );
        assert_eq!(
            rendered.lines().last(),
            Some(
                "1 files, 6 links, 0 distinct external URLs: 1 fixable, 1 broken, \
                 2 unverified (1 uncertain repairs), 1 blocked, 1 notes, 0 files skipped; \
                 unverified links fail only with check --strict"
            )
        );
    }

    #[test]
    fn a_diff_for_people_shows_every_sign() {
        let diff = "-\ta\u{1b}[2J\u{202e}b\r `c`\r\n+é\n";
        assert_eq!(readable(diff), "-\ta?[2J?b? `c`\n+é\n");
    }

    #[test]
    fn no_line_of_a_report_is_a_command_of_a_ci_log() {
        let finding = |url: &str, verdict| Finding {
            file: "a##[b].md".into(),
            line: 1,
            range: 0..0,
            url: url.to_owned(),
            verdict,
        };
        let fix = Verdict::Fix {
            new: "a##[b]".to_owned(),
            evidence: "\u{a0}::proof a::b".to_owned(),
        };
        let report = Report {
            findings: vec![
                finding("::old a::b", fix),
                finding(" ::x::y###[z]", Verdict::Broken("::why".to_owned())),
                finding(
                    "https://x.invalid/#a::b",
                    Verdict::Broken("gone".to_owned()),
                ),
            ],
            skipped: vec![("c.md".into(), "::why".to_owned())],
            ..Report::default()
        };
        let text = report.render();
        let expected = "FIX a##?b].md:1\n  - ::old a::b\n  + a##?b]\n  \u{a0}?:proof a::b\n\
            BROKEN a##?b].md:1\n   ?:x::y###?z]\n  ?:why\n\
            BROKEN a##?b].md:1\n  https://x.invalid/#a::b\n  gone\n\
            SKIPPED c.md\n  ?:why\n0 files";
        assert!(text.starts_with(expected), "{text}");
    }

    #[test]
    fn direction_signs_are_replaced() {
        for sign in [
            '\u{61c}', '\u{200e}', '\u{200f}', '\u{202e}', '\u{2069}', '\u{1b}', '`',
        ] {
            assert!(!clean(&format!("a{sign}b")).contains(sign), "{sign:?}");
        }
    }
}
