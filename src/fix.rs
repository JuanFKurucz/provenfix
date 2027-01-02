//! Applies proven fixes. Only the bytes of each link change; line endings,
//! byte order marks and everything else stay as they were.

use crate::check::{Cache, still_proven};
use crate::files::{follows_no_link, protection};
use crate::report::clean;
use crate::{Error, Report, Verdict};
use similar::TextDiff;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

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
            // Git does not end a line at a lone carriage return.
            let before: Vec<_> = c.before.split_inclusive('\n').collect();
            let after: Vec<_> = c.after.split_inclusive('\n').collect();
            TextDiff::configure()
                .newline_terminated(true)
                .diff_slices(&before, &after)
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
/// document is protected, if a local link would no longer get the same repair, or
/// if a file is no longer the regular file that was scanned or cannot be
/// written. Each document is replaced as a whole. One that changes or fails at
/// the last moment stays as it is, and the error names the files.
pub fn write(root: &Path, changes: &[Change<'_>]) -> Result<(), Error> {
    let root = root.canonicalize()?;
    let mut cache = Cache::default();
    for change in changes {
        let path = root.join(change.file);
        let relative = path
            .strip_prefix(&root)
            .map_err(|_| changed(change.file, ""))?;
        if let Some(why) = protection(relative) {
            return Err(clean(&format!(
                "{}: {why}; nothing written",
                change.file.display()
            ))
            .into());
        }
        for (url, new) in &change.fixes {
            if !still_proven(&root, &path, url, new, &mut cache) {
                return Err(changed(change.file, &format!(": the target of {url}")));
            }
        }
    }
    let mut drafts = Vec::new();
    for change in changes {
        if !unchanged(&root, change) {
            return Err(changed(change.file, ""));
        }
        let draft = Draft::new(&root, change, drafts.len()).map_err(|why| {
            let file = change.file.display();
            clean(&format!(
                "{file} cannot be written ({why}); nothing written"
            ))
        })?;
        drafts.push(draft);
    }
    replace(&root, drafts)
}

fn changed(file: &Path, what: &str) -> Error {
    let text = format!(
        "{}{what} changed during the run; nothing written, run it again",
        file.display()
    );
    clean(&text).into()
}

/// Whether a document is still the regular file that was scanned.
fn unchanged(root: &Path, change: &Change<'_>) -> bool {
    let path = root.join(change.file);
    follows_no_link(root, &path)
        && path.is_file()
        && path.canonicalize().is_ok_and(|p| {
            p.strip_prefix(root)
                .is_ok_and(|file| protection(file).is_none())
        })
        && fs::read(&path).is_ok_and(|now| now == change.before.as_bytes())
}

/// The new text of a document, in a file beside it that takes its place, so
/// that the document is never empty or cut.
struct Draft<'a> {
    change: &'a Change<'a>,
    temporary: PathBuf,
}

impl<'a> Draft<'a> {
    fn new(root: &Path, change: &'a Change<'a>, number: usize) -> std::io::Result<Self> {
        let path = root.join(change.file);
        // Replacing a file needs no right to write to it, so ask for that here.
        let old = OpenOptions::new().write(true).open(&path)?.metadata()?;
        if old.permissions().readonly() {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        // In containers the process number repeats, and a file can be left over.
        let time = UNIX_EPOCH.elapsed().map_or(0, |time| time.as_nanos());
        let name = format!(".provenfix-{}-{time}-{number}", std::process::id());
        let temporary = path.with_file_name(name);
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.write(true).create_new(true).open(&temporary)?;
        // From here on, the temporary file is removed on every way out.
        let draft = Self { change, temporary };
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, fchown};
            let _ = fchown(&file, None, Some(old.gid()));
            let _ = fchown(&file, Some(old.uid()), None);
            // Only root can give a file to anyone. With another owner or group,
            // the same mode would open the text to other people.
            let new = file.metadata()?;
            if (new.uid(), new.gid()) != (old.uid(), old.gid()) {
                return Err(std::io::Error::other("its owner or group would change"));
            }
        }
        file.set_permissions(old.permissions())?;
        file.write_all(change.after.as_bytes())?;
        file.sync_all()?;
        Ok(draft)
    }
}

impl Drop for Draft<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
    }
}

/// Puts each draft in place. A document that changed at the last moment is left
/// alone, and the error names every file on both sides.
fn replace(root: &Path, drafts: Vec<Draft<'_>>) -> Result<(), Error> {
    let (mut written, mut left) = (Vec::new(), Vec::new());
    for draft in drafts {
        let file = draft.change.file.display();
        if !unchanged(root, draft.change) {
            left.push(format!("{file} (changed during the run)"));
        } else if let Err(why) = fs::rename(&draft.temporary, root.join(draft.change.file)) {
            left.push(format!("{file} ({why})"));
        } else {
            written.push(file.to_string());
        }
    }
    if left.is_empty() {
        return Ok(());
    }
    if written.is_empty() {
        written.push("none".into());
    }
    let (left, written) = (left.join(", "), written.join(", "));
    Err(clean(&format!(
        "not written: {left}; written: {written}; run it again"
    ))
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_saved_at_the_last_moment_is_left_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let change = |file| Change {
            file: Path::new(file),
            before: "old",
            after: "new".into(),
            fixes: Vec::new(),
        };
        let mut changes = ["a.md", "b.md", "c.md"].map(change);
        // Repairs are counted, not documents.
        changes[0].fixes = vec![("x", "y"); 2];
        changes[1].fixes = vec![("x", "y")];
        changes[2].fixes = vec![("x", "y")];
        for change in &changes {
            fs::write(root.join(change.file), "old").unwrap();
        }
        let drafts = changes.iter().enumerate();
        let drafts = drafts.map(|(n, c)| Draft::new(&root, c, n).unwrap());
        let drafts = drafts.collect();
        fs::write(root.join("b.md"), "saved meanwhile").unwrap();
        let why = replace(&root, drafts).unwrap_err().to_string();
        assert_eq!(
            why,
            "not written: b.md (changed during the run); written: a.md, c.md (3 repairs applied); run it again"
        );
        let now = |name| fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(
            ["a.md", "b.md", "c.md"].map(now),
            ["new", "saved meanwhile", "new"]
        );
        assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
    }

    /// The text is the same, and the link stays in the folder.
    #[cfg(unix)]
    #[test]
    fn a_document_that_became_a_link_is_not_written() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("docs")).unwrap();
        fs::write(root.join("docs/a.md"), "old").unwrap();
        symlink("docs/a.md", root.join("link.md")).unwrap();
        symlink("docs", root.join("same")).unwrap();
        for (file, expected) in [
            ("docs/a.md", true),
            ("link.md", false),
            ("same/a.md", false),
        ] {
            let change = Change {
                file: Path::new(file),
                before: "old",
                after: "new".into(),
                fixes: Vec::new(),
            };
            assert_eq!(unchanged(&root, &change), expected, "{file}");
        }
    }

    /// `similar` ends a line at a lone carriage return and Git does not.
    #[test]
    fn the_patch_of_a_line_with_a_carriage_return_applies() {
        let dir = tempfile::tempdir().unwrap();
        let before = "a\n\nold line\rstill the same git line\n[x](old)\r\nend";
        let after = before.replace("(old)", "(new)");
        fs::write(dir.path().join("a.md"), before).unwrap();
        let patch = diff(&[Change {
            file: Path::new("a.md"),
            before,
            after: after.clone(),
            fixes: Vec::new(),
        }]);
        fs::write(dir.path().join("p.diff"), patch).unwrap();
        let applied = std::process::Command::new("git")
            .args(["-c", "core.autocrlf=false", "apply", "p.diff"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(applied.status.success(), "{applied:?}");
        let now = fs::read_to_string(dir.path().join("a.md")).unwrap();
        assert_eq!(now, after);
    }
}
