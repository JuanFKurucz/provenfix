//! Walks a tree, checks every link and collects the findings.

use crate::anchors::{Anchors, label_key, labels};
use crate::certain::Page;
use crate::extract::{self, Link};
use crate::files::{self, Place, follows_no_link, is_repository};
use crate::net::{Net, Options, noting_cuts};
use crate::{Error, Finding, Report, Verdict, prove};
use percent_encoding::percent_decode_str;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinSet;
use url::Url;

mod index;

pub(crate) const MAX_DOCUMENT: u64 = 2 * 1024 * 1024;

/// Checks every document below `root`. Nothing outside `root` is read, apart
/// from ignore files of an enclosing repository and the settings of a site
/// generator in the folders above `root`, and nothing is written.
pub async fn run(root: &Path, options: Options) -> Result<Report, Error> {
    let root = root.canonicalize()?;
    if !root.is_dir() {
        return Err("the root must be a directory".into());
    }
    // The time limit counts from here.
    let net = Arc::new(Net::new(options)?);
    let mut remote = Vec::new();
    let files = files::files(&root, |name| name == ".git")?;
    let mut report = scan(
        &Tree::Disk(&root),
        files.found.into_iter().filter(|file| is_document(file)),
        &net.options().allow,
        Some(&mut remote),
        None,
    )?;
    // A skipped ignore file is not a document.
    report.no_documents = report.files == 0 && report.skipped.is_empty();
    report.skipped.extend(files.skipped);
    let urls: BTreeSet<&str> = remote.iter().map(|(_, _, l)| l.url.as_str()).collect();
    report.external = urls.len();
    let mut tasks = JoinSet::new();
    for url in urls {
        let (net, url) = (net.clone(), url.to_owned());
        tasks.spawn(async move {
            let (verdict, cut) = noting_cuts(prove::external(&net, &url)).await;
            (url, verdict, cut)
        });
    }
    let mut verdicts = BTreeMap::new();
    while let Some(done) = tasks.join_next().await {
        let (url, verdict, cut) = done?;
        report.cut_short += usize::from(cut);
        verdicts.insert(url, verdict);
    }
    let mut pages = HashMap::new();
    for (file, line, link) in remote {
        let Some(verdict) = verdicts.get(&link.url).filter(|v| **v != Verdict::Ok) else {
            continue;
        };
        let source = report.originals.get(&file);
        let doubt = source
            .filter(|_| matches!(verdict, Verdict::Fix { .. }))
            .and_then(|source| {
                let rst = has_extension(&file, &["rst"]);
                let page = pages
                    .entry(file.clone())
                    .or_insert_with(|| Page::new(source, rst));
                page.doubt_of_place(source, &link, rst)
            });
        push(&mut report, &file, line, link, verdict.clone(), doubt);
    }

    Ok(finish(report))
}

/// Check local links in staged documents against the current Git index.
/// Never read working-tree files, contact linked servers or apply edits.
pub fn check_staged(allow: &[String]) -> Result<Report, Error> {
    let mut paths = index::changed_files(is_document)?;
    if paths.is_empty() {
        return Ok(Report::default());
    }
    let index = index::Index::load()?;
    paths.retain(|p| index.is_file(p));
    let tree = Tree::Index(Box::new(index));
    Ok(finish(scan(&tree, paths, allow, None, None)?))
}

/// Check staged documents and newly broken local links from unchanged Markdown.
/// Only links that resolved in HEAD qualify as incoming regressions. If the
/// old target cannot be read, report a failing link as unverified unless
/// both reads fail. Neither snapshot consults the working copy, including
/// for target anchors.
pub fn check_staged_incoming(allow: &[String]) -> Result<Report, Error> {
    let mut current = index::Index::load()?;
    let previous = index::Index::head()?;
    current.compare_with(&previous);
    let (changed, unchanged) = current.documents(&previous);
    let tree = Tree::Index(Box::new(current));
    let before = Tree::Index(Box::new(previous));
    let mut report = scan(&tree, changed, allow, None, Some((&before, unchanged)))?;
    // After `scan`, which reads the evidence of a missing file as it is.
    name_moves(&mut report, &tree, &before);
    Ok(finish(report))
}

/// Adds to a link to a missing file where Git shows that its content went.
fn name_moves(report: &mut Report, tree: &Tree<'_>, before: &Tree<'_>) {
    let (Tree::Index(now), Tree::Index(old)) = (tree, before) else {
        return;
    };
    let missing = |v: &Verdict| matches!(v, Verdict::Broken(why) if why == NO_FILE);
    if !report.findings.iter().any(|f| missing(&f.verdict)) {
        return;
    }
    let moves = now.moves(old);
    // One read for each moved file, however many links lead to it.
    let mut blank = HashMap::new();
    for finding in &mut report.findings {
        // A page that moved too may have meant another file by the same link.
        if !missing(&finding.verdict) || !old.is_file(&finding.file) {
            continue;
        }
        let path = finding.url.split(['#', '?']).next().unwrap_or_default();
        let Ok(path) = percent_decode_str(path).decode_utf8() else {
            continue;
        };
        let folder = finding.file.parent().unwrap_or(Path::new(""));
        let Some(target) = join_inside(Path::new(""), folder, &path) else {
            continue;
        };
        let Some((&was, &(new, oid))) = moves.get_key_value(target.as_path()) else {
            continue;
        };
        // Many files are empty or hold only space, so a match says nothing.
        // A file that is not text, or is too large to read, is neither.
        let blank = blank
            .entry(new)
            .or_insert_with(|| now.read(new).is_ok_and(|text| text.trim().is_empty()));
        if *blank {
            continue;
        }
        let Some(relative) = relative_path(folder, new) else {
            continue;
        };
        finding.verdict = Verdict::Broken(format!(
            "{NO_FILE}; the same content is now at {relative} (Git blob {} of {} in the last \
             commit)",
            oid.get(..12).unwrap_or(oid),
            was.to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        ));
    }
}

/// `file` as seen from `folder`, both below the top of the repository.
fn relative_path(folder: &Path, file: &Path) -> Option<String> {
    let from: Vec<_> = folder.components().collect();
    let to: Vec<_> = file.components().collect();
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec![".."; from.len() - same];
    for part in &to[same..] {
        parts.push(part.as_os_str().to_str()?);
    }
    Some(parts.join("/"))
}

/// Explain coverage for a staged report using one additional read-only Git query.
/// Pass the same incoming mode used to prepare the report. Includes no file names.
pub fn explain_staged(report: &Report, incoming: bool) -> Result<String, Error> {
    use std::fmt::Write as _;

    let scope = index::coverage()?;
    let attempted = report.files + report.skipped.len();
    if attempted < scope.documents || (!incoming && attempted != scope.documents) {
        return Err("the staged selection changed during the check".into());
    }
    let mut out = String::from("Git index only, repository-wide. Unstaged edits are excluded.\n");
    if scope.paths == 0 {
        out.push_str("No staged changes.\n");
        return Ok(out);
    }
    writeln!(
        out,
        "Staged paths: {}. Regular documents changed: {}. Removed regular files: {}.",
        scope.paths, scope.documents, scope.removed
    )?;
    if scope.non_regular > 0 {
        writeln!(
            out,
            "Symlinks or submodules excluded: {}.",
            scope.non_regular
        )?;
    }
    if scope.removed_documents > 0 {
        writeln!(
            out,
            "Removed documents: {}. Moves count as a deletion and an addition.",
            scope.removed_documents
        )?;
    }
    if scope.unmerged > 0 {
        out.push_str("Unmerged paths are excluded. Resolve conflicts before checking.\n");
    }
    if scope.documents == 0 {
        out.push_str("No added or modified regular Markdown, MDX or reST documents.\n");
    }
    if incoming {
        writeln!(
            out,
            "Unchanged Markdown pages selected for incoming links: {}.",
            attempted - scope.documents
        )?;
    } else if scope.removed > 0 || scope.markdown {
        out.push_str(
            "To check links from unchanged pages, run provenfix check --staged --incoming.\n",
        );
    }
    writeln!(
        out,
        "Documents read: {}. Skipped: {}.",
        report.files,
        report.skipped.len()
    )?;
    if !report.skipped.is_empty() {
        out.push_str("Coverage is incomplete. See SKIPPED in the report.\n");
    }
    Ok(out)
}

pub(crate) fn staged_texts(
    mut visit: impl FnMut(PathBuf, Result<String, String>),
) -> Result<(), Error> {
    let paths = index::changed_files(crate::quality::supported)?;
    if paths.is_empty() {
        return Ok(());
    }
    let index = index::Index::load()?;
    for path in paths {
        if !index.is_file(&path) {
            continue;
        }
        let text = index.read(&path);
        visit(path, text);
    }
    Ok(())
}

enum Tree<'a> {
    Disk(&'a Path),
    Index(Box<index::Index>),
}

impl Tree<'_> {
    fn root(&self) -> &Path {
        match self {
            Self::Disk(root) => root,
            Self::Index(_) => Path::new(""),
        }
    }

    fn place(&self, path: &Path) -> Place {
        match self {
            Self::Disk(root) => files::place(root, path),
            Self::Index(index) => index.place(path),
        }
    }

    /// Whether a missing path may be in a submodule that is not checked out.
    fn holds_no_text(&self, path: &Path) -> bool {
        match self {
            // Git leaves an empty folder for a submodule that is not checked out,
            // and never one of its own.
            Self::Disk(root) => {
                // From the root, because a link can have any number of folders,
                // and no symbolic link is followed: it could lead outside.
                let folders: Vec<_> = path.ancestors().skip(1).collect();
                let last = folders
                    .into_iter()
                    .rev()
                    .skip_while(|folder| !folder.starts_with(root))
                    .take_while(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
                    .last();
                last.is_some_and(|folder| {
                    folder
                        .read_dir()
                        .is_ok_and(|mut files| files.next().is_none())
                        && folder
                            .ancestors()
                            .take_while(|top| top.starts_with(root))
                            .map(|top| top.join(".gitmodules").symlink_metadata())
                            .any(|modules| modules.is_ok_and(|m| m.is_file()))
                })
            }
            Self::Index(_) => false, // Already settled by Index::place.
        }
    }

    /// Whether a `.gitignore` excludes the path.
    fn git_ignores(&self, path: &Path, is_folder: bool, kept: &mut files::KeptRules) -> bool {
        // Every folder costs a look at the rules, so a path that no real tree
        // has, with a very large number of folders, is not looked at.
        if path.components().nth(128).is_some() {
            return false;
        }
        match self {
            Self::Disk(root) => files::git_ignores(root, path, is_folder, kept),
            Self::Index(index) => index.git_ignores(path, is_folder),
        }
    }

    /// Whether a part of a name below `folder` is a symbolic link.
    fn is_linked(&self, folder: &Path, path: &Path) -> bool {
        match self {
            Self::Disk(_) => !follows_no_link(folder, path),
            Self::Index(index) => index.excludes(path),
        }
    }

    /// Whether a file below `folder` has exactly this name, without a link.
    fn has(&self, folder: &Path, path: &Path) -> bool {
        match self {
            // Some disks find a name in another case too.
            Self::Disk(_) => {
                follows_no_link(folder, path)
                    && path.is_file()
                    && path.canonicalize().is_ok_and(|real| real == path)
            }
            Self::Index(index) => index.is_file(path),
        }
    }

    fn is_file(&self, path: &Path) -> std::io::Result<bool> {
        match self {
            Self::Disk(_) => path.metadata().map(|data| data.is_file()),
            Self::Index(index) => Ok(index.is_file(path)),
        }
    }

    fn read(&self, path: &Path) -> Result<String, String> {
        match self {
            Self::Disk(_) => read(File::open(path).map_err(|e| format!("cannot read: {e}"))?),
            Self::Index(index) => index.read(path),
        }
    }
}

fn scan(
    tree: &Tree<'_>,
    paths: impl IntoIterator<Item = PathBuf>,
    allow: &[String],
    mut remote: Option<&mut Vec<(PathBuf, usize, Link)>>,
    incoming: Option<(&Tree<'_>, Vec<PathBuf>)>,
) -> Result<Report, Error> {
    let mut report = Report::default();
    let mut cache = Cache::default();
    let mut old_cache = Cache::default();
    let mut defined = HashSet::new();
    let root = tree.root();

    // Both groups define labels in the index. Only unchanged pages need a
    // comparison with HEAD, whose targets never contribute labels.
    let with_incoming = incoming.is_some();
    let direct = paths.into_iter().map(|path| (path, None));
    let incoming = incoming
        .into_iter()
        .flat_map(|(before, paths)| paths.into_iter().map(move |path| (path, Some(before))));
    for (path, baseline) in direct.chain(incoming) {
        let relative = path.strip_prefix(root)?.to_path_buf();
        let source = match tree.read(&path) {
            Ok(source) => source,
            Err(why) => {
                report.skipped.push((relative, why));
                continue;
            }
        };
        report.files += 1;
        let is_rst = has_extension(&path, &["rst"]);
        let links = if is_rst {
            extract::rst(&source)
        } else if has_extension(&path, &["mdx"]) {
            extract::mdx(&source)
        } else {
            defined.extend(labels(&source));
            extract::markdown(&source)
        };
        report.links += links.len();
        let mut line = 1;
        let mut counted = 0;
        let first_finding = report.findings.len();
        let page = OnceCell::new();
        // A page can have the same link many times.
        let mut checked = HashMap::new();
        for link in links {
            line += source[counted..link.range.start].matches('\n').count();
            counted = link.range.start;
            let written = &source[link.range.clone()];
            // An MDX comment was blanked, so `url` is not what is written.
            let comment = written.contains("{/*") && !link.url.contains("{/*");
            if allow.iter().any(|p| written.starts_with(p))
                || (!comment && is_placeholder(&link.url))
            {
                continue;
            }
            if is_web(&link.url) {
                if let Some(queue) = &mut remote {
                    if comment {
                        let why = "the address has a comment in it".to_owned();
                        let verdict = Verdict::Unverified(why);
                        push(&mut report, &relative, line, link, verdict, None);
                    } else {
                        queue.push((relative.clone(), line, link));
                    }
                }
            } else if link.url.starts_with("//") {
                if remote.is_some() {
                    let why = "the address has no scheme, such as https:".to_owned();
                    let verdict = Verdict::Unverified(why);
                    push(&mut report, &relative, line, link, verdict, None);
                }
            } else if is_local(&link.url) {
                let current = checked
                    .entry((link.url.clone(), link.editable))
                    .or_insert_with(|| local(tree, &path, &link.url, link.editable, &mut cache))
                    .clone();
                let unreadable = current.is_err();
                let verdict = current.unwrap_or_else(Verdict::Unverified);
                let mut verdict = in_place(path.strip_prefix(root)?, verdict, &link);
                if verdict == Verdict::Ok {
                    continue;
                }
                if let Some(old) = baseline {
                    match local(old, &path, &link.url, false, &mut old_cache) {
                        Ok(Verdict::Ok) => {}
                        Ok(_) => continue,
                        // Unreadable targets are listed as skipped unless Git fails only on the anchor read.
                        Err(_) if unreadable => continue,
                        Err(_) => {
                            verdict = Verdict::Unverified(
                                "the state before the commit could not be read".into(),
                            );
                        }
                    }
                }
                let doubt = matches!(verdict, Verdict::Fix { .. })
                    .then(|| page.get_or_init(|| Page::new(&source, is_rst)))
                    .and_then(|page| page.doubt_of_place(&source, &link, is_rst));
                push(&mut report, &relative, line, link, verdict, doubt);
            }
        }
        if remote.is_some()
            || report.findings[first_finding..]
                .iter()
                .any(|f| matches!(f.verdict, Verdict::Fix { .. }))
        {
            report.originals.insert(relative, source);
        }
    }
    // MyST finds a label in any page of the site, and GitHub in none.
    for finding in &mut report.findings {
        let label = finding.url.strip_prefix('#').unwrap_or(&finding.url);
        let label = label_key(&percent_decode_str(label).decode_utf8_lossy());
        if !defined.contains(&label) {
            continue;
        }
        let why = format!("but MyST finds the label `({label})=` of a page");
        // A page may not belong to the site. In incoming mode, a literal
        // label like (guide.md#intro)= must not hide a lost heading either.
        // Without that file, the whole text can only be a label.
        let anchor = finding.url.starts_with('#') || (with_incoming && finding.url.contains('#'));
        match &finding.verdict {
            Verdict::Broken(evidence) if !anchor || evidence == NO_FILE => {
                finding.verdict = Verdict::Unverified(format!("{evidence}, {why}"));
            }
            Verdict::Fix { new, evidence } => {
                finding.verdict =
                    Verdict::Broken(format!("{new} may be right ({evidence}), {why}"));
            }
            _ => {}
        }
    }

    Ok(report)
}

/// The evidence of a broken link to a file that does not exist.
const NO_FILE: &str = "file not found";

/// GitHub shows the text of a template in an issue or a pull request, so its
/// relative links do not start at its folder.
fn in_place(file: &Path, verdict: Verdict, link: &Link) -> Verdict {
    let why: &str = match &verdict {
        Verdict::Broken(why) => why,
        // The page may be another one, so its anchors say nothing.
        Verdict::Fix { .. } | Verdict::Uncertain(_) => "anchor not found",
        _ => return verdict,
    };
    if link.url.starts_with('#') || !is_template(file) {
        return verdict;
    }
    Verdict::Unverified(format!(
        "{why}, but GitHub shows this template at another address"
    ))
}

/// Whether GitHub takes the file for a template: `issue_template.md`, or any file
/// in a folder `ISSUE_TEMPLATE`, at the top, in `.github` or in `docs`.
fn is_template(file: &Path) -> bool {
    let names = ["issue_template", "pull_request_template"];
    let file = file
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let folders = [".github/", "docs/"].iter();
    let file = folders
        .filter_map(|f| file.strip_prefix(f))
        .next()
        .unwrap_or(&file);
    match file.split_once('/') {
        Some((folder, name)) => names.contains(&folder) && !name.contains('/'),
        None => file
            .split_once('.')
            .is_some_and(|(name, extension)| names.contains(&name) && !extension.contains('.')),
    }
}

fn finish(mut report: Report) -> Report {
    // Wait until all doubts have been resolved, including labels on other pages.
    for finding in &mut report.findings {
        if let Verdict::Fix { new, evidence } = &finding.verdict
            && let Some(why) = files::protection(&finding.file)
        {
            finding.verdict = refused(&finding.url, new, evidence, why);
        }
    }
    hold_shared_names(&mut report);
    report
        .findings
        .sort_by(|a, b| (&a.file, a.range.start).cmp(&(&b.file, b.range.start)));
    let fixed: BTreeSet<&PathBuf> = report
        .findings
        .iter()
        .filter(|f| matches!(f.verdict, Verdict::Fix { .. }))
        .map(|f| &f.file)
        .collect();
    report.originals.retain(|file, _| fixed.contains(file));
    report
}

/// A name in reST that gets two addresses breaks every link that uses it. So a link
/// with a name keeps its address when any link with the same address keeps it, or
/// unless the page gives the name an address in exactly the places to change. The
/// second rule sees what was never read as a link, such as an address over two lines.
fn hold_shared_names(report: &mut Report) {
    let originals = &report.originals;
    let names: Vec<Option<String>> = report
        .findings
        .iter()
        .map(|finding| {
            let fix = matches!(finding.verdict, Verdict::Fix { .. });
            (fix && has_extension(&finding.file, &["rst"]))
                .then(|| rst_name(originals.get(&finding.file)?, &finding.range))?
        })
        .collect();
    let mut kept = HashSet::new();
    let mut changed: HashMap<(PathBuf, String), usize> = HashMap::new();
    let mut given = HashMap::new();
    for (finding, name) in report.findings.iter().zip(&names) {
        if !matches!(finding.verdict, Verdict::Fix { .. }) {
            kept.insert((finding.file.clone(), finding.url.clone()));
        }
        if let Some(name) = name {
            *changed
                .entry((finding.file.clone(), name.clone()))
                .or_default() += 1;
            given
                .entry(finding.file.clone())
                .or_insert_with(|| rst_names(&originals[&finding.file]));
        }
    }
    for (finding, name) in report.findings.iter_mut().zip(names) {
        if let Verdict::Fix { new, evidence } = &finding.verdict
            && let Some(name) = name
        {
            let places = given[&finding.file].as_ref().map(|names| names.get(&name));
            let changed = changed.get(&(finding.file.clone(), name));
            let why = if kept.contains(&(finding.file.clone(), finding.url.clone())) {
                "another link with this address stays as it is"
            } else if places == Some(changed) {
                continue;
            } else if places.flatten() > changed {
                "another link with this name stays as it is"
            } else {
                "the name of a link in this file cannot be read with certainty"
            };
            finding.verdict =
                Verdict::Uncertain(format!("{new} may be right ({evidence}), but {why}"));
        }
    }
}

/// The name that `` `name <address>`_ `` or `.. _name: address` gives to its address
/// at `range`. `` `text <address>`__ `` gives none.
fn rst_name(source: &str, range: &std::ops::Range<usize>) -> Option<String> {
    let (before, after) = (source.get(..range.start)?, source.get(range.end..)?);
    if after.starts_with(">`_") {
        let text = before.strip_suffix('<')?.rsplit('`').next()?;
        return (!after.starts_with(">`__")).then(|| rst_key(text));
    }
    let line = before.rsplit('\n').next().unwrap_or_default();
    // A byte order mark is not white space.
    let line = line.trim_start_matches('\u{feff}').trim_start();
    let text = line.strip_prefix(".. _")?.trim_end().strip_suffix(':')?;
    // `.. __: address` has no name.
    (text != "_").then(|| rst_key(text))
}

/// How often a page gives each name an address, in any spelling that can be one.
/// `None` if one of these names cannot be read with certainty.
fn rst_names(source: &str) -> Option<HashMap<String, usize>> {
    // In a simple table the next line can be another row, so its end counts as a side.
    let border = |line: &str| {
        line.trim().contains(char::is_whitespace)
            && line.chars().all(|c| c == '=' || c.is_whitespace())
    };
    let end = if source.lines().any(border) {
        " | "
    } else {
        " "
    };
    let text = source.replace('\n', end);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut add = |name: &str| {
        // An escape, the mark of an address or of a name, or the side of a table cell.
        if name.contains(['\\', '<', '`', '|']) {
            return None;
        }
        *names.entry(rst_key(name)).or_default() += 1;
        Some(())
    };
    let parts: Vec<_> = text.split('`').collect();
    for pair in parts.windows(2) {
        if pair[0].ends_with('>') && pair[1].starts_with('_') && !pair[1].starts_with("__") {
            // The name may start in another cell than the one where its address ends.
            if pair[0].contains('|') {
                return None;
            }
            add(pair[0].rsplit_once('<')?.0)?;
        }
    }
    for part in text.split(".. _").skip(1) {
        // Between backquotes a name can have a colon.
        let target = match part.strip_prefix('`') {
            Some(quoted) => quoted.split_once("`: "),
            None => part.split_once(": "),
        };
        if let Some((name, _)) = target {
            // A colon after a space does not end a name.
            if name.ends_with(' ') {
                return None;
            }
            add(name)?;
        }
    }
    Some(names)
}

/// reST ignores case and the kind of white space in a name. Marks may surround it.
fn rst_key(text: &str) -> String {
    let words: Vec<_> = text.trim_matches('`').split_whitespace().collect();
    words.join(" ").to_lowercase()
}

fn refused(url: &str, new: &str, evidence: &str, reason: &str) -> Verdict {
    let why = format!("should be {new} ({evidence}), but {reason}; edit by hand");
    // An old web address still redirects; a missing anchor is broken.
    if is_web(url) {
        Verdict::Notice(why)
    } else {
        Verdict::Broken(why)
    }
}

/// Adds a finding. `doubt` is why its place may not be text of the document, and
/// takes away a repair, but never the finding.
fn push(
    report: &mut Report,
    file: &Path,
    line: usize,
    link: Link,
    verdict: Verdict,
    doubt: Option<&'static str>,
) {
    let verdict = match verdict {
        Verdict::Broken(why) | Verdict::Fix { evidence: why, .. } if link.unseen => {
            Verdict::Unverified(format!(
                "{why}, but readers may see no link here: it is in a `highlight` block, a \
                 statement of MDX, a formula or the description of an image"
            ))
        }
        Verdict::Fix { new, evidence } if !link.editable => {
            refused(&link.url, &new, &evidence, "cannot be edited safely")
        }
        Verdict::Fix { new, evidence } => match doubt {
            Some(why) => Verdict::Uncertain(format!("{new} may be right ({evidence}), but {why}")),
            None => Verdict::Fix { new, evidence },
        },
        other => other,
    };
    report.findings.push(Finding {
        file: file.to_path_buf(),
        line,
        range: link.range,
        url: link.url,
        verdict,
    });
}

#[test]
fn a_raw_rst_attribute_across_blocks_keeps_its_finding_without_an_edit() {
    let source = ".. raw:: html\n\n   <a href=\"https://docs.acme.org/old\n\n   \">guide</a>\n";
    let link = extract::rst(source).pop().unwrap();
    let doubt = Page::new(source, true).doubt_of_place(source, &link, true);
    assert!(doubt.is_some());
    let verdict = Verdict::Fix {
        new: "https://docs.acme.org/old/".to_owned(),
        evidence: "301 to /old/ then 200".to_owned(),
    };
    let mut report = Report::default();
    let file = Path::new("a.rst");
    report.originals.insert(file.to_owned(), source.to_owned());
    push(&mut report, file, 3, link, verdict, doubt);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(
        report.findings[0].url.trim_end(),
        "https://docs.acme.org/old"
    );
    assert!(matches!(report.findings[0].verdict, Verdict::Notice(_)));
    assert_eq!(crate::fix::changes(&report)[0].after, source);
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| wanted.iter().any(|w| e.eq_ignore_ascii_case(w)))
}

const MARKDOWN: [&str; 3] = ["md", "mdx", "markdown"];

fn is_document(path: &Path) -> bool {
    has_extension(path, &MARKDOWN) || has_extension(path, &["rst"])
}

pub(crate) fn read(file: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read: {e}"))?;
    if bytes.len() as u64 > MAX_DOCUMENT {
        return Err("larger than 2 MiB".into());
    }
    String::from_utf8(bytes).map_err(|_| "not valid UTF-8".into())
}

/// A web address that stands for another one: it has braces or angle brackets,
/// as in `https://a.b/{user}`, or a name reserved for examples (RFC 2606, RFC
/// 6761). It may not parse, as in `http://localhost:PORT/`.
fn is_placeholder(url: &str) -> bool {
    if url.starts_with("//") {
        return is_placeholder(&format!("https:{url}"));
    }
    if !is_web(url) {
        return false;
    }
    let encoded = url.to_ascii_lowercase();
    // A query may hold data in braces, as in the links of some dashboards.
    let path = encoded.split('?').next().unwrap_or_default();
    if url.contains(['{', '}', '<', '>']) || ["%7b", "%7d"].iter().any(|b| path.contains(b)) {
        return true;
    }
    let host = match Url::parse(url) {
        Ok(url) => {
            let mut parts = url.path().split('/').peekable();
            while let Some(part) = parts.next() {
                if (part == "VERSION" && parts.peek().is_some())
                    || part.starts_with("YOUR_")
                    || part.starts_with("YOUR-")
                {
                    return true;
                }
            }
            url.host_str().unwrap_or_default().to_owned()
        }
        Err(_) => {
            let rest = encoded.split_once("://").map_or("", |(_, rest)| rest);
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let name = authority.rsplit('@').next().unwrap_or_default();
            name.split(':').next().unwrap_or_default().to_owned()
        }
    };
    let host = host.trim_end_matches('.');
    [
        "localhost",
        "test",
        "example",
        "invalid",
        "example.com",
        "example.net",
        "example.org",
    ]
    .iter()
    .any(|name| {
        host.strip_suffix(name)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    })
}

/// What was read for earlier links.
#[derive(Default)]
pub(crate) struct Cache {
    anchors: HashMap<PathBuf, Option<Anchors>>,
    sites: HashMap<PathBuf, Site>,
    /// The rules on disk; `Index` keeps its own.
    rules: files::KeptRules,
}

impl Cache {
    fn site(&mut self, tree: &Tree<'_>, file: &Path) -> &Site {
        let folder = file.parent().unwrap_or(tree.root());
        self.sites
            .entry(folder.to_owned())
            .or_insert_with(|| generator(tree, file))
    }
}

/// Whether the documents, as they are now, still give this repair to a local
/// link of `file`. Web addresses are not requested again.
pub(crate) fn still_proven(
    root: &Path,
    file: &Path,
    url: &str,
    new: &str,
    cache: &mut Cache,
) -> bool {
    is_web(url)
        || matches!(local(&Tree::Disk(root), file, url, true, cache), Ok(Verdict::Fix { new: now, .. }) if now == new)
}

fn is_web(url: &str) -> bool {
    let starts = |p: &str| {
        url.get(..p.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(p))
    };
    starts("http://") || starts("https://")
}

/// A relative reference: no scheme and not protocol-relative.
fn is_local(url: &str) -> bool {
    let head = url.split(['/', '?', '#']).next().unwrap_or_default();
    !url.starts_with("//") && !head.contains(':') && !url.contains(['{', '}', '<', '>'])
}

/// Joins without touching the file system; `None` when it ends up outside `root`.
fn join_inside(root: &Path, base: &Path, relative: &str) -> Option<PathBuf> {
    // Below the root, because Windows reads a whole `\\?\` path again for each part added.
    let mut out = base.strip_prefix(root).ok()?.to_path_buf();
    for part in Path::new(relative).components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    // Joining an empty path would add a separator at the end.
    Some(if out.as_os_str().is_empty() {
        root.to_owned()
    } else {
        root.join(out)
    })
    // On Windows a drive name inside the link replaces everything before it.
    .filter(|joined| joined.starts_with(root))
}

/// What the settings of the site that holds a page say.
#[derive(Default)]
struct Site {
    /// A site generator builds it.
    found: bool,
    /// A MkDocs configuration applies to the page.
    mkdocs: bool,
    /// The generator has its own rules for anchors.
    other: bool,
    /// The settings change the anchors.
    custom: bool,
    sphinx: bool,
    /// It may be Hexo.
    hexo: bool,
}

/// The settings are looked for from the page up to the top of the repository, at
/// least one folder above the root, and only searched for a word.
fn generator(tree: &Tree<'_>, file: &Path) -> Site {
    // This one has the anchors of GitHub, unless its settings change them.
    const DOCUSAURUS: [&str; 10] = [
        "astro.config.js",
        "astro.config.mjs",
        "astro.config.cjs",
        "astro.config.ts",
        "astro.config.mts",
        "astro.config.cts",
        "docusaurus.config.js",
        "docusaurus.config.ts",
        "docusaurus.config.mjs",
        "docusaurus.config.cjs",
    ];
    const CONFIG: [&str; 39] = [
        ".eleventy.js",
        "eleventy.config.js",
        "eleventy.config.mjs",
        "eleventy.config.cjs",
        "zola.toml",
        "vuepress.config.js",
        "vuepress.config.mjs",
        "vuepress.config.ts",
        ".vuepress/config.yml",
        ".vuepress/config.yaml",
        ".vuepress/config.toml",
        ".vitepress/config/index.js",
        ".vitepress/config/index.mjs",
        ".vitepress/config/index.ts",
        ".vitepress/config/index.mts",
        ".vuepress/config.js",
        ".vuepress/config.mjs",
        ".vuepress/config.ts",
        "hugo.json",
        "config.toml",
        "config.yaml",
        "config/_default/hugo.toml",
        "config/_default/hugo.yaml",
        "config/_default/config.toml",
        "config/_default/config.yaml",
        "mkdocs.yml",
        "mkdocs.yaml",
        "_config.yml",
        "_config.yaml",
        "book.toml",
        "conf.py",
        "hugo.toml",
        "hugo.yaml",
        "antora.yml",
        "_quarto.yml",
        ".vitepress/config.js",
        ".vitepress/config.mjs",
        ".vitepress/config.ts",
        ".vitepress/config.mts",
    ];
    let mut site = Site::default();
    let mut has = |folder: &Path| {
        for name in DOCUSAURUS.iter().chain(&CONFIG) {
            // A symbolic link could lead outside the root, so none is followed,
            // and settings that are not read may say anything.
            let path = folder.join(name);
            let mkdocs = matches!(*name, "mkdocs.yml" | "mkdocs.yaml");
            if tree.is_linked(folder, &path) {
                site.custom = true;
                site.mkdocs |= mkdocs;
                continue;
            }
            if tree.has(folder, &path) {
                site.found = true;
                site.mkdocs |= mkdocs;
                site.other |= CONFIG.contains(name);
                site.sphinx |= *name == "conf.py";
                // Jekyll has a file with the same name. These are its keys only.
                site.hexo |= name.starts_with("_config.")
                    && !tree.read(&path).is_ok_and(|text| {
                        const JEKYLL: [&str; 7] = [
                            "remote_theme:",
                            "kramdown:",
                            "baseurl:",
                            "collections:",
                            "theme: jekyll-",
                            "theme: minima",
                            "theme: just-the-docs",
                        ];
                        text.lines()
                            .any(|line| JEKYLL.iter().any(|key| line.starts_with(key)))
                    });
                // Settings that cannot be read may say anything.
                site.custom |= tree.read(&path).map_or(true, |text| {
                    text.lines().any(|line| {
                        // The search of a theme has a pattern in brackets.
                        let pattern = |(_, value): (&str, &str)| {
                            value
                                .trim_start_matches(['"', '\'', ':', '=', ' '])
                                .starts_with('[')
                        };
                        [
                            "slugify",
                            "slug_func",
                            "maintainCase",
                            "auto_id",
                            "autoHeadingID",
                        ]
                            .iter()
                            .any(|word| line.contains(word))
                            // The other settings are in a file that is not read.
                            || line.starts_with("INHERIT")
                            || line.split_once("separator").is_some_and(|parts| !pattern(parts))
                    })
                });
            }
        }
    };
    // The configuration is often next to the scanned folder, as in `docs`.
    for folder in file.ancestors().skip(1) {
        if !folder.starts_with(tree.root()) {
            break;
        }
        has(folder);
    }
    if matches!(tree, Tree::Disk(_)) {
        // Up to the top of the repository, if there is one.
        let count = files::top(tree.root()).unwrap_or(0).max(1);
        for folder in tree.root().ancestors().skip(1).take(count) {
            has(folder);
        }
    }
    site
}

const INDEX_NAMES: [&str; 3] = ["index", "_index", "README"];

// The same words for everything outside, so that they say nothing of it.
const OUTSIDE_LINK: &str = "a symbolic link leads out of the scanned folder, so it was not checked";

fn is_index(stem: &OsStr) -> bool {
    INDEX_NAMES
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(OsStr::new(name)))
}

/// Why the address of a page on a site may still work. Many
/// generators show `a.md` at `/a/`, so that `../b/` in it is `b.md`.
fn page_of_address(tree: &Tree<'_>, file: &Path, path: &str, cache: &mut Cache) -> Option<Verdict> {
    if !cache.site(tree, file).found {
        return None;
    }
    let address = if is_index(file.file_stem()?) {
        file.parent()?.to_owned()
    } else {
        file.with_extension("")
    };
    let target = join_inside(tree.root(), &address, path)?;
    let mut pages = Vec::new();
    for extension in MARKDOWN {
        let mut page = target.clone().into_os_string();
        page.push(format!(".{extension}"));
        pages.push(page.into());
        for index in INDEX_NAMES {
            pages.push(target.join(format!("{index}.{extension}")));
        }
    }
    // A page we can name inside is better evidence than a link we cannot follow.
    let mut fallback = None;
    for page in pages {
        match tree.place(&page) {
            Place::Outside => fallback = Some(OUTSIDE_LINK),
            Place::Unknown(why) if matches!(tree, Tree::Index(_)) => fallback = Some(why),
            Place::Unknown(why) => return Some(Verdict::Unverified(why.into())),
            // On case-insensitive disks a symlink may match different capitalization.
            Place::At(real) if real == page || tree.is_linked(tree.root(), &page) => {
                let why = match tree.is_file(&real) {
                    Ok(true) => {
                        let name = page.strip_prefix(tree.root()).unwrap_or(&page);
                        format!(
                            "file not found, but it may be the address of {} on the site",
                            name.display()
                        )
                    }
                    Ok(false) => continue,
                    Err(_) => "cannot tell whether the target is a file".into(),
                };
                return Some(Verdict::Unverified(why));
            }
            Place::At(_) | Place::Missing => {}
        }
    }
    fallback.map(|why| Verdict::Unverified(why.into()))
}

/// Site generators let links omit the extension or name the output.
fn page_candidates(target: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![target.to_owned()];
    for extension in MARKDOWN {
        let mut appended = target.as_os_str().to_owned();
        appended.push(format!(".{extension}"));
        candidates.push(appended.into());
        if has_extension(target, &["html"]) {
            candidates.push(target.with_extension(extension));
        }
    }
    candidates
}

/// From /x/a/, ../b can open /x/b even when the file lookup found /b.md.
/// This does not depend on finding the generator's settings.
fn ambiguous_address(tree: &Tree<'_>, file: &Path, path: &str, found: &[PathBuf]) -> bool {
    if path.split(std::path::is_separator).any(|part| part == "..") {
        return true;
    }
    let root = tree.root();
    let folder = file.parent().unwrap_or(root);
    let stem = file.file_stem().unwrap_or_default();
    let check = |base: &Path| {
        join_inside(root, base, path).is_none_or(|target| another_source(tree, target, found))
    };
    // /x/a and /x/ both start in x. /x/a/ starts in x/a, and /x one level up.
    // README and _index can also be ordinary pages.
    check(folder)
        || (stem != "index" && check(&file.with_extension("")))
        || (folder != root && is_index(stem) && folder.parent().is_some_and(check))
}

fn another_source(tree: &Tree<'_>, mut target: PathBuf, found: &[PathBuf]) -> bool {
    // Strip the output name after joining: even a lone index.html names
    // a folder, in that case the one showing the page with the link.
    if has_extension(&target, &["html"]) {
        target.set_extension("");
    }
    if target
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(OsStr::new("index")))
    {
        target.pop();
    }
    // Compare resolved paths just as local does, even through a symlink.
    let other = |page: &Path| !matches!(tree.place(page), Place::At(real) if found.contains(&real));
    // Both b.html and b/index.html can name b.* or an index in b/.
    // A directory holding a known index is not itself another source.
    let mut known_index = false;
    if any_name(tree, &target, |entry| {
        let index = INDEX_NAMES.iter().any(|i| same_name(entry, OsStr::new(i)));
        known_index |= index;
        index && other(&target.join(entry))
    }) {
        return true;
    }
    let Ok(relative) = target.strip_prefix(tree.root()) else {
        return true;
    };
    let mut parts = relative.iter();
    let Some(name) = parts.next_back() else {
        return false; // At the root only the indexes can match.
    };
    // A site may lowercase every component. Follow a unique spelling and
    // stop if two directories would have the same address.
    let mut folder = tree.root().to_owned();
    for part in parts {
        let mut spelling = None;
        if any_name(tree, &folder, |entry| {
            entry.eq_ignore_ascii_case(part) && spelling.replace(entry.to_owned()).is_some()
        }) {
            return true;
        }
        let Some(actual) = spelling else {
            return false;
        };
        folder.push(actual);
    }
    any_name(tree, &folder, |entry| {
        same_name(entry, name) && !(known_index && entry == name) && other(&folder.join(entry))
    })
}

// Even extensions we cannot read count. Keep dots in names such as v1.2.
fn same_name(entry: &OsStr, name: &OsStr) -> bool {
    let bytes = entry.as_encoded_bytes();
    let name = name.as_encoded_bytes();
    bytes
        .get(..name.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
        && matches!(bytes.get(name.len()), None | Some(b'.'))
}

fn any_name(tree: &Tree<'_>, folder: &Path, mut matches: impl FnMut(&OsStr) -> bool) -> bool {
    let folder = match tree.place(folder) {
        Place::Missing => return false,
        Place::Unknown(_) | Place::Outside => return true,
        Place::At(real) if matches!(tree.is_file(&real), Ok(true)) => return false,
        Place::At(real) => real,
    };
    match tree {
        Tree::Disk(_) => {
            let Ok(mut entries) = folder.read_dir() else {
                return true;
            };
            entries.any(|entry| match entry {
                Ok(entry) => matches(&entry.file_name()),
                Err(_) => true,
            })
        }
        Tree::Index(index) => index.names(&folder).any(matches),
    }
}

/// Whether other pages may include the file, by its name or that of a folder.
fn is_part(file: &Path) -> bool {
    const FOLDERS: [&str; 4] = ["includes", "partials", "snippets", "reusables"];
    let name = |part: &std::ffi::OsStr| part.to_string_lossy().to_ascii_lowercase();
    file.file_name().is_some_and(|n| name(n).starts_with('_'))
        || file.parent().is_some_and(|folders| {
            folders
                .iter()
                .any(|f| FOLDERS.contains(&name(f).trim_start_matches('_')))
        })
}

/// Only a failed target read is an error. A known limitation (such as a
/// symlink in the index) is a verdict even when it leaves the link unverified.
fn local(
    tree: &Tree<'_>,
    file: &Path,
    url: &str,
    editable: bool,
    cache: &mut Cache,
) -> Result<Verdict, String> {
    let root = tree.root();
    let (before, fragment) = match url.split_once('#') {
        Some((before, fragment)) => (before, Some(fragment)),
        None => (url, None),
    };
    let path = before.split('?').next().unwrap_or_default();
    let Ok(path) = percent_decode_str(path).decode_utf8() else {
        return Ok(Verdict::Unverified(
            "the decoded file name is not valid UTF-8".into(),
        ));
    };
    let rooted = path.starts_with('/');
    let target = if path.is_empty() {
        file.to_path_buf()
    } else {
        let base = if rooted {
            root
        } else {
            file.parent().unwrap_or(root)
        };
        match join_inside(root, base, path.trim_start_matches('/')) {
            Some(target) => target,
            // Outside the root nothing is looked at; it may be a sibling book
            // that only resolves on the published site.
            None => {
                return Ok(Verdict::Unverified(
                    "the link leaves the scanned root, so it was not checked".into(),
                ));
            }
        }
    };

    // Joining the path loses a trailing directory marker, even on b.md/.
    let last = path.rsplit(std::path::is_separator).next();
    let directory = !path.is_empty() && matches!(last, Some("" | "." | ".."));
    let candidates = page_candidates(&target);
    // An exact file name leaves no doubt.
    let mut found: Vec<PathBuf> = Vec::new();
    let mut inferred = false;
    for candidate in &candidates {
        match tree.place(candidate) {
            Place::At(real) if !found.contains(&real) => found.push(real),
            Place::At(_) | Place::Missing => continue,
            Place::Unknown(why) => return Ok(Verdict::Unverified(why.into())),
            Place::Outside => return Ok(Verdict::Unverified(OUTSIDE_LINK.into())),
        }
        if candidate == &target {
            break;
        }
        inferred = true;
    }
    let Some(real) = found.first().cloned() else {
        return Ok(if rooted {
            // Usually a route of the published site, which cannot be known.
            Verdict::Ok
        } else if ["@site/", "@/", "~/", "~@/"]
            .iter()
            .any(|alias| path.starts_with(alias))
        {
            // Docusaurus, and others, start such a path at the folder of the site.
            Verdict::Unverified(
                "file not found, but the path may start at the folder of the site".into(),
            )
        } else if candidates.iter().any(|path| tree.holds_no_text(path)) {
            Verdict::Unverified("a symbolic link or a submodule that is not checked out".into())
        } else if tree.git_ignores(&target, directory, &mut cache.rules) {
            Verdict::Unverified(
                "file not found, but .gitignore excludes it, so a build may make it".into(),
            )
        } else if has_extension(&target, &["html"]) {
            Verdict::Unverified(
                "not in the tree; it may be generated when the site is built".into(),
            )
        } else {
            page_of_address(tree, file, &path, cache)
                .unwrap_or_else(|| Verdict::Broken(NO_FILE.into()))
        });
    };
    let Some(fragment) = fragment else {
        return Ok(Verdict::Ok);
    };
    match tree.is_file(&real) {
        Ok(true) if has_extension(&real, &MARKDOWN) => {}
        Ok(_) => return Ok(Verdict::Ok),
        Err(_) => return Err("cannot tell whether the target is a file".into()),
    }
    let Ok(wanted) = percent_decode_str(fragment).decode_utf8() else {
        return Ok(Verdict::Unverified(
            "the decoded fragment is not valid UTF-8".into(),
        ));
    };
    if wanted.starts_with(['/', '!']) {
        return Ok(Verdict::Unverified(format!(
            "#{wanted} may be a route of a page that runs as an application"
        )));
    }
    let mkdocs = !path.is_empty() && (target != real || directory) && cache.site(tree, file).mkdocs;
    let anchors = cache.anchors.entry(real.clone()).or_insert_with(|| {
        let source = tree.read(&real).ok()?;
        let mut anchors = if has_extension(&real, &["mdx"]) {
            Anchors::of_mdx(&source)
        } else {
            Anchors::of(&source)
        };
        let site = generator(tree, &real);
        anchors.other_generator = site.other;
        anchors.custom = site.custom;
        anchors.sphinx = site.sphinx;
        anchors.hexo = site.hexo;
        Some(anchors)
    });
    if anchors.as_ref().is_some_and(|a| a.contains(&wanted)) {
        return Ok(Verdict::Ok);
    }
    let name = |real: &Path| {
        let name = real.strip_prefix(root).unwrap_or(real);
        name.to_string_lossy().into_owned()
    };
    let site_address =
        !rooted && (directory || (inferred && ambiguous_address(tree, file, &path, &found)));
    if mkdocs || site_address {
        let site = if mkdocs { "with MkDocs" } else { "on the site" };
        let why = format!(
            "{site} this link may open a page other than {}",
            name(&real)
        );
        return match anchors {
            Some(_) => Ok(Verdict::Unverified(why)),
            None => Err(why),
        };
    }
    let Some(anchors) = anchors else {
        return Err("the target file cannot be read".into());
    };
    // GitHub starts at the root of the repository, a site at its own root.
    let elsewhere = rooted && matches!(tree, Tree::Disk(_)) && !is_repository(root);
    if let [first, second, ..] = &found[..] {
        let why = format!(
            "no anchor #{wanted} in {}, and {} can also be the target",
            name(first),
            name(second)
        );
        // Broken only if the link is broken in all of them.
        let own = format!("#{fragment}");
        if elsewhere {
            return Ok(Verdict::Unverified(why));
        }
        for page in &found {
            match local(tree, page, &own, false, cache) {
                Ok(Verdict::Broken(_)) => {}
                // The target of a repair may be in another folder.
                Ok(Verdict::Fix { .. }) if !rooted => {}
                Ok(_) => return Ok(Verdict::Unverified(why)),
                Err(_) => return Err(why),
            }
        }
        return Ok(Verdict::Broken(why));
    }
    let name = name(&real);
    if anchors.partial {
        return Ok(Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, but it includes another document"
        )));
    }
    if anchors.components {
        return Ok(Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, but it uses an imported component, which may show \
             more headings"
        )));
    }
    // The page that includes such a part may have the anchor.
    let part = is_part(real.strip_prefix(root).unwrap_or(&real));
    if part && path.is_empty() {
        return Ok(Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, which is a part of other pages"
        )));
    }
    if elsewhere {
        return Ok(Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, but the path may start at another folder"
        )));
    }
    if anchors.may_contain(&wanted) {
        return Ok(Verdict::Unverified(format!(
            "#{wanted} is only in a part of {name} that may not be shown, such as a comment"
        )));
    }
    Ok(match anchors.candidate(&wanted) {
        Some(anchor)
            if anchor
                .chars()
                .all(|c| c.is_alphanumeric() || "-_.".contains(c)) =>
        {
            // Hugo names the page of a section `_index.md`.
            let index = real
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("_index."));
            let part = part && !index;
            if anchors.page.get().is_none()
                && let Ok(source) = tree.read(&real)
            {
                anchors.page.get_or_init(|| Page::new(&source, false));
            }
            // The link itself may work, so this holds without an edit too.
            let works = if rooted {
                Some("the path may start at another folder")
            } else if part {
                Some("other pages may include that one")
            } else if anchors.sphinx && path.is_empty() {
                Some("Sphinx finds the targets of all pages")
            } else if anchors.hexo {
                Some("Hexo may build the site, and it keeps upper case")
            } else {
                None
            };
            // Without an edit there is no repair to refuse.
            let doubt = works.or_else(|| match anchors.page.get() {
                _ if !editable => None,
                Some(page) => page.doubt_of_anchor(&wanted, anchor),
                None => Some("the target file cannot be read"),
            });
            if let Some(why) = doubt {
                return Ok(Verdict::Uncertain(format!(
                    "no anchor #{wanted} in {name}; #{anchor} may be right, but {why}"
                )));
            }
            Verdict::Fix {
                new: format!("{before}#{anchor}"),
                evidence: format!(
                    "{name} has no anchor #{wanted}; #{anchor} is the only anchor with the same \
                     letters and digits"
                ),
            }
        }
        _ => match anchors.doubt(&wanted) {
            Some(why) => Verdict::Unverified(format!("no anchor #{wanted} in {name}, but {why}")),
            None => Verdict::Broken(format!("no anchor #{wanted} in {name}")),
        },
    })
}
