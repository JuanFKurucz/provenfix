//! Applies proven fixes. Only the bytes of each link change; line endings,
//! byte order marks and everything else stay as they were.

use crate::{Error, Report, Verdict};
use similar::TextDiff;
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
}

/// The documents a report would change.
pub fn changes(report: &Report) -> Vec<Change<'_>> {
    report
        .originals
        .iter()
        .map(|(file, before)| {
            let edits: Vec<(Range<usize>, &str)> = report
                .findings
                .iter()
                .filter(|f| &f.file == file)
                .filter_map(|f| match &f.verdict {
                    Verdict::Fix { new, .. } => Some((f.range.clone(), new.as_str())),
                    _ => None,
                })
                .collect();
            Change {
                file,
                before,
                after: apply(before, &edits),
            }
        })
        .collect()
}

/// A unified diff of all changes, suitable for `git apply`.
pub fn diff(changes: &[Change<'_>]) -> String {
    changes
        .iter()
        .map(|c| {
            let name = c.file.to_string_lossy().replace('\\', "/");
            TextDiff::from_lines(c.before, c.after.as_str())
                .unified_diff()
                .header(&format!("a/{name}"), &format!("b/{name}"))
                .to_string()
        })
        .collect()
}

/// Writes the changes below `root`. Refuses, before writing anything, if a
/// file is no longer the regular file that was scanned.
pub fn write(root: &Path, changes: &[Change<'_>]) -> Result<(), Error> {
    let root = root.canonicalize()?;
    let mut targets: Vec<(PathBuf, &str)> = Vec::new();
    for change in changes {
        let path = root.join(change.file);
        let unchanged = fs::symlink_metadata(&path)?.is_file()
            && path.canonicalize()?.starts_with(&root)
            && fs::read(&path)? == change.before.as_bytes();
        if !unchanged {
            return Err(
                format!("{} changed during the run; nothing written", path.display()).into(),
            );
        }
        targets.push((path, &change.after));
    }
    for (path, content) in targets {
        fs::write(path, content)?;
    }
    Ok(())
}
