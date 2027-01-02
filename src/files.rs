//! The files of a folder, and where a name in it leads. Nothing is looked at
//! through a symbolic link that leads out of the folder.

use crate::Error;
use crate::check::MAX_DOCUMENT;
use crate::report::clean;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, is_separator};
use std::rc::Rc;

/// Where a name leads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// To this file or folder, which is inside.
    At(PathBuf),
    /// To nothing.
    Missing,
    /// The target could not be determined. Do not try another name.
    Unknown(&'static str),
    /// Out of the folder. Whether something is there is not known.
    Outside,
}

fn lookup_error(error: std::io::Error) -> Place {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename => {
            Place::Missing
        }
        // Rust rejects embedded NULs before calling the OS.
        ErrorKind::InvalidInput if error.raw_os_error().is_none() => Place::Missing,
        ErrorKind::PermissionDenied => {
            Place::Unknown("permission denied while checking the target")
        }
        _ => Place::Unknown("the file system could not check the target"),
    }
}

/// Follows the name part by part, and stops before it looks at anything outside
/// `root`, which must be canonical.
pub(crate) fn place(root: &Path, path: &Path) -> Place {
    let Ok(rest) = path.strip_prefix(root) else {
        return Place::Outside;
    };
    let parts = |path: &Path| -> Vec<OsString> {
        let parts = path.components().rev();
        let parts = parts.filter(|part| !matches!(part, Component::RootDir | Component::CurDir));
        parts.map(|part| part.as_os_str().to_owned()).collect()
    };
    let mut todo = parts(rest);
    let mut at = root.to_owned();
    let mut links = 0;
    while let Some(part) = todo.pop() {
        if part == ".." || part == "." {
            // On Windows a target can start at another drive.
            if !at.starts_with(root) && !root.starts_with(&at) {
                return Place::Outside;
            }
            match at.metadata() {
                Ok(data) if data.is_dir() => {}
                Ok(_) => return Place::Missing,
                Err(error) => return lookup_error(error),
            }
            if part == ".." {
                at.pop();
            }
            continue;
        }
        let next = at.join(&part);
        // The folders above the root are known, so a link may pass through them.
        if root.starts_with(&next) {
            at = next;
            continue;
        }
        if !next.starts_with(root) {
            return Place::Outside;
        }
        let data = match next.symlink_metadata() {
            Ok(data) => data,
            Err(error) => return lookup_error(error),
        };
        if !data.is_symlink() {
            at = next;
            continue;
        }
        links += 1;
        if links > 40 {
            return Place::Unknown("too many symbolic links to check the target");
        }
        let target = match next.read_link() {
            Ok(target) => target,
            Err(error) => return lookup_error(error),
        };
        // `a/` and `a/.` name a folder only. The parts of a path do not say so.
        let name = target.as_os_str().as_encoded_bytes();
        let name = name.strip_suffix(b".").unwrap_or(name);
        if name.last().is_some_and(|c| is_separator(char::from(*c))) {
            todo.push(".".into());
        }
        if target.has_root() {
            // shortcut: a target that names the root in another way, as through a
            // link above it or without the `\\?\` of Windows, counts as outside.
            // Compare it with the names people use for the root if that is common.
            at = target.ancestors().last().unwrap_or(&target).to_owned();
            let rest = target.strip_prefix(&at).unwrap_or(&target);
            todo.extend(parts(rest));
        } else {
            todo.extend(parts(&target));
        }
    }
    if !at.starts_with(root) {
        return Place::Outside;
    }
    // No link is left in it. This gives the names as the disk writes them.
    match at.canonicalize() {
        Ok(real) if real.starts_with(root) => Place::At(real),
        Ok(_) => Place::Outside,
        Err(error) => lookup_error(error),
    }
}

/// Whether no part of a name below `folder` is a symbolic link. A part that
/// cannot be looked at may be one.
pub(crate) fn follows_no_link(folder: &Path, path: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(folder) else {
        return false;
    };
    // From the top, so that nothing is looked at behind a link.
    let mut at = folder.to_owned();
    for part in rest.components() {
        at.push(part);
        match at.symlink_metadata() {
            Ok(data) if data.is_symlink() => return false,
            Ok(_) => {}
            // Nothing is below it, and a link can have any number of folders.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => break,
            Err(_) => return false,
        }
    }
    true
}

/// Whether the folder is the top of a repository. A link counts, wherever it leads.
pub(crate) fn is_repository(folder: &Path) -> bool {
    folder.join(".git").symlink_metadata().is_ok()
}

/// Whether the rules of Git start here. Jujutsu follows them too.
fn starts_rules(folder: &Path) -> bool {
    is_repository(folder) || folder.join(".jj").symlink_metadata().is_ok()
}

/// How many folders above `root` the top of its repository is, if it is in one.
pub(crate) fn top(root: &Path) -> Option<usize> {
    root.ancestors().position(is_repository)
}

/// Dependency folders that the quality checks skip.
pub(crate) fn dependency_folder(name: &str) -> bool {
    matches!(name, "vendor" | "node_modules")
}

/// Why a document below the scanned root must be left for a person to edit.
/// Both the index and the disk walk supply paths relative to that root.
pub(crate) fn protection(file: &Path) -> Option<&'static str> {
    if file
        .parent()?
        .iter()
        .filter_map(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .any(|name| dependency_folder(&name) || matches!(&*name, "third_party" | "third-party"))
    {
        return Some("this document is in a protected third-party folder");
    }
    let stem = file.file_stem()?.to_string_lossy();
    let name = match stem.split_once(['-', '.', '_']) {
        Some((_, "")) => return None,
        Some((name, _)) => name,
        None => &stem,
    };
    let suffixed = ["LICENSE", "LICENCE", "COPYING", "NOTICE"]
        .iter()
        .any(|base| name.eq_ignore_ascii_case(base));
    let whole = stem.to_ascii_uppercase().replace(['_', '-', ' '], "");
    let exact = match whole.strip_prefix("THIRDPARTY") {
        Some(rest) => matches!(
            rest,
            "LICENSE" | "LICENSES" | "LICENCE" | "LICENCES" | "NOTICE" | "NOTICES"
        ),
        // A page called LICENSES can be a normal one.
        None => matches!(whole.as_str(), "UNLICENSE" | "NOTICES"),
    };
    (suffixed || exact).then_some("this is a protected license or notice file")
}

/// What a walk found.
pub(crate) struct Files {
    /// Regular files, sorted.
    pub(crate) found: Vec<PathBuf>,
    /// Ignore files that were not used, relative to the root, with the reason.
    pub(crate) skipped: Vec<(PathBuf, String)>,
}

/// Regular files below `root` that no `.gitignore` or `.ignore` excludes, with
/// the rules of the folders above it up to the top of the repository. Symbolic
/// links are never followed, and nested Git repositories and the names in `skip`
/// are not entered.
pub(crate) fn files(root: &Path, skip: fn(&str) -> bool) -> Result<Files, Error> {
    let mut walk = Walk {
        root,
        skip,
        rules: Vec::new(),
        files: Files {
            found: Vec::new(),
            skipped: Vec::new(),
        },
    };
    walk.enter_above(&mut KeptRules::new());
    // One folder is open at a time, because a tree can be very deep.
    let mut todo = vec![(root.to_owned(), walk.rules.len())];
    while let Some((folder, depth)) = todo.pop() {
        walk.rules.truncate(depth);
        let folders = walk.folder(&folder)?;
        todo.extend(folders.into_iter().map(|inner| (inner, depth + 1)));
    }
    walk.files.found.sort();
    walk.files.skipped.sort();
    Ok(walk.files)
}

/// Whether a `.gitignore` excludes `path`, below `root`, or a folder that holds
/// it. Nothing needs to be there. `kept` holds the rules that were read for
/// earlier paths below the same root.
pub(crate) fn git_ignores(root: &Path, path: &Path, is_folder: bool, kept: &mut KeptRules) -> bool {
    let Ok(rest) = path.strip_prefix(root) else {
        return false;
    };
    let mut walk = Walk {
        root,
        skip: |_| false,
        rules: Vec::new(),
        files: Files {
            found: Vec::new(),
            skipped: Vec::new(),
        },
    };
    walk.enter_above(kept);
    let mut at = root.to_owned();
    let mut parts = rest.components().peekable();
    while let Some(part) = parts.next() {
        walk.enter_kept(&at, kept);
        at.push(part);
        if walk.git_excludes(&at, is_folder || parts.peek().is_some()) {
            return true;
        }
        // No rules are read behind a link, which could lead out.
        if at.symlink_metadata().is_ok_and(|data| data.is_symlink()) {
            break;
        }
    }
    false
}

/// The rules of the folders that were read, so that each is read once.
pub(crate) type KeptRules = HashMap<PathBuf, Rc<Rules>>;

/// The rules of one folder.
pub(crate) struct Rules {
    ignore: Gitignore,
    git: Gitignore,
    /// Git does not look at the rules above a repository.
    repository: bool,
}

struct Walk<'a> {
    root: &'a Path,
    skip: fn(&str) -> bool,
    /// Of the folders from the top down to the current one.
    rules: Vec<Rc<Rules>>,
    files: Files,
}

impl Walk<'_> {
    /// The rules of the folders above the root, up to the top of its repository.
    fn enter_above(&mut self, kept: &mut KeptRules) {
        let root = self.root;
        let count = root.ancestors().position(starts_rules).unwrap_or(0);
        let above: Vec<_> = root.ancestors().skip(1).take(count).collect();
        for folder in above.into_iter().rev() {
            self.enter_kept(folder, kept);
        }
    }

    /// `enter`, which reads the files of a folder only the first time.
    fn enter_kept(&mut self, folder: &Path, kept: &mut KeptRules) {
        if let Some(rules) = kept.get(folder) {
            self.rules.push(rules.clone());
        } else {
            self.enter(folder);
            let rules = self.rules.last().expect("just entered").clone();
            kept.insert(folder.to_owned(), rules);
        }
    }

    fn enter(&mut self, folder: &Path) {
        let repository = starts_rules(folder);
        let ignore = self.load(folder, ".ignore");
        // As in Git, these rules count only in a repository.
        let git = if repository || self.rules.iter().any(|rules| rules.repository) {
            self.load(folder, ".gitignore")
        } else {
            Gitignore::empty()
        };
        self.rules.push(Rc::new(Rules {
            ignore,
            git,
            repository,
        }));
    }

    /// Lines that are no rules, and files that cannot be read, exclude nothing.
    fn load(&mut self, folder: &Path, name: &str) -> Gitignore {
        let mut path = folder.join(name);
        if path.is_symlink() {
            match place(self.root, &path) {
                Place::At(real) => path = real,
                Place::Missing | Place::Unknown(_) => return Gitignore::empty(),
                Place::Outside => {
                    let why = if folder.starts_with(self.root) {
                        "a symbolic link that leads out of the scanned folder"
                    } else {
                        "a symbolic link above the scanned folder"
                    };
                    let why = format!("{why} is not followed, so its rules were not used");
                    self.skip_rules(folder, name, why);
                    return Gitignore::empty();
                }
            }
        }
        if !path.is_file() {
            return Gitignore::empty();
        }
        if path.metadata().is_ok_and(|data| data.len() > MAX_DOCUMENT) {
            let why = "larger than 2 MiB, so its rules were not used".to_owned();
            self.skip_rules(folder, name, why);
            return Gitignore::empty();
        }
        let mut builder = GitignoreBuilder::new(folder);
        // The error holds the text of the line, so it is never shown.
        let _ = builder.add(path);
        builder.build().unwrap_or_else(|_| Gitignore::empty())
    }

    /// Lists an ignore file whose rules are not used.
    fn skip_rules(&mut self, folder: &Path, name: &str, why: String) {
        let shown = match folder.strip_prefix(self.root) {
            Ok(inside) => inside.join(name),
            Err(_) => {
                let above = self.root.ancestors().position(|top| top == folder);
                Path::new(&"../".repeat(above.unwrap_or(0))).join(name)
            }
        };
        self.files.skipped.push((shown, why));
    }

    /// The nearest rule wins, and `.ignore` wins over `.gitignore`.
    fn excludes(&self, path: &Path, is_folder: bool) -> bool {
        for rules in self.rules.iter().rev() {
            let found = rules.ignore.matched(path, is_folder);
            if !found.is_none() {
                return found.is_ignore();
            }
        }
        self.git_excludes(path, is_folder)
    }

    /// The same, by the rules of Git alone.
    fn git_excludes(&self, path: &Path, is_folder: bool) -> bool {
        for rules in self.rules.iter().rev() {
            let found = rules.git.matched(path, is_folder);
            if !found.is_none() {
                return found.is_ignore();
            }
            if rules.repository {
                break;
            }
        }
        false
    }

    /// Adds the files of one folder, and gives the folders in it.
    fn folder(&mut self, folder: &Path) -> Result<Vec<PathBuf>, Error> {
        let root = self.root;
        let failed = |why: std::io::Error| {
            let folder = folder.strip_prefix(root).unwrap_or(folder);
            clean(&format!("cannot read the folder {folder:?}: {why}"))
        };
        let entries = folder.read_dir().map_err(failed)?;
        self.enter(folder);
        let mut folders = Vec::new();
        for entry in entries {
            let entry = entry.map_err(failed)?;
            let kind = entry.file_type().map_err(failed)?;
            let path = entry.path();
            if entry.file_name().to_str().is_some_and(self.skip)
                || !(kind.is_file() || kind.is_dir())
                || self.excludes(&path, kind.is_dir())
            {
                continue;
            }
            if kind.is_file() {
                self.files.found.push(path);
            } else if !is_repository(&path) {
                folders.push(path);
            }
        }
        Ok(folders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn names(root: &Path, files: &Files) -> Vec<String> {
        let names = files.found.iter().map(|f| f.strip_prefix(root).unwrap());
        let names = names.map(|f| f.to_str().unwrap().replace('\\', "/"));
        names.filter(|name| !name.contains("ignore")).collect()
    }

    fn write(root: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    /// The rules decide as in the library that walked the folders before.
    #[test]
    fn rules_of_nearer_folders_win() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        write(
            &top,
            &[
                // Above the repository, so it is not read.
                (".ignore", "far.md\n"),
                (".gitignore", "far.md\n"),
                ("repo/.git/HEAD", ""),
                ("repo/.gitignore", "*.log\n/docs/top.md\n[a-\nout/\n"),
                ("repo/.ignore", "own.md\n"),
                ("repo/docs/.gitignore", "!keep.log\n!own.md\n"),
                ("repo/docs/far.md", ""),
                ("repo/docs/top.md", ""),
                ("repo/docs/sub/top.md", ""),
                ("repo/docs/own.md", ""),
                ("repo/docs/a.log", ""),
                ("repo/docs/keep.log", ""),
                ("repo/docs/out/a.md", ""),
                ("repo/docs/sub/out", ""),
                ("repo/docs/nested/.git/HEAD", ""),
                ("repo/docs/nested/a.md", ""),
                ("repo/docs/skip/a.md", ""),
                // The rules of a folder say nothing about the one beside it.
                ("repo/docs/x/.gitignore", "one.md\n"),
                ("repo/docs/x/one.md", ""),
                ("repo/docs/x/two.md", ""),
                ("repo/docs/y/.gitignore", "two.md\n"),
                ("repo/docs/y/one.md", ""),
                ("repo/docs/y/two.md", ""),
            ],
        );
        let expected = [
            "far.md",
            "keep.log",
            "sub/out",
            "sub/top.md",
            "x/two.md",
            "y/one.md",
        ];
        let root = top.join("repo/docs");
        let files = files(&root, |name| name == "skip").unwrap();
        assert_eq!(names(&root, &files), expected);
        assert_eq!(files.skipped, []);
        let mut walked: Vec<_> = ignore::WalkBuilder::new(&root)
            .hidden(false)
            .git_global(false)
            .git_exclude(false)
            .filter_entry(|e| e.file_name() != "skip" && !e.path().join(".git").exists())
            .build()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .map(ignore::DirEntry::into_path)
            .collect();
        walked.sort();
        // The library also reads `.ignore` above the repository.
        walked.push(root.join("far.md"));
        walked.sort();
        assert_eq!(files.found, walked);
    }

    #[test]
    fn git_rules_count_only_in_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let rules = [(".gitignore", "a.md\n"), (".ignore", "b.md\n")];
        write(&root, &rules);
        write(&root, &[("a.md", ""), ("b.md", "")]);
        let all = files(&root, |_| false).unwrap();
        assert_eq!(names(&root, &all), ["a.md"]);
        // From a folder below it too, and in a repository of Jujutsu.
        write(&root, &[("docs/a.md", ""), ("docs/c.md", "")]);
        for name in [".jj", ".git"] {
            fs::create_dir(root.join(name)).unwrap();
            let all = files(&root, |_| false).unwrap();
            assert_eq!(names(&root, &all), ["docs/c.md"], "{name}");
            let docs = root.join("docs");
            let all = files(&docs, |_| false).unwrap();
            assert_eq!(names(&docs, &all), ["c.md"], "{name}");
            fs::remove_dir(root.join(name)).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn invalid_windows_names_are_missing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("docs")).unwrap();
        assert_eq!(place(&root, &root.join("docs/a?.md")), Place::Missing);
        // Joining "a:b.md" on its own would start a drive-relative path.
        let error = root.join("docs/a:b.md").symlink_metadata().unwrap_err();
        assert_eq!(lookup_error(error), Place::Missing);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_has_one_answer_for_everything_outside() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let root = top.join("root");
        write(&top, &[("root/docs/a.md", ""), ("outside/there.md", "")]);
        let link = |target: &Path, name: &str| symlink(target, root.join(name)).unwrap();
        link(Path::new("../outside"), "out");
        link(&top.join("outside"), "absolute");
        link(Path::new("../outside/gone.md"), "gone.md");
        link(Path::new("out/there.md"), "twice.md");
        link(Path::new("docs"), "same");
        link(&root.join("docs/a.md"), "full.md");
        link(Path::new("../root/docs/a.md"), "around.md");
        link(Path::new("same/../docs/a.md"), "back.md");
        link(Path::new("docs/a.md/../a.md"), "file.md");
        link(Path::new("none.md"), "none-link.md");
        link(Path::new("loop.md"), "loop.md");
        link(Path::new(".."), "above");
        // A name that ends like this is a folder.
        link(Path::new("docs/"), "folder");
        link(Path::new("docs/."), "folder-dot");
        link(Path::new("docs/a.md/"), "slash.md");
        link(Path::new("docs/a.md/."), "dot.md");
        link(&root.join("docs/a.md/"), "full-slash.md");
        link(Path::new("full.md/"), "link-slash.md");
        // Links that lead to each other, as many as Linux follows and one more.
        link(Path::new("docs/a.md"), "1.md");
        for n in 2..=41 {
            link(Path::new(&format!("{}.md", n - 1)), &format!("{n}.md"));
        }
        let at = |name: &str| place(&root, &root.join(name));
        for name in [
            "out",
            "out/there.md",
            "out/gone.md",
            "absolute/there.md",
            "absolute/gone.md",
            "gone.md",
            "twice.md",
            "above",
            "above/outside/there.md",
            "above/none",
        ] {
            assert_eq!(at(name), Place::Outside, "{name}");
        }
        let page = root.join("docs/a.md");
        for name in [
            "same/a.md",
            "full.md",
            "around.md",
            "back.md",
            "above/root/docs/a.md",
            "folder/a.md",
            "folder-dot/a.md",
            "40.md",
        ] {
            assert_eq!(at(name), Place::At(page.clone()), "{name}");
        }
        for name in [
            "none.md",
            "none-link.md",
            "file.md",
            "docs/a.md/b",
            "slash.md",
            "dot.md",
            "full-slash.md",
            "link-slash.md",
        ] {
            assert_eq!(at(name), Place::Missing, "{name}");
        }
        for name in ["loop.md", "41.md"] {
            assert!(matches!(at(name), Place::Unknown(_)), "{name}");
        }
        assert_eq!(place(&root, &top.join("outside")), Place::Outside);
        assert!(follows_no_link(&root, &page));
        assert!(!follows_no_link(&root, &root.join("same/a.md")));
        assert!(!follows_no_link(&root, &root.join("gone.md")));
    }

    #[cfg(unix)]
    #[test]
    fn rules_behind_a_link_count_only_inside() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let root = top.join("repo/docs");
        write(
            &top,
            &[
                ("rules", "a.md\n[z-a]secret\n"),
                ("repo/.git/HEAD", ""),
                ("repo/docs/a.md", ""),
                ("repo/docs/b.md", ""),
                ("repo/docs/own", "b.md\n"),
                ("repo/docs/sub/a.md", ""),
            ],
        );
        symlink(top.join("rules"), top.join("repo/.gitignore")).unwrap();
        symlink(top.join("none"), top.join("repo/.ignore")).unwrap();
        symlink("own", root.join(".gitignore")).unwrap();
        symlink("../../../rules", root.join("sub/.ignore")).unwrap();
        let files = files(&root, |_| false).unwrap();
        assert_eq!(names(&root, &files), ["a.md", "own", "sub/a.md"]);
        let mut skipped: Vec<_> = files.skipped.iter().map(|(f, _)| f.clone()).collect();
        skipped.sort();
        let expected = ["../.gitignore", "../.ignore", "sub/.ignore"].map(PathBuf::from);
        assert_eq!(skipped, expected);
        assert!(!format!("{:?}", files.skipped).contains("secret"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_named_git_counts_wherever_it_leads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        write(
            &root,
            &[("there/a.md", ""), ("gone/a.md", ""), ("b.md", "")],
        );
        for (folder, target) in [("there", root.join("b.md")), ("gone", root.join("none"))] {
            std::os::unix::fs::symlink(target, root.join(folder).join(".git")).unwrap();
        }
        let files = files(&root, |_| false).unwrap();
        assert_eq!(names(&root, &files), ["b.md"]);
    }
}
