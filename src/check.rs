//! Walks a tree, checks every link and collects the findings.

use crate::anchors::Anchors;
use crate::extract::{self, Link};
use crate::net::{Net, Options};
use crate::{Error, Finding, Report, Verdict, prove};
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinSet;

mod index;

const MAX_DOCUMENT: u64 = 2 * 1024 * 1024;

/// Checks every document below `root`. Nothing outside `root` is read, apart
/// from ignore files of an enclosing repository, and nothing is written.
pub async fn run(root: &Path, options: Options) -> Result<Report, Error> {
    let root = root.canonicalize()?;
    if !root.is_dir() {
        return Err("the root must be a directory".into());
    }
    let mut remote = Vec::new();
    let mut report = scan(
        &Tree::Disk(&root),
        documents(&root)?,
        &options.allow,
        Some(&mut remote),
        None,
    )?;
    let urls: BTreeSet<&str> = remote.iter().map(|(_, _, l)| l.url.as_str()).collect();
    report.external = urls.len();
    let net = Arc::new(Net::new(options)?);
    let mut tasks = JoinSet::new();
    for url in urls {
        let (net, url) = (net.clone(), url.to_owned());
        tasks.spawn(async move {
            let verdict = prove::external(&net, &url).await;
            (url, verdict)
        });
    }
    let mut verdicts = BTreeMap::new();
    while let Some(done) = tasks.join_next().await {
        let (url, verdict) = done?;
        verdicts.insert(url, verdict);
    }
    let news: Vec<_> = remote
        .iter()
        .map(|(_, _, link)| match verdicts.get(&link.url) {
            Some(Verdict::Fix { new, evidence }) => Some((new.as_str(), evidence.as_str())),
            _ => None,
        })
        .collect();
    let left: Vec<_> = (0..remote.len())
        .map(|i| left_as_written(&remote, &news, i, &report))
        .collect();
    for ((file, line, link), left) in remote.into_iter().zip(left) {
        match left.as_ref().or(verdicts.get(&link.url)) {
            Some(Verdict::Ok) | None => {}
            Some(verdict) => push(&mut report, &file, line, link, verdict.clone()),
        }
    }

    Ok(finish(report))
}

/// Why a proven repair would still harm the text: letters that people can read
/// get lost, or the text tells about the move and would name one address twice.
/// `news` holds the new address and the evidence for each link of `remote`.
fn left_as_written(
    remote: &[(PathBuf, usize, Link)],
    news: &[Option<(&str, &str)>],
    at: usize,
    report: &Report,
) -> Option<Verdict> {
    let (file, _, link) = &remote[at];
    let (new, evidence) = news[at]?;
    let source = report.originals.get(file)?;
    let near = lines_around(source, &link.range);
    let named = || {
        source[near.clone()].match_indices(new).any(|(n, _)| {
            let start = near.start + n;
            !link.range.contains(&start) && ends_address(&source[start + new.len()..])
        })
    };
    let twin = || {
        let beside = |&i: &usize| remote[i].0 == *file && near.contains(&remote[i].2.range.start);
        let before = (0..at).rev().take_while(beside);
        let after = (at + 1..remote.len()).take_while(beside);
        before
            .chain(after)
            .any(|i| news[i].is_some_and(|(n, _)| n == new) && remote[i].2.url != link.url)
    };
    let why = if !link.url.is_ascii() && new.is_ascii() {
        "its letters would be encoded"
    } else if named() || twin() {
        "the text beside it would name one address twice"
    } else {
        return None;
    };
    Some(if evidence.ends_with(prove::OLD_IS_GONE) {
        Verdict::Broken(format!(
            "should be {new} ({evidence}), not rewritten: {why}; edit by hand"
        ))
    } else {
        Verdict::Notice(format!("moved to {new}, not rewritten: {why}"))
    })
}

/// The lines of `range` and up to two on each side, in the same paragraph.
/// shortcut: 4 KiB on each side, so that one huge line stays fast. Look further
/// if real pages tell about a move from more than that away.
fn lines_around(source: &str, range: &Range<usize>) -> Range<usize> {
    const REACH: usize = 4096;
    let text = |line: &&str| !line.trim().trim_start_matches(['>', ' ']).is_empty();
    let before =
        &source[source.floor_char_boundary(range.start.saturating_sub(REACH))..range.start];
    let after = &source[range.end..source.ceil_char_boundary(range.end + REACH)];
    let (above, start) = before.split_at(before.rfind('\n').map_or(0, |n| n + 1));
    let (end, below) = after.split_at(after.find('\n').map_or(after.len(), |n| n + 1));
    let above = above.split_inclusive('\n').rev().take(2).take_while(text);
    let below = below.split_inclusive('\n').take(2).take_while(text);
    range.start - start.len() - above.map(str::len).sum::<usize>()
        ..range.end + end.len() + below.map(str::len).sum::<usize>()
}

/// Whether an address ends here, apart from the signs of the sentence.
fn ends_address(rest: &str) -> bool {
    let next = rest.trim_start_matches(['.', ',', ':', ';', '!', '*', '_']);
    !next.starts_with(|c: char| c.is_alphanumeric() || "/-~%?#&=+@$".contains(c))
}

/// Check local links in staged documents against the current Git index.
/// Never read working-tree files, contact linked servers or apply edits.
pub fn check_staged(allow: &[String]) -> Result<Report, Error> {
    let paths = index::changed_files(is_document)?;
    if paths.is_empty() {
        return Ok(Report::default());
    }
    let tree = Tree::Index(index::Index::load()?);
    let paths = paths.into_iter().filter(|p| tree.is_file(p));
    Ok(finish(scan(&tree, paths, allow, None, None)?))
}

/// Check staged documents and newly broken local links from unchanged Markdown.
/// Only links that resolved in HEAD qualify as incoming regressions. Neither
/// snapshot consults the working copy, including for target anchors.
pub fn check_staged_incoming(allow: &[String]) -> Result<Report, Error> {
    let current = index::Index::load()?;
    let previous = index::Index::head()?;
    let (changed, unchanged) = current.documents(&previous);
    let tree = Tree::Index(current);
    let mut report = scan(&tree, changed, allow, None, None)?;
    if !unchanged.is_empty() {
        let before = Tree::Index(previous);
        let extra = scan(&tree, unchanged, allow, None, Some(&before))?;
        report.files += extra.files;
        report.links += extra.links;
        report.skipped.extend(extra.skipped);
        report.findings.extend(extra.findings);
        report.originals.extend(extra.originals);
    }
    Ok(finish(report))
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
    Index(index::Index),
}

impl Tree<'_> {
    fn root(&self) -> &Path {
        match self {
            Self::Disk(root) => root,
            Self::Index(_) => Path::new(""),
        }
    }

    fn resolve(&self, path: &Path) -> Option<PathBuf> {
        match self {
            Self::Disk(_) => path.canonicalize().ok(),
            Self::Index(index) => index.contains(path).then(|| path.to_owned()),
        }
    }

    fn is_file(&self, path: &Path) -> bool {
        match self {
            Self::Disk(_) => path.is_file(),
            Self::Index(index) => index.is_file(path),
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
    baseline: Option<&Tree<'_>>,
) -> Result<Report, Error> {
    let mut report = Report::default();
    let mut anchors = HashMap::new();
    let mut old_anchors = HashMap::new();
    let root = tree.root();

    for path in paths {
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
            extract::markdown(&source)
        };
        report.links += links.len();
        let mut line = 1;
        let mut counted = 0;
        let first_finding = report.findings.len();
        for link in links {
            line += source[counted..link.range.start].matches('\n').count();
            counted = link.range.start;
            let written = &source[link.range.clone()];
            if allow.iter().any(|p| written.starts_with(p)) {
                continue;
            }
            if is_web(&link.url) {
                if let Some(queue) = &mut remote {
                    // An MDX comment was blanked, so `url` is not what is written.
                    if written.contains("{/*") && !link.url.contains("{/*") {
                        let why = "the address has a comment in it".to_owned();
                        push(&mut report, &relative, line, link, Verdict::Unverified(why));
                    } else {
                        queue.push((relative.clone(), line, link));
                    }
                }
            } else if is_local(&link.url) {
                let verdict = local(tree, &path, &link.url, &mut anchors);
                if let Some(old) = baseline
                    && (!matches!(verdict, Verdict::Broken(_) | Verdict::Fix { .. })
                        || local(old, &path, &link.url, &mut old_anchors) != Verdict::Ok)
                {
                    continue;
                }
                if verdict != Verdict::Ok {
                    push(&mut report, &relative, line, link, verdict);
                }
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

    Ok(report)
}

fn finish(mut report: Report) -> Report {
    let mut generated = BTreeSet::new();
    for (file, source) in &report.originals {
        if is_generated(source) {
            generated.insert(file);
        }
    }
    for finding in &mut report.findings {
        if let Verdict::Fix { new, evidence } = &finding.verdict
            && generated.contains(&finding.file)
        {
            finding.verdict = by_hand(
                &finding.url,
                format!(
                    "should be {new} ({evidence}), but a tool writes this file; repair its source"
                ),
            );
        }
    }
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

fn push(report: &mut Report, file: &Path, line: usize, link: Link, verdict: Verdict) {
    let verdict = match verdict {
        Verdict::Fix { new, evidence } if !link.editable => by_hand(
            &link.url,
            format!("should be {new} ({evidence}), but cannot be edited safely; edit by hand"),
        ),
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

/// The verdict for a proven repair that is left to a person. Most old web
/// addresses still redirect; a missing anchor is broken.
fn by_hand(url: &str, why: String) -> Verdict {
    if is_web(url) && !why.contains(prove::OLD_IS_GONE) {
        Verdict::Notice(why)
    } else {
        Verdict::Broken(why)
    }
}

/// Whether the first ten lines say that a tool writes this file, so that an
/// edit would be lost the next time. A tool that writes only a part, such as a
/// table of contents, marks a section or its start.
fn is_generated(source: &str) -> bool {
    let warnings = [
        "do not edit",
        "don't edit",
        "do not manually edit",
        "do not modify",
        "do not change",
    ];
    let lines: Vec<_> = source.lines().take(10).collect();
    lines.split(|line| line.trim().is_empty()).any(|lines| {
        let words = lines.iter().flat_map(|line| line.split_whitespace());
        let text = words.collect::<Vec<_>>().join(" ").to_lowercase();
        let text = text.replace('\u{2019}', "'");
        let part = ["section", "<!-- start", "<!-- begin"];
        let marked = text
            .split(' ')
            .any(|word| word.trim_matches(|c: char| "<!->.*/#".contains(c)) == "@generated");
        !part.iter().any(|sign| text.contains(sign))
            && (marked
                || text.contains("<!-- generated by ")
                || text.contains("<!-- generated with ")
                || text.contains("# generated by http")
                || (text.contains("generated") && warnings.iter().any(|w| text.contains(w))))
    })
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| wanted.iter().any(|w| e.eq_ignore_ascii_case(w)))
}

const MARKDOWN: [&str; 3] = ["md", "markdown", "mdx"];

fn is_document(path: &Path) -> bool {
    has_extension(path, &MARKDOWN) || has_extension(path, &["rst"])
}

/// Regular documents below `root`, sorted. Symlinks are never followed, and
/// `.git` directories and nested repositories are not entered.
fn documents(root: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut found = Vec::new();
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .git_global(false)
        .git_exclude(false)
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_some_and(|t| t.is_dir())
                || (e.file_name() != ".git" && !e.path().join(".git").exists())
        })
        .build();
    for entry in walk {
        let entry = entry?;
        if entry.file_type().is_some_and(|t| t.is_file()) && is_document(entry.path()) {
            found.push(entry.into_path());
        }
    }
    found.sort();
    Ok(found)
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

/// Whether the documents, as they are now, still give this repair to a local
/// link of `file`. Web addresses are not requested again.
pub(crate) fn still_proven(
    root: &Path,
    file: &Path,
    url: &str,
    new: &str,
    cache: &mut HashMap<PathBuf, Option<Anchors>>,
) -> bool {
    is_web(url)
        || matches!(local(&Tree::Disk(root), file, url, cache), Verdict::Fix { new: now, .. } if now == new)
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

/// Joins without touching the file system; `None` when it climbs above `root`.
fn join_inside(root: &Path, base: &Path, relative: &str) -> Option<PathBuf> {
    let mut out = base.to_path_buf();
    for part in Path::new(relative).components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir if out != root => {
                out.pop();
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Checks a link to a file in the tree, including its heading anchor.
fn local(
    tree: &Tree<'_>,
    file: &Path,
    url: &str,
    cache: &mut HashMap<PathBuf, Option<Anchors>>,
) -> Verdict {
    let root = tree.root();
    let (before, fragment) = match url.split_once('#') {
        Some((before, fragment)) => (before, Some(fragment)),
        None => (url, None),
    };
    let path = before.split('?').next().unwrap_or_default();
    let path = percent_decode_str(path).decode_utf8_lossy();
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
                return Verdict::Unverified(
                    "the link leaves the scanned root, so it was not checked".into(),
                );
            }
        }
    };

    // Documentation generators let links omit the extension or name the output.
    let mut candidates = vec![target.clone()];
    for extension in ["md", "mdx"] {
        let mut appended = target.clone().into_os_string();
        appended.push(format!(".{extension}"));
        candidates.push(appended.into());
        if has_extension(&target, &["html"]) {
            candidates.push(target.with_extension(extension));
        }
    }
    let Some(real) = candidates.iter().find_map(|c| tree.resolve(c)) else {
        return if rooted {
            // Usually a route of the published site, which cannot be known.
            Verdict::Ok
        } else if has_extension(&target, &["html"]) {
            Verdict::Unverified(
                "not in the tree; it may be generated when the site is built".into(),
            )
        } else {
            Verdict::Broken("file not found".into())
        };
    };
    let Some(fragment) = fragment else {
        return Verdict::Ok;
    };
    if !real.starts_with(root) || !tree.is_file(&real) || !has_extension(&real, &MARKDOWN) {
        return Verdict::Ok;
    }
    let anchors = cache.entry(real.clone()).or_insert_with(|| {
        let source = tree.read(&real).ok()?;
        Some(if has_extension(&real, &["mdx"]) {
            Anchors::of_mdx(&source)
        } else {
            Anchors::of(&source)
        })
    });
    let Some(anchors) = anchors else {
        return Verdict::Unverified("the target file cannot be read".into());
    };
    let wanted = percent_decode_str(fragment).decode_utf8_lossy();
    if anchors.contains(&wanted) {
        return Verdict::Ok;
    }
    let name = real.strip_prefix(root).unwrap_or(&real).to_string_lossy();
    if anchors.may_contain(&wanted) {
        return Verdict::Unverified(format!(
            "#{wanted} is only in a part of {name} that may not be shown, such as a comment"
        ));
    }
    match anchors.candidate(&wanted) {
        Some(anchor)
            if anchor
                .chars()
                .all(|c| c.is_alphanumeric() || "-_.".contains(c)) =>
        {
            Verdict::Fix {
                new: format!("{before}#{anchor}"),
                evidence: format!(
                    "{name} has no anchor #{wanted}; #{anchor} is the only anchor with the same \
                     letters and digits"
                ),
            }
        }
        _ => Verdict::Broken(format!("no anchor #{wanted} in {name}")),
    }
}
