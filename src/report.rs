//! Findings of a run and their plain-text form.

use crate::net::Gap;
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
    /// External URLs whose check was inconclusive, counted by host and reason.
    pub(crate) unchecked: BTreeMap<String, BTreeMap<Gap, usize>>,
    /// A further line for the finding of a file and destination: the headings
    /// that compete for it.
    pub(crate) choices: BTreeMap<(PathBuf, String), String>,
}

/// The report starts by saying how much was not checked if that is at least this
/// many external URLs, and at least one in this many. Fewer than five are soon
/// read in the list, and below a quarter the run still covers most of them.
const MANY_UNCHECKED: (usize, usize) = (5, 4);
/// Hosts named there.
const HOSTS_NAMED: usize = 3;
/// The longest name that DNS has. A longer host is cut.
const MAX_HOST: usize = 253;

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
    text.chars().map(show).collect()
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

    /// What was not checked, when that is a large share of the external URLs.
    fn not_checked(&self) -> String {
        let total = |gaps: &BTreeMap<Gap, usize>| gaps.values().sum::<usize>();
        let unchecked: usize = self.unchecked.values().map(total).sum();
        let (least, one_in) = MANY_UNCHECKED;
        if unchecked < least || unchecked * one_in < self.external {
            return String::new();
        }
        let mut out = format!(
            "NOT CHECKED: {unchecked} of {} external URLs could not be checked\n",
            self.external
        );
        let mut hosts: Vec<_> = self.unchecked.iter().collect();
        // The sort keeps hosts with equal counts in the order of their names.
        hosts.sort_by_key(|(_, gaps)| std::cmp::Reverse(total(gaps)));
        for (host, gaps) in hosts.iter().take(HOSTS_NAMED) {
            let host: String = clean(host).chars().take(MAX_HOST).collect();
            let reasons: Vec<_> = gaps
                .iter()
                .map(|(gap, count)| match gaps.len() {
                    1 => gap.to_string(),
                    _ => format!("{gap} {count}"),
                })
                .collect();
            let _ = writeln!(out, "  {host}: {} ({})", total(gaps), reasons.join(", "));
        }
        match hosts.len().saturating_sub(HOSTS_NAMED) {
            0 => {}
            1 => out.push_str("  and 1 more host\n"),
            more => {
                let _ = writeln!(out, "  and {more} more hosts");
            }
        }
        out
    }

    /// The report as plain text, fixes first.
    pub fn render(&self) -> String {
        let mut out = self.not_checked();
        let mut counts = [0usize; 5];
        for (rank, count) in counts.iter_mut().enumerate() {
            for finding in &self.findings {
                let (kind, label, detail) = match &finding.verdict {
                    Verdict::Fix { evidence, .. } => (0, "FIX", evidence),
                    Verdict::Broken(why) => (1, "BROKEN", why),
                    Verdict::Unverified(why) | Verdict::Uncertain(why) => (2, "UNVERIFIED", why),
                    Verdict::Blocked(why) => (3, "BLOCKED", why),
                    Verdict::Notice(why) => (4, "NOTE", why),
                    Verdict::Ok => continue,
                };
                if kind != rank {
                    continue;
                }
                *count += 1;
                let file = file_label(&finding.file);
                let url = clean(&finding.url);
                // Writing to a String cannot fail.
                let _ = writeln!(out, "{label} {file}:{}", finding.line);
                if let Verdict::Fix { new, .. } = &finding.verdict {
                    let _ = writeln!(out, "  - {url}\n  + {}", clean(new));
                } else {
                    let _ = writeln!(out, "  {url}");
                }
                let _ = writeln!(out, "  {}", clean(detail));
                let key = (finding.file.clone(), finding.url.clone());
                if let Some(line) = self.choices.get(&key) {
                    let _ = writeln!(out, "  {}", clean(line));
                }
            }
        }
        for (file, why) in &self.skipped {
            let file = file_label(file);
            let _ = writeln!(out, "SKIPPED {file}\n  {}", clean(why));
        }
        if self.cut_short > 0 {
            let _ = writeln!(
                out,
                "CUT SHORT: the run reached its time limit; {} of {} external URLs were not fully checked",
                self.cut_short, self.external
            );
        }
        let [fixes, broken, unverified, blocked, notes] = counts;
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
    fn a_diff_for_people_shows_every_sign() {
        let diff = "-\ta\u{1b}[2J\u{202e}b\r `c`\r\n+é\n";
        assert_eq!(readable(diff), "-\ta?[2J?b? `c`\n+é\n");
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
