//! Walks a tree, checks every link and collects the findings.

use crate::anchors::Anchors;
use crate::extract::{self, Link};
use crate::net::{Net, Options};
use crate::{Error, Finding, Report, Verdict, prove};
use percent_encoding::percent_decode_str;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::Read;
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
    for (file, line, link) in remote {
        match verdicts.get(&link.url) {
            Some(Verdict::Ok) | None => {}
            Some(verdict) => push(&mut report, &file, line, link, verdict.clone()),
        }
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
                    queue.push((relative.clone(), line, link));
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
                // Nobody knows what they say about anchors.
                site.other |= CONFIG.contains(name);
                site.custom = true;
                site.found = true;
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
            site.cased |= name.starts_with("_config") && !is_jekyll(&lower);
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

/// Whether the settings in `_config.yml` are of Jekyll and not of Hexo. A word in
/// a title or a comment says nothing.
fn is_jekyll(settings: &str) -> bool {
    let key = |line: &str, names: &[&str]| {
        let name = line.split_once(':').map_or("", |(name, _)| name);
        names.contains(&name.trim_start_matches('\u{feff}'))
    };
    let hexo = ["public_dir", "source_dir", "new_post_name", "skip_render"];
    let mut plugins = false;
    let mut jekyll = false;
    for line in settings.lines() {
        if key(line, &hexo) {
            return false;
        }
        let value = line.split_once(':').map_or("", |(_, value)| value);
        let value = value.split(" #").next().unwrap_or_default();
        // The items of a list may have no indentation.
        if !line.starts_with([' ', '-', '#']) && !line.trim().is_empty() {
            plugins = key(line, &["plugins", "gems"]);
        }
        jekyll |= key(line, &["baseurl", "remote_theme", "kramdown"])
            || (key(line, &["theme", "markdown"])
                && (value.contains("jekyll") || value.contains("kramdown")))
            || (plugins
                && (value.contains("jekyll-") || line.trim_start().starts_with("- jekyll-")));
    }
    jekyll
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
    for extension in ["md", "mdx"] {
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
    match anchors.candidate(&wanted) {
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
