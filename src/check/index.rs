//! Read raw Git blobs, including partially staged files, without a checkout.

use super::{MARKDOWN, MAX_DOCUMENT, Place, has_extension, is_document};
use crate::Error;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::rc::Rc;

fn git() -> Command {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.fsmonitor=false"])
        .args(["-c", "safe.bareRepository=explicit"])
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

pub(super) fn changed_files(include: fn(&Path) -> bool) -> Result<Vec<PathBuf>, Error> {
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
        if include(&file) {
            docs.push(file);
        }
    }
    Ok(docs)
}

#[derive(Default)]
pub(super) struct Coverage {
    pub paths: usize,
    pub documents: usize,
    pub removed: usize,
    pub removed_documents: usize,
    pub non_regular: usize,
    pub unmerged: usize,
    pub markdown: bool,
}

// Only --explain pays for the additional metadata. Git emits a header and
// a NUL-delimited path per change when rename detection is disabled.
pub(super) fn coverage() -> Result<Coverage, Error> {
    let data = output(&[
        "diff",
        "--cached",
        "--raw",
        "-z",
        "--no-relative",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        "--",
        ":/",
    ])?;
    let mut parts = data.split(|b| *b == 0).filter(|s| !s.is_empty());
    let mut scope = Coverage::default();
    while let Some(header) = parts.next() {
        let name = parts.next().ok_or("missing staged path")?;
        let mut fields = std::str::from_utf8(header)?.split_ascii_whitespace();
        let old = fields
            .next()
            .and_then(|s| s.strip_prefix(':'))
            .ok_or("invalid staged mode")?;
        let new = fields.next().ok_or("missing staged mode")?;
        let regular = |s: &str| matches!(s, "100644" | "100755");
        scope.paths += 1;
        if fields.next_back() == Some("U") {
            scope.unmerged += 1;
        } else if regular(new) {
            let file = path(name)?;
            if is_document(&file) {
                scope.documents += 1;
                scope.markdown |= has_extension(&file, &MARKDOWN);
            }
        } else {
            if regular(old) {
                scope.removed += 1;
                scope.removed_documents += usize::from(is_document(&path(name)?));
            }
            // Deleted symlinks and submodules were never regular targets.
            scope.non_regular += usize::from(new != "000000" || !regular(old));
        }
    }
    Ok(scope)
}

#[derive(Default)]
pub(super) struct Index {
    // An executable-bit change counts as a staged change even with the same blob.
    files: HashMap<PathBuf, (String, bool)>,
    directories: HashSet<PathBuf>,
    /// Symbolic links and submodules.
    others: HashSet<PathBuf>,
    reader: RefCell<Option<Batch>>,
    /// Files and folders of HEAD that are not here, so no build makes them.
    gone: HashSet<PathBuf>,
    /// The staged rules of each folder, so that each is read once.
    rules: RefCell<HashMap<PathBuf, Option<Rc<Gitignore>>>>,
}

impl Index {
    pub(super) fn load() -> Result<Self, Error> {
        let entries = output(&["ls-files", "--stage", "--full-name", "-z", "--", ":/"])?;
        Self::parse(&entries, false)
    }

    pub(super) fn head() -> Result<Self, Error> {
        let rev = git()
            .args(["rev-parse", "--verify", "--quiet", "HEAD"])
            .output()?;
        if rev.status.code() == Some(1) {
            return Ok(Self::default()); // No commits yet.
        }
        if !rev.status.success() {
            return Err("could not resolve HEAD".into());
        }
        let oid = std::str::from_utf8(&rev.stdout)?.trim();
        let entries = output(&["ls-tree", "-r", "-z", "--full-tree", oid])?;
        Self::parse(&entries, true)
    }

    fn parse(entries: &[u8], committed: bool) -> Result<Self, Error> {
        let mut files = HashMap::new();
        let mut directories = HashSet::new();
        let mut others = HashSet::new();
        for record in entries.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let tab = record
                .iter()
                .position(|b| *b == b'\t')
                .ok_or("invalid Git index entry")?;
            let mut fields = std::str::from_utf8(&record[..tab])?.split_whitespace();
            let mode = fields.next();
            let oid = if committed {
                fields.next(); // Object type in ls-tree.
                fields.next()
            } else {
                let id = fields.next();
                if fields.next() != Some("0") {
                    return Err("resolve Git index conflicts before checking links".into());
                }
                id
            };
            let oid = oid.ok_or("missing Git object ID")?;
            if oid.is_empty() || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("invalid Git object ID".into());
            }
            // Symlink blobs and submodules are not regular documents or targets.
            let regular = matches!(mode, Some("100644" | "100755"));
            let file = match path(&record[tab + 1..]) {
                Err(_) if !regular => continue,
                file => file?,
            };
            for parent in file.ancestors().skip(1) {
                if !directories.insert(parent.to_owned()) {
                    break;
                }
            }
            if !regular {
                others.insert(file);
                continue;
            }
            files.insert(file, (oid.to_owned(), mode == Some("100755")));
        }
        Ok(Self {
            files,
            directories,
            others,
            reader: RefCell::default(),
            gone: HashSet::new(),
            rules: RefCell::default(),
        })
    }

    pub(super) fn documents(&self, old: &Self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        // Non-document edits cannot remove headings. Deletions include moves
        // and regular files that became symlinks or submodules.
        // An added guide.md can take precedence over guide.mdx for "guide".
        let incoming = old.files.keys().any(|path| !self.files.contains_key(path))
            || self.files.iter().any(|(path, blob)| {
                has_extension(path, &MARKDOWN) && old.files.get(path) != Some(blob)
            });
        let mut changed = Vec::new();
        let mut unchanged = Vec::new();
        for (path, blob) in &self.files {
            if is_document(path) {
                if old.files.get(path) != Some(blob) {
                    changed.push(path.clone());
                } else if incoming && has_extension(path, &MARKDOWN) {
                    unchanged.push(path.clone());
                }
            }
        }
        changed.sort();
        unchanged.sort();
        (changed, unchanged)
    }

    /// Files of `old` that are gone and whose content is now in exactly one new
    /// file, with the new path and the blob id. Content that any other file has
    /// in either snapshot proves nothing.
    pub(super) fn moves<'a>(&'a self, old: &'a Self) -> HashMap<&'a Path, (&'a Path, &'a str)> {
        let by_blob = |index: &'a Self| {
            let mut blobs: HashMap<&str, Vec<&Path>> = HashMap::new();
            for (path, (oid, _)) in &index.files {
                blobs.entry(oid).or_default().push(path);
            }
            blobs
        };
        let now = by_blob(self);
        by_blob(old)
            .into_iter()
            .filter_map(|(oid, was)| match (&was[..], now.get(oid)?.as_slice()) {
                (&[was], &[new]) if !self.is_file(was) && !old.is_file(new) => {
                    Some((was, (new, oid)))
                }
                _ => None,
            })
            .collect()
    }

    /// Remembers what this snapshot no longer has.
    pub(super) fn compare_with(&mut self, old: &Self) {
        let files = old.files.keys().filter(|p| !self.files.contains_key(*p));
        let folders = old.directories.difference(&self.directories);
        self.gone = files.chain(folders).cloned().collect();
    }

    /// Whether a staged `.gitignore` excludes `path` or a folder that holds it.
    pub(super) fn git_ignores(&self, path: &Path, is_folder: bool) -> bool {
        if self.gone.contains(path) {
            return false;
        }
        // From the path itself up to the top, which is the empty path.
        let parts: Vec<_> = path.ancestors().collect();
        let mut rules = Vec::new();
        for (depth, pair) in parts.windows(2).rev().enumerate() {
            let (part, folder) = (pair[0], pair[1]);
            let file = folder.join(".gitignore");
            if self.is_file(&file) {
                let mut kept = self.rules.borrow_mut();
                let read = kept
                    .entry(file)
                    .or_insert_with_key(|file| self.compile(file));
                rules.extend(read.clone());
            }
            let is_folder = is_folder || depth + 2 < parts.len();
            // The nearest rule wins.
            let found = rules
                .iter()
                .rev()
                .map(|rules: &Rc<Gitignore>| rules.matched(part, is_folder))
                .find(|found| !found.is_none());
            if found.is_some_and(|found| found.is_ignore()) {
                return true;
            }
        }
        false
    }

    /// The rules of a staged `.gitignore`, if it can be read.
    fn compile(&self, file: &Path) -> Option<Rc<Gitignore>> {
        let text = self.read(file).ok()?;
        let mut builder = GitignoreBuilder::new(file.parent()?);
        for line in text.trim_start_matches('\u{feff}').lines() {
            // A line that is no rule excludes nothing.
            let _ = builder.add_line(None, line);
        }
        builder.build().ok().map(Rc::new)
    }

    pub(super) fn place(&self, path: &Path) -> Place {
        if self.is_file(path) || self.directories.contains(path) {
            Place::At(path.to_owned())
        } else if self.excludes(path) {
            Place::Unknown("the Git index has a symbolic link or a submodule on this path")
        } else {
            Place::Missing
        }
    }

    /// Whether the path is, or is below, an entry that is not a regular file.
    pub(super) fn excludes(&self, path: &Path) -> bool {
        // From the top, because a link can have any number of folders.
        let parts: Vec<_> = path.ancestors().collect();
        let mut parts = parts.into_iter().rev();
        parts
            .find(|part| !self.directories.contains(*part))
            .is_some_and(|part| self.others.contains(part))
    }

    pub(super) fn is_file(&self, path: &Path) -> bool {
        self.files.contains_key(path)
    }

    pub(super) fn names(&self, folder: &Path) -> impl Iterator<Item = &std::ffi::OsStr> {
        self.files
            .keys()
            .chain(&self.directories)
            .chain(&self.others)
            .filter(move |path| path.parent() == Some(folder))
            .filter_map(|path| path.file_name())
    }

    pub(super) fn read(&self, path: &Path) -> Result<String, String> {
        let mut reader = self.reader.borrow_mut();
        if reader.is_none() {
            *reader = Some(Batch::new().map_err(|e| e.to_string())?);
        }
        let result = reader.as_mut().unwrap().read(&self.files[path].0);
        if result.is_err() {
            // An oversized or malformed response can leave unread bytes.
            *reader = None;
        }
        result
    }
}

// A single offline Git process per snapshot, even for thousands of referrers.
struct Batch {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Batch {
    fn new() -> std::io::Result<Self> {
        let mut child = git()
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Self { child, output })
    }

    fn read(&mut self, oid: &str) -> Result<String, String> {
        let input = self.child.stdin.as_mut().expect("piped stdin");
        writeln!(input, "{oid}").map_err(|e| e.to_string())?;
        let mut header = String::new();
        self.output
            .read_line(&mut header)
            .map_err(|e| e.to_string())?;
        let mut fields = header.split_whitespace();
        if fields.next() != Some(oid) || fields.next() != Some("blob") {
            return Err("cannot read staged Git blob".into());
        }
        let size: u64 = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or("invalid Git blob size")?;
        if size > MAX_DOCUMENT {
            return Err("larger than 2 MiB".into());
        }
        let mut data = vec![0; size as usize + 1];
        self.output
            .read_exact(&mut data)
            .map_err(|e| e.to_string())?;
        if data.pop() != Some(b'\n') {
            return Err("invalid Git blob framing".into());
        }
        String::from_utf8(data).map_err(|_| "not valid UTF-8".into())
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        // A producer of a rejected large blob may still be blocked on stdout.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
