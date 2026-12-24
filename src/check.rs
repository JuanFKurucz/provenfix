//! Walks a tree, checks every link and collects the findings.

use crate::anchors::Anchors;
use crate::extract::{self, Link};
use crate::net::{Failure, Net, Options};
use crate::{Error, Finding, Report, Verdict, prove};
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinSet;
use url::Url;

mod index;

const MAX_DOCUMENT: u64 = 2 * 1024 * 1024;

/// Checks every document below `root`. Nothing outside `root` is read, apart
/// from ignore files of an enclosing repository and the settings of a site
/// generator between `root` and its top, and nothing is written.
pub async fn run(root: &Path, options: Options) -> Result<Report, Error> {
    let root = root.canonicalize()?;
    if !root.is_dir() {
        return Err("the root must be a directory".into());
    }
    // The time limit counts from here.
    let net = Arc::new(Net::new(options)?);
    let mut remote = Vec::new();
    let mut report = scan(
        &Tree::Disk(&root),
        documents(&root)?,
        &net.options().allow,
        Some(&mut remote),
        None,
    )?;
    let urls: BTreeSet<&str> = remote.iter().map(|(_, _, l)| l.url.as_str()).collect();
    report.external = urls.len();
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
        let late =
            matches!(&verdict, Verdict::Unverified(why) if *why == Failure::OutOfTime.to_string());
        report.cut_short += usize::from(late);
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
    // The nearest positions that split no character.
    let mut from = range.start.saturating_sub(REACH);
    while !source.is_char_boundary(from) {
        from += 1;
    }
    let mut to = (range.end + REACH).min(source.len());
    while !source.is_char_boundary(to) {
        to -= 1;
    }
    let before = &source[from..range.start];
    let after = &source[range.end..to];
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
    let tree = Tree::Index(Box::new(index::Index::load()?));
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
    let tree = Tree::Index(Box::new(current));
    let mut report = scan(&tree, changed, allow, None, None)?;
    if !unchanged.is_empty() {
        let before = Tree::Index(Box::new(previous));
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
    Index(Box<index::Index>),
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

    /// Whether a path that was not found is a symbolic link or in a submodule.
    fn holds_no_text(&self, path: &Path) -> bool {
        match self {
            Self::Disk(root) => root.ancestors().any(|top| {
                let modules = std::fs::read_to_string(top.join(".gitmodules")).unwrap_or_default();
                modules.lines().any(|line| {
                    let (key, folder) = line.split_once('=').unwrap_or_default();
                    let folder = top.join(folder.trim());
                    key.trim() == "path"
                        && path.starts_with(&folder)
                        && !folder
                            .read_dir()
                            .is_ok_and(|mut files| files.next().is_some())
                })
            }),
            Self::Index(index) => index.excludes(path),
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
    let mut anchors = Cache::default();
    let mut old_anchors = Cache::default();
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
            if allow.iter().any(|p| written.starts_with(p)) || is_placeholder(&link.url) {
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
                let verdict = in_place(
                    // With the name of the scanned folder, which may be of templates.
                    path.strip_prefix(root.parent().unwrap_or(root))?,
                    local(tree, &path, &link.url, &mut anchors),
                    &link,
                );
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

/// GitHub shows the text of a template in an issue or a pull request, so its
/// relative links do not start at its folder.
fn in_place(file: &Path, verdict: Verdict, link: &Link) -> Verdict {
    let template = file.iter().any(|part| {
        let part = part.to_string_lossy().to_ascii_lowercase();
        ["issue_template", "pull_request_template"]
            .iter()
            .any(|name| {
                part.strip_prefix(name)
                    .is_some_and(|r| r.is_empty() || r.starts_with('.'))
            })
    });
    if template && !link.url.starts_with('#') && verdict != Verdict::Ok {
        return Verdict::Unverified("GitHub shows this template at another address".into());
    }
    verdict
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

const MARKDOWN: [&str; 3] = ["md", "mdx", "markdown"];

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

/// A web address that stands for another one: it has braces or angle brackets,
/// as in `https://a.b/{user}`, or a name reserved for examples (RFC 2606, RFC
/// 6761). It may not parse, as in `http://localhost:PORT/`.
fn is_placeholder(url: &str) -> bool {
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
        Ok(url) => url.host_str().unwrap_or_default().to_owned(),
        Err(_) => {
            let rest = encoded.split_once("://").map_or("", |(_, rest)| rest);
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let name = authority.rsplit('@').next().unwrap_or_default();
            name.split(':').next().unwrap_or_default().to_owned()
        }
    };
    let host = host.trim_end_matches('.');
    // A name without a dot, such as `http://jenkins/`, is of a local network. In
    // `https://https://a.b/` it is a mistake.
    let mistake = ["http", "https", "www"].contains(&host);
    if !host.is_empty() && !host.contains(['.', ':', '%']) && !mistake {
        return true;
    }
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
    // Docusaurus, and others, start such a path at the folder of the site.
    let alias = matches!(head, "@site" | "@" | "~" | "~@");
    !alias && !url.starts_with("//") && !head.contains(':') && !url.contains(['{', '}', '<', '>'])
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

/// What was read once and is needed for many links.
#[derive(Default)]
pub(crate) struct Cache {
    anchors: HashMap<PathBuf, Option<Anchors>>,
    /// The settings found in each folder.
    sites: HashMap<PathBuf, Site>,
}

/// What the settings of a site say about its anchors.
#[derive(Clone, Copy, Default)]
struct Site {
    /// A generator with its own rules builds it.
    other: bool,
    /// The settings change the rules.
    custom: bool,
    /// An anchor may be defined in any page and used without its name.
    sphinx: bool,
    /// Some generator builds it.
    found: bool,
    /// It may be Hexo, which keeps the case of a heading.
    cased: bool,
}

/// The settings that hold for a page. They are looked for from the page up to
/// the top of the repository, and only searched for a few words.
fn generator(tree: &Tree<'_>, file: &Path, sites: &mut HashMap<PathBuf, Site>) -> Site {
    // This one has the anchors of GitHub, unless its settings change them.
    const DOCUSAURUS: [&str; 6] = [
        "astro.config.mjs",
        "astro.config.ts",
        "docusaurus.config.js",
        "docusaurus.config.ts",
        "docusaurus.config.mjs",
        "docusaurus.config.cjs",
    ];
    const CONFIG: [&str; 37] = [
        ".eleventy.js",
        "eleventy.config.js",
        "zola.toml",
        ".vuepress/config.yml",
        ".vuepress/config.yaml",
        ".vuepress/config.toml",
        "vuepress.config.js",
        "vuepress.config.mjs",
        "vuepress.config.ts",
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
    let read = |folder: &Path| {
        let mut site = Site::default();
        for name in DOCUSAURUS.iter().chain(&CONFIG) {
            let path = folder.join(name);
            // A symbolic link could lead outside the root.
            if !tree.is_file(&path) || tree.resolve(&path).as_ref() != Some(&path) {
                continue;
            }
            let Ok(text) = tree.read(&path) else {
                site.other |= CONFIG.contains(name);
                continue;
            };
            let lower = text.to_ascii_lowercase();
            // Many programs have a file with this name. Hugo and Zola need the key.
            if (name.ends_with("config.toml")
                || name.ends_with("/config.yaml")
                || *name == "config.yaml")
                && !name.starts_with('.')
                && !lower.lines().any(|line| {
                    let key = line.trim_start_matches([' ', '\t', '"', '\'', '\u{feff}']);
                    key.starts_with("baseurl") || key.starts_with("base_url")
                })
            {
                continue;
            }
            site.other |= CONFIG.contains(name);
            site.sphinx |= *name == "conf.py";
            site.found = true;
            // Hexo has this file too, and it keeps the case of a heading.
            let jekyll = ["jekyll", "kramdown", "baseurl", "remote_theme"];
            site.cased |= name.starts_with("_config") && !jekyll.iter().any(|s| lower.contains(s));
            let mkdocs = name.starts_with("mkdocs");
            site.custom |= text.lines().any(|line| changes_anchors(line, mkdocs));
        }
        site
    };
    let mut site = Site::default();
    let mut add = |folder: &Path| {
        let found = match sites.get(folder) {
            Some(found) => *found,
            None => {
                let found = read(folder);
                sites.insert(folder.to_owned(), found);
                found
            }
        };
        site.other |= found.other;
        site.custom |= found.custom;
        site.sphinx |= found.sphinx;
        site.found |= found.found;
        site.cased |= found.cased;
    };
    let root = tree.root();
    for folder in file.ancestors().skip(1) {
        if !folder.starts_with(root) {
            break;
        }
        add(folder);
    }
    // The configuration is often above the scanned folder, as in `docs`. The
    // repository is the limit, or one folder without a repository.
    if matches!(tree, Tree::Disk(_)) {
        let repository = root.ancestors().find(|f| f.join(".git").exists());
        let limit = repository.or(root.parent());
        for folder in root.ancestors().skip(1) {
            if limit.is_none_or(|limit| !folder.starts_with(limit)) {
                break;
            }
            add(folder);
        }
    }
    site
}

/// Whether a line of a site's settings changes how anchors are written. A line
/// with the default value changes nothing.
fn changes_anchors(line: &str, mkdocs: bool) -> bool {
    let line = line.trim_start().to_ascii_lowercase();
    if line.starts_with('#') || line.starts_with("//") {
        return false;
    }
    let settings = [
        ("slugify", None),
        ("slug_func", None),
        ("maintaincase", Some("false")),
        ("autoheadingid", Some("true")),
        ("auto_id", Some("true")),
        ("transliterated_header_ids", Some("false")),
    ];
    // MkDocs may take its settings from another file. The search of a theme has
    // a separator too, with a pattern in brackets.
    let separator = || {
        line.match_indices("separator").any(|(at, word)| {
            let whole = !line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            let value = line[at + word.len()..].trim_start_matches(['"', '\'', ':', ' ']);
            whole && !value.starts_with('[')
        })
    };
    settings.iter().any(|(name, default)| {
        line.contains(name) && default.is_none_or(|default| !line.contains(default))
    }) || (mkdocs && (line.starts_with("inherit:") || separator()))
}

/// Checks a link to a file in the tree, including its heading anchor.
fn local(tree: &Tree<'_>, file: &Path, url: &str, cache: &mut Cache) -> Verdict {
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
    for extension in MARKDOWN {
        let mut appended = target.clone().into_os_string();
        appended.push(format!(".{extension}"));
        candidates.push(appended.into());
        if has_extension(&target, &["html"]) {
            candidates.push(target.with_extension(extension));
        }
    }
    // An exact file name leaves no doubt.
    let mut found: Vec<PathBuf> = Vec::new();
    for candidate in &candidates {
        if let Some(real) = tree.resolve(candidate)
            && !found.contains(&real)
        {
            found.push(real);
            if candidate == &target {
                break;
            }
        }
    }
    let Some(real) = found.first().cloned() else {
        return if rooted {
            // Usually a route of the published site, which cannot be known.
            Verdict::Ok
        } else if tree.holds_no_text(&target) {
            Verdict::Unverified("a symbolic link or a submodule that is not checked out".into())
        } else if has_extension(&target, &["html"]) {
            Verdict::Unverified(
                "not in the tree; it may be generated when the site is built".into(),
            )
        } else if target.extension().is_none() && generator(tree, file, &mut cache.sites).found {
            // `b.md` may have the address `/b/`, and `01-b.md` too.
            Verdict::Unverified("not in the tree; it may be an address of the site".into())
        } else {
            Verdict::Broken("file not found".into())
        };
    };
    let Some(fragment) = fragment else {
        return Verdict::Ok;
    };
    let wanted = percent_decode_str(fragment).decode_utf8_lossy();
    if wanted.starts_with(['/', '!']) {
        // A route of a page that runs as an application.
        return Verdict::Ok;
    }
    if !real.starts_with(root) || !tree.is_file(&real) || !has_extension(&real, &MARKDOWN) {
        return Verdict::Ok;
    }
    let Cache { anchors, sites } = cache;
    let anchors = anchors.entry(real.clone()).or_insert_with(|| {
        let source = tree.read(&real).ok()?;
        let mut anchors = if has_extension(&real, &["mdx"]) {
            Anchors::of_mdx(&source)
        } else {
            Anchors::of(&source)
        };
        let site = generator(tree, &real, sites);
        anchors.other_generator = site.other;
        anchors.custom = site.custom;
        anchors.sphinx = site.sphinx;
        anchors.cased = site.cased;
        Some(anchors)
    });
    let Some(anchors) = anchors else {
        return Verdict::Unverified("the target file cannot be read".into());
    };
    if anchors.contains(&wanted) {
        return Verdict::Ok;
    }
    let name = |real: &Path| {
        let name = real.strip_prefix(root).unwrap_or(real);
        name.to_string_lossy().into_owned()
    };
    if let [first, second, ..] = &found[..] {
        return Verdict::Broken(format!(
            "no anchor #{wanted} in {}, and {} can also be the target",
            name(first),
            name(second)
        ));
    }
    let name = name(&real);
    if anchors.may_contain(&wanted) {
        return Verdict::Unverified(format!(
            "#{wanted} is only in a part of {name} that may not be shown, such as a comment"
        ));
    }
    if anchors.partial {
        return Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, but it includes another document"
        ));
    }
    // The page that includes such a part may have the anchor.
    let part = real
        .file_name()
        .map(|n| n.to_string_lossy())
        // Hugo names the page of a section like this.
        .is_some_and(|n| n.starts_with('_') && !n.starts_with("_index."));
    if part && path.is_empty() {
        return Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, which is a part of other pages"
        ));
    }
    // GitHub starts at the root of the repository, a site at its own root.
    if rooted && tree.resolve(&root.join(".git")).is_none() && matches!(tree, Tree::Disk(_)) {
        return Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, but the path may start at another folder"
        ));
    }
    // A site gives a page a folder of its own, and an index page that of its
    // folder. A path without an extension starts there, not at the file.
    if !rooted && !path.is_empty() && !has_extension(&target, &MARKDOWN) {
        let page = file.with_extension("");
        let index = page
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("index") || n.eq_ignore_ascii_case("readme"));
        let start = if index {
            file.parent().and_then(Path::parent)
        } else {
            Some(&*page)
        };
        let other = start.and_then(|start| join_inside(root, start, &path));
        let another = other.is_some_and(|other| {
            let page = |end: &str| {
                let mut file = other.clone().into_os_string();
                file.push(end);
                PathBuf::from(file)
            };
            // Windows does not read `/` in a canonical path, so join the names.
            let index = |name: &str| other.join(name);
            [
                page(".md"),
                page(".mdx"),
                index("index.md"),
                index("index.mdx"),
                index("README.md"),
            ]
            .iter()
            .any(|other| tree.resolve(other).is_some_and(|other| other != real))
        });
        if another {
            return Verdict::Unverified(format!(
                "no anchor #{wanted} in {name}, but a site may follow the path to another page"
            ));
        }
    }
    match anchors.candidate(&wanted) {
        // The text of a heading, or `^` and the name of a block.
        candidate
            if wanted.starts_with('^')
                || (candidate.is_some() && wanted.contains(char::is_whitespace)) =>
        {
            Verdict::Unverified(format!(
                "no anchor #{wanted} in {name}, but Obsidian writes links like this"
            ))
        }
        Some(_) if anchors.cased => Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, but Hexo keeps the case of headings"
        )),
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
        _ => match anchors.doubt(&wanted) {
            Some(why) => Verdict::Unverified(format!("no anchor #{wanted} in {name}, but {why}")),
            None if anchors.sphinx && path.is_empty() => Verdict::Unverified(format!(
                "no anchor #{wanted} in {name}, but Sphinx finds the targets of all pages"
            )),
            None => Verdict::Broken(format!("no anchor #{wanted} in {name}")),
        },
    }
}
