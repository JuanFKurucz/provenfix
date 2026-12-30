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
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinSet;
use url::Url;

mod index;

const MAX_DOCUMENT: u64 = 2 * 1024 * 1024;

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

    fn place(&self, path: &Path) -> Place {
        match self {
            Self::Disk(root) => files::place(root, path),
            Self::Index(index) if index.contains(path) => Place::At(path.to_owned()),
            Self::Index(_) => Place::Missing,
        }
    }

    /// Whether a path that was not found is a symbolic link or in a submodule.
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
            Self::Index(index) => index.excludes(path),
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

    fn is_file(&self, path: &Path) -> bool {
        match self {
            Self::Disk(_) => path.is_file(),
            Self::Index(index) => index.is_file(path),
        }
    }

    /// Use the actual names so a mixed-case ReadMe.md is an index too.
    fn index_pages(&self, folder: &Path) -> io::Result<Vec<PathBuf>> {
        if let Self::Index(index) = self {
            return Ok(index.index_pages.get(folder).cloned().unwrap_or_default());
        }
        let mut pages = Vec::new();
        if follows_no_link(self.root(), folder) {
            let entries = match folder.read_dir() {
                Ok(entries) => entries,
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    return Ok(pages);
                }
                Err(e) => return Err(e),
            };
            for entry in entries {
                let page = entry?.path();
                if is_index_page(&page) && self.has(self.root(), &page) {
                    pages.push(page);
                }
            }
        }
        Ok(pages)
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
    let mut cache = Cache::default();
    let mut old_cache = Cache::default();
    let mut defined = HashSet::new();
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
            defined.extend(labels(&source));
            extract::markdown(&source)
        };
        report.links += links.len();
        let mut line = 1;
        let mut counted = 0;
        let first_finding = report.findings.len();
        let page = OnceCell::new();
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
            } else if is_local(&link.url) {
                let verdict = local(tree, &path, &link.url, link.editable, &mut cache);
                let verdict = in_place(path.strip_prefix(root)?, verdict, &link);
                if let Some(old) = baseline
                    && (verdict == Verdict::Ok
                        || local(old, &path, &link.url, false, &mut old_cache) != Verdict::Ok)
                {
                    continue;
                }
                if verdict != Verdict::Ok {
                    let doubt = matches!(verdict, Verdict::Fix { .. })
                        .then(|| page.get_or_init(|| Page::new(&source, is_rst)))
                        .and_then(|page| page.doubt_of_place(&source, &link, is_rst));
                    push(&mut report, &relative, line, link, verdict, doubt);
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
    // MyST finds a label in any page of the site, and GitHub in none.
    for finding in &mut report.findings {
        let label = finding.url.strip_prefix('#').unwrap_or(&finding.url);
        let label = label_key(&percent_decode_str(label).decode_utf8_lossy());
        if !defined.contains(&label) {
            continue;
        }
        let why = format!("but MyST finds the label `({label})=` of a page");
        match &finding.verdict {
            // The page may not belong to the site, like most READMEs.
            Verdict::Broken(_) if finding.url.starts_with('#') => {}
            Verdict::Broken(evidence) => {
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
            let why =
                format!("should be {new} ({evidence}), but cannot be edited safely; edit by hand");
            // An old web address still redirects; a missing anchor is broken.
            if is_web(&link.url) {
                Verdict::Notice(why)
            } else {
                Verdict::Broken(why)
            }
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
        || matches!(local(&Tree::Disk(root), file, url, true, cache), Verdict::Fix { new: now, .. } if now == new)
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

/// What the settings of the site that holds a page say.
#[derive(Default)]
struct Site {
    /// A site generator builds it.
    found: bool,
    /// A generator may show `a.md` at `/a/` instead of `/a.html`.
    directory_urls: bool,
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
            if tree.is_linked(folder, &path) {
                site.custom = true;
                continue;
            }
            if tree.has(folder, &path) {
                site.found = true;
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
                let settings = tree.read(&path);
                site.directory_urls |= !matches!(*name, "mkdocs.yml" | "mkdocs.yaml")
                    || !settings.as_ref().is_ok_and(|text| {
                        text.lines().any(|line| {
                            line.strip_prefix("use_directory_urls:")
                                .and_then(|value| value.split_whitespace().next())
                                .is_some_and(|value| value.eq_ignore_ascii_case("false"))
                        })
                    });
                site.custom |= settings.map_or(true, |text| {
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

/// Documentation generators let links omit the extension or name the output.
fn page_names(target: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut names = vec![target.to_owned()];
    let html = has_extension(target, &["html"]);
    for extension in extensions {
        let mut appended = target.as_os_str().to_owned();
        appended.push(format!(".{extension}"));
        names.push(appended.into());
        if html {
            names.push(target.with_extension(extension));
        }
    }
    names
}

// Extra site pages can rule out a repair, never supply one.
const PUBLISHED: [&str; 6] = ["md", "mdx", "markdown", "mkd", "mkdn", "mdown"];

fn index_name(file: &Path) -> bool {
    file.file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| matches!(s, "index" | "_index") || s.eq_ignore_ascii_case("README"))
}

fn is_index_page(file: &Path) -> bool {
    has_extension(file, &PUBLISHED) && index_name(file)
}

/// A page other than the source match that the published address may open.
/// Many generators show `a.md` at `/a/`, so that `../b/` in it is `b.md`.
fn page_of_address(
    tree: &Tree<'_>,
    file: &Path,
    path: &str,
    source: Option<&Path>,
) -> io::Result<Option<PathBuf>> {
    let root = tree.root();
    let extensions = source.map_or(&MARKDOWN[..], |_| &PUBLISHED);
    let folder = file.parent().unwrap_or(root);
    let page = file.with_extension("");
    let index = index_name(file);
    let addresses: &[&Path] = match (source, file.file_stem().and_then(|s| s.to_str())) {
        (_, Some("index" | "README" | "..")) => &[folder],
        (Some(_), Some(s)) if index || s.eq_ignore_ascii_case("_index") => &[folder, &page],
        _ if index => &[folder],
        _ => &[&page],
    };
    let (mut pages, mut folders) = (Vec::new(), Vec::new());
    for target in addresses.iter().filter_map(|a| join_inside(root, a, path)) {
        pages.extend(page_names(&target, extensions));
        folders.push(target.clone());
        if has_extension(&target, &["html", "htm"]) {
            if has_extension(&target, &["htm"]) {
                pages.extend(extensions.iter().map(|ext| target.with_extension(ext)));
            }
            let name = target.file_stem().and_then(|s| s.to_str());
            if name.is_some_and(|s| s.eq_ignore_ascii_case("index")) {
                // Both b.md and b/README.md can be published at b/index.html.
                let folder = target.parent().unwrap_or(root);
                pages.extend(page_names(folder, extensions));
                folders.push(folder.to_owned());
            } else if !matches!(name, Some("." | "..")) {
                folders.push(target.with_extension(""));
            }
        }
    }
    for page in pages {
        if has_extension(&page, extensions)
            && !tree.is_linked(root, &page)
            && let Place::At(real) = tree.place(&page)
            && Some(real.as_path()) != source
            && tree.is_file(&real)
        {
            return Ok(Some(real));
        }
    }
    for folder in folders {
        let mut indexes = tree.index_pages(&folder)?;
        indexes.retain(|p| has_extension(p, extensions) && Some(p.as_path()) != source);
        if let Some(page) = indexes.into_iter().min() {
            return Ok(Some(page));
        }
    }
    Ok(None)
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

/// Checks a link to a file in the tree, including its heading anchor.
fn local(tree: &Tree<'_>, file: &Path, url: &str, editable: bool, cache: &mut Cache) -> Verdict {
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

    let candidates = page_names(&target, &MARKDOWN);
    // An exact file name leaves no doubt.
    let mut found: Vec<PathBuf> = Vec::new();
    for candidate in &candidates {
        match tree.place(candidate) {
            Place::At(real) if !found.contains(&real) => found.push(real),
            Place::At(_) | Place::Missing => continue,
            // The same words for everything there, so that they say nothing of it.
            Place::Outside => {
                return Verdict::Unverified(
                    "a symbolic link leads out of the scanned folder, so it was not checked".into(),
                );
            }
        }
        if candidate == &target {
            break;
        }
    }
    let Some(real) = found.first().cloned() else {
        return if rooted {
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
        } else if has_extension(&target, &["html"]) {
            Verdict::Unverified(
                "not in the tree; it may be generated when the site is built".into(),
            )
        } else if let Some(page) = page_of_address(tree, file, &path, None).transpose()
            && cache.site(tree, file).found
        {
            let Ok(page) = page else {
                return Verdict::Unverified("the site directory cannot be read".into());
            };
            Verdict::Unverified(format!(
                "file not found, but it may be the address of {} on the site",
                page.strip_prefix(root).unwrap_or(&page).display()
            ))
        } else {
            Verdict::Broken("file not found".into())
        };
    };
    let Some(fragment) = fragment else {
        return Verdict::Ok;
    };
    let wanted = percent_decode_str(fragment).decode_utf8_lossy();
    if !tree.is_file(&real) || !has_extension(&real, &MARKDOWN) {
        return Verdict::Ok;
    }
    if wanted.starts_with(['/', '!']) {
        return Verdict::Unverified(format!(
            "#{wanted} may be a route of a page that runs as an application"
        ));
    }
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
        let broken = !elsewhere
            && found.iter().all(|page| {
                let verdict = local(tree, page, &own, false, cache);
                // The target of a repair may be in another folder.
                matches!(verdict, Verdict::Broken(_))
                    || !rooted && matches!(verdict, Verdict::Fix { .. })
            });
        return if broken {
            Verdict::Broken(why)
        } else {
            Verdict::Unverified(why)
        };
    }
    let name = name(&real);
    if anchors.partial {
        return Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, but it includes another document"
        ));
    }
    // The page that includes such a part may have the anchor.
    let part = is_part(real.strip_prefix(root).unwrap_or(&real));
    if part && path.is_empty() {
        return Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, which is a part of other pages"
        ));
    }
    if elsewhere {
        return Verdict::Unverified(format!(
            "no anchor #{wanted} in {name}, but the path may start at another folder"
        ));
    }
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
                return Verdict::Uncertain(format!(
                    "no anchor #{wanted} in {name}; #{anchor} may be right, but {why}"
                ));
            }
            let repair = Verdict::Fix {
                new: format!("{before}#{anchor}"),
                evidence: format!(
                    "{name} has no anchor #{wanted}; #{anchor} is the only anchor with the same \
                     letters and digits"
                ),
            };
            // A relative site address starts at the published page. An explicit
            // source file link starts at the folder of the source as usual.
            if (target != real || path.ends_with('/'))
                && cache.site(tree, file).directory_urls
                && let Some(page) = page_of_address(tree, file, &path, Some(&real)).transpose()
            {
                let Ok(page) = page else {
                    return Verdict::Unverified("the site directory cannot be read".into());
                };
                return Verdict::Unverified(format!(
                    "the site address may open {} instead of {name}",
                    page.strip_prefix(root).unwrap_or(&page).display()
                ));
            }
            repair
        }
        _ => match anchors.doubt(&wanted) {
            Some(why) => Verdict::Unverified(format!("no anchor #{wanted} in {name}, but {why}")),
            None => Verdict::Broken(format!("no anchor #{wanted} in {name}")),
        },
    }
}
