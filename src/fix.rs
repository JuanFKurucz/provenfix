//! Applies proven fixes. Only the bytes of each link change; line endings,
//! byte order marks and everything else stay as they were.

use crate::check::still_proven;
use crate::report::clean;
use crate::{Error, Report, Verdict};
use similar::TextDiff;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Replaces each range of `source`. Ranges must be sorted and disjoint.
pub fn apply(source: &str, edits: &[(Range<usize>, &str)]) -> String {
    let mut out = String::with_capacity(source.len());
    let mut done = 0;
    for (range, replacement) in edits {
        out.push_str(&source[done..range.start]);
        out.push_str(replacement);
        done = range.end;
    }
    out.push_str(&source[done..]);
    out
}

/// A document before and after its fixes.
#[derive(Debug)]
pub struct Change<'a> {
    /// Path relative to the root.
    pub file: &'a Path,
    /// Content as scanned.
    pub before: &'a str,
    /// Content with every proven fix applied.
    pub after: String,
    /// Address and replacement of each fix, to prove again before writing.
    fixes: Vec<(&'a str, &'a str)>,
}

/// The documents a report would change.
pub fn changes(report: &Report) -> Vec<Change<'_>> {
    // The report is already sorted by file and byte position. Visit each
    // finding once, including files which have no proven replacements.
    report
        .findings
        .chunk_by(|a, b| a.file == b.file)
        .filter_map(|findings| {
            let file = &findings[0].file;
            let before = report.originals.get(file)?;
            let edits: Vec<(Range<usize>, &str)> = findings
                .iter()
                .filter_map(|f| match &f.verdict {
                    Verdict::Fix { new, .. } => Some((f.range.clone(), new.as_str())),
                    _ => None,
                })
                .collect();
            Some(Change {
                file,
                before,
                after: apply(before, &edits),
                fixes: findings
                    .iter()
                    .filter_map(|f| match &f.verdict {
                        Verdict::Fix { new, .. } => Some((f.url.as_str(), new.as_str())),
                        _ => None,
                    })
                    .collect(),
            })
        })
        .collect()
}

/// A unified diff of all changes, suitable for `git apply`.
pub fn diff(changes: &[Change<'_>]) -> String {
    changes
        .iter()
        .map(|c| {
            TextDiff::from_lines(c.before, c.after.as_str())
                .unified_diff()
                .header(&diff_path("a/", c.file), &diff_path("b/", c.file))
                .to_string()
        })
        .collect()
}

fn diff_path(prefix: &str, path: &Path) -> String {
    let bytes = path.as_os_str().as_encoded_bytes();
    // Git reads C-quoted paths and decodes octal escapes one byte at a time.
    let mut label = String::from(prefix);
    for &byte in bytes {
        match byte {
            b'\\' if cfg!(windows) => label.push('/'),
            b'\\' => label.push_str(r"\\"),
            b'"' => label.push_str(r#"\""#),
            b'\t' => label.push_str(r"\t"),
            b'\n' => label.push_str(r"\n"),
            b'\r' => label.push_str(r"\r"),
            b' '..=b'~' => label.push(char::from(byte)),
            _ => write!(label, "\\{byte:03o}").expect("writing to a String cannot fail"),
        }
    }
    if label.len() != prefix.len() + bytes.len() || bytes.contains(&b' ') {
        format!("\"{label}\"")
    } else {
        label
    }
}

/// Writes the changes below `root`. Refuses, before writing anything, if a
/// local link would not get the same repair now, because its target changed, or
/// if a file is no longer the regular file that was scanned.
pub fn write(root: &Path, changes: &[Change<'_>]) -> Result<(), Error> {
    let root = root.canonicalize()?;
    let mut anchors = HashMap::new();
    for change in changes {
        let path = root.join(change.file);
        for (url, new) in &change.fixes {
            if !still_proven(&root, &path, url, new, &mut anchors) {
                return Err(changed(change.file, &format!(": the target of {url}")));
            }
        }
    }
    // Last, because the proofs take time and an edit made meanwhile must stay.
    let mut targets: Vec<(PathBuf, &str)> = Vec::new();
    for change in changes {
        let path = root.join(change.file);
        let unchanged = fs::symlink_metadata(&path)?.is_file()
            && path.canonicalize()?.starts_with(&root)
            && fs::read(&path)? == change.before.as_bytes();
        if !unchanged {
            return Err(changed(change.file, ""));
        }
        targets.push((path, &change.after));
    }
    for (path, content) in targets {
        fs::write(path, content)?;
    }
    Ok(())
}

fn changed(file: &Path, what: &str) -> Error {
    let text = format!(
        "{}{what} changed during the run; nothing written, run it again",
        file.display()
    );
    clean(&text).into()
}
