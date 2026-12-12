//! Read raw Git blobs, including partially staged files, without a checkout.

use super::{MARKDOWN, has_extension};
use crate::Error;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn git() -> Command {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.fsmonitor=false"])
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .stdin(Stdio::null());
    cmd
}

fn output(args: &[&str]) -> Result<Vec<u8>, Error> {
    let result = git().args(args).output()?;
    if !result.status.success() {
        return Err(format!("git {} failed; run inside a Git working tree", args[0]).into());
    }
    Ok(result.stdout)
}

fn path(bytes: &[u8]) -> Result<PathBuf, Error> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(std::ffi::OsStr::from_bytes(bytes).into())
    }
    #[cfg(not(unix))]
    {
        Ok(std::str::from_utf8(bytes)?.into())
    }
}

pub(super) fn changed_documents() -> Result<Vec<PathBuf>, Error> {
    // A rename is a deletion plus an addition. Only its new name matters.
    let names = output(&[
        "diff",
        "--cached",
        "--name-only",
        "-z",
        "--no-relative",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--diff-filter=AMT",
        "--",
        ":/",
    ])?;
    let mut docs = Vec::new();
    for name in names.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let file = path(name)?;
        if has_extension(&file, &MARKDOWN) || has_extension(&file, &["rst"]) {
            docs.push(file);
        }
    }
    Ok(docs)
}

pub(super) struct Index {
    files: HashMap<PathBuf, String>,
    directories: HashSet<PathBuf>,
}

impl Index {
    pub(super) fn load() -> Result<Self, Error> {
        let entries = output(&["ls-files", "--stage", "--full-name", "-z", "--", ":/"])?;
        let mut files = HashMap::new();
        let mut directories = HashSet::new();
        for record in entries.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let tab = record
                .iter()
                .position(|b| *b == b'\t')
                .ok_or("invalid Git index entry")?;
            let mut fields = std::str::from_utf8(&record[..tab])?.split_whitespace();
            let mode = fields.next();
            let oid = fields.next().ok_or("missing Git object ID")?;
            if fields.next() != Some("0") {
                return Err("resolve Git index conflicts before checking links".into());
            }
            // Symlink blobs and submodules are not regular documents or targets.
            if !matches!(mode, Some("100644" | "100755")) {
                continue;
            }
            let file = path(&record[tab + 1..])?;
            for parent in file.ancestors().skip(1) {
                if !directories.insert(parent.to_owned()) {
                    break;
                }
            }
            files.insert(file, oid.to_owned());
        }
        Ok(Self { files, directories })
    }

    pub(super) fn contains(&self, path: &Path) -> bool {
        self.is_file(path) || self.directories.contains(path)
    }

    pub(super) fn is_file(&self, path: &Path) -> bool {
        self.files.contains_key(path)
    }

    pub(super) fn read(&self, path: &Path) -> Result<String, String> {
        // Address blobs by object ID, never by a user-supplied revision or path.
        let mut child = git()
            .args(["cat-file", "blob", &self.files[path]])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let text = super::read(child.stdout.take().expect("piped stdout"));
        let status = child.wait().map_err(|e| e.to_string())?;
        if text.is_ok() && !status.success() {
            return Err("cannot read staged Git blob".into());
        }
        text
    }
}
