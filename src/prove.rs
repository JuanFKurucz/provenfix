//! The rules that turn an external link into a fix. Each rule either produces
//! a replacement together with its evidence, or nothing.

use crate::Verdict;
use crate::net::{ApiAnswer, Chain, Failure, Net};
use reqwest::Method;
use std::sync::PoisonError;
use url::Url;

pub(crate) const MAX_URL: usize = 2048;

/// Path or host words that mark a redirect to a sign-in or error page.
const DEAD_ENDS: [&str; 14] = [
    "login",
    "log-in",
    "log_in",
    "signin",
    "sign-in",
    "sign_in",
    "signup",
    "auth",
    "sso",
    "error",
    "404",
    "notfound",
    "not-found",
    "not_found",
];

/// Whether `url` can be written into any supported document without changing
/// its structure. Redirect targets are chosen by remote servers.
pub fn is_safe_url(url: &str) -> bool {
    let balanced = url
        .chars()
        .try_fold(0u32, |depth, c| match c {
            '(' => Some(depth + 1),
            ')' => depth.checked_sub(1),
            _ => Some(depth),
        })
        .is_some_and(|depth| depth == 0);
    // `&name;` would be decoded as an entity.
    let entity = url.split('&').skip(1).any(|tail| {
        tail.find(|c: char| !c.is_ascii_alphanumeric() && c != '#')
            .is_some_and(|i| tail.as_bytes()[i] == b';')
    });
    (url.starts_with("https://") || url.starts_with("http://"))
        && url.len() <= MAX_URL
        && url
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._~:/?#@!$&()*+,;=%".contains(c))
        && !url.ends_with(['.', ',', ':', ';', '!', '?', '*', '_', '~'])
        && balanced
        && !entity
}

/// Applies the permanent-redirect rule to a followed chain. `Err` explains why
/// a redirect must not replace the link.
pub fn permanent_target(original: &Url, chain: &Chain) -> Result<Url, &'static str> {
    if chain.hops.iter().any(|h| !matches!(h.status, 301 | 308)) {
        return Err("the chain contains a temporary redirect");
    }
    if chain.status() != 200 {
        return Err("the chain does not end in 200");
    }
    judge_target(original, &chain.url, chain.hops.iter().map(|h| &h.to))?;
    Ok(chain.url.clone())
}

/// The destination checks of the permanent-redirect rule.
pub fn judge_target<'a>(
    original: &Url,
    target: &Url,
    hops: impl Iterator<Item = &'a Url>,
) -> Result<(), &'static str> {
    let mut secure = original.scheme() == "https";
    for hop in hops {
        if !same_host(original, hop) {
            return Err("the new address is not shown to be the same page");
        }
        if secure && hop.scheme() != "https" {
            return Err("the redirect downgrades https to http");
        }
        if hop.fragment().is_some() {
            return Err("the redirect introduces a fragment");
        }
        secure |= hop.scheme() == "https";
    }
    if original.fragment().is_some() {
        return Err("the new page is not proven to keep the fragment");
    }
    let dead_ends = |url: &Url| {
        let text = format!("{}/{}", url.host_str().unwrap_or_default(), url.path()).to_lowercase();
        DEAD_ENDS.map(|word| text.split(['/', '.']).any(|part| part == word))
    };
    if dead_ends(target)
        .iter()
        .zip(dead_ends(original))
        .any(|(after, before)| *after && !before)
    {
        return Err("it redirects to what looks like a login or error page");
    }
    unchanged_query(original, target)?;
    if !same_path(original, target) {
        return Err("the new address is not shown to be the same page");
    }
    Ok(())
}

/// A different port can serve a different site. `Url::port` leaves out each
/// scheme's default port, so a normal http to https redirect still qualifies.
pub(crate) fn same_host(a: &Url, b: &Url) -> bool {
    fn host(url: &Url) -> &str {
        let host = url.host_str().unwrap_or_default();
        host.strip_prefix("www.").unwrap_or(host)
    }
    host(a) == host(b) && a.port() == b.port()
}

/// A chain can leave the site and come back. Keep the whole trace for review.
fn host_change(original: &Url, chain: &Chain) -> Option<String> {
    chain
        .hops
        .iter()
        .any(|hop| !same_host(original, &hop.to))
        .then(|| {
            format!(
                "the redirect changes host or port: {}",
                chain.trace(original.as_str())
            )
        })
}

/// Whether any permanent redirect goes from the site of `original` to another
/// one. The chain can leave for a while and come back before that.
fn leaves_for_good(original: &Url, chain: &Chain) -> bool {
    let sources = std::iter::once(original).chain(chain.hops.iter().map(|hop| &hop.to));
    sources.zip(&chain.hops).any(|(from, hop)| {
        matches!(hop.status, 301 | 308)
            && same_host(original, from)
            && !same_host(original, &hop.to)
    })
}

/// Sites often send a page that is gone to their front page. Only a person can
/// tell this from a choice of language or a sign-in.
fn to_front_page(original: &Url, chain: &Chain) -> Option<String> {
    (chain.status() == 200
        && chain.url.path() == "/"
        && same_host(original, &chain.url)
        && !same_path(original, &chain.url)
        && chain.hops.iter().any(|h| !matches!(h.status, 301 | 308)))
    .then(|| {
        format!(
            "a temporary redirect leads to the front page, so the page may be gone: {}",
            chain.trace(original.as_str())
        )
    })
}

/// On the same host, allow letter case, slashes at the ends, `index.html`
/// and `.html` to differ.
fn same_path(a: &Url, b: &Url) -> bool {
    fn page(url: &Url) -> String {
        let path = trimmed_path(url).to_ascii_lowercase();
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
        if matches!(name, "index.html" | "index.htm") {
            return folder.to_owned();
        }
        let page = path.strip_suffix(".html").or(path.strip_suffix(".htm"));
        page.unwrap_or(&path).to_owned()
    }
    same_host(a, b) && page(a) == page(b)
}

fn unchanged_query(original: &Url, target: &Url) -> Result<(), &'static str> {
    match (original.query(), target.query()) {
        (a, b) if a == b => Ok(()),
        (None, Some(_)) => Err("the redirect adds query parameters"),
        (Some(_), None) => Err("the redirect drops query parameters"),
        _ => Err("the redirect changes query parameters"),
    }
}

fn trimmed_path(url: &Url) -> &str {
    url.path().trim_matches('/')
}

/// Checks one external link and proves a replacement if a rule applies.
pub async fn external(net: &Net, raw: &str) -> Verdict {
    let Ok(url) = Url::parse(raw) else {
        return Verdict::Broken("not a valid URL".into());
    };
    // `http://jenkins/` may work where the reader is. In `https://https://a.b/`
    // the host is a mistake. `localhost` is blocked below.
    if let Some(host) = url.domain().map(|host| host.trim_end_matches('.'))
        && !host.contains('.')
        && !["http", "https", "www", "localhost"].contains(&host)
    {
        return Verdict::Unverified(
            "not requested: a host without a dot is a name of a local network".into(),
        );
    }
    let chain = match net.probe(&url).await {
        Ok(chain) => chain,
        Err(why) => return request_failed(&why, None),
    };
    let (status, moved) = (chain.status(), !chain.hops.is_empty());
    let permanently_moved =
        moved && status == 200 && chain.hops.iter().all(|h| matches!(h.status, 301 | 308));
    // Refuse before another repair rule can bypass this evidence.
    if permanently_moved {
        if let Some(why) = host_change(&url, &chain) {
            return Verdict::Notice(format!("moved permanently, not rewritten: {why}"));
        }
        // The final request URL omits fragments, but each resolved Location keeps them.
        if let Some(fragment) = chain.hops.iter().find_map(|hop| hop.to.fragment()) {
            return Verdict::Notice(format!(
                "moved permanently, not rewritten: the redirect introduces fragment #{fragment}"
            ));
        }
        if let Err(why) = unchanged_query(&url, &chain.url) {
            return Verdict::Notice(format!("moved permanently, not rewritten: {why}"));
        }
    }

    let mut api_note = None;
    if status == 404 || (moved && repository_of(&url) != repository_of(&chain.url)) {
        match github(net, raw, &url).await {
            Ok(Some(fix)) => return fix,
            Ok(None) => {}
            // `open-pr.sh` looks for these words: an earlier repair may be valid.
            Err(note) => api_note = Some(format!("GitHub lookup without a result: {note}")),
        }
    }

    let noted = |why: String| match &api_note {
        Some(note) => format!("{why}; {note}"),
        None => why,
    };
    let mut rejected = None;
    if permanently_moved {
        match permanent_target(&url, &chain) {
            Ok(target) if is_safe_url(target.as_str()) => {
                return Verdict::Fix {
                    evidence: noted(format!("permanent redirect: GET {}", chain.trace(raw))),
                    new: target.into(),
                };
            }
            Ok(_) => rejected = Some("the target cannot be written safely"),
            Err(why) => rejected = Some(why),
        }
    }

    // Before the change to https, which would hide this.
    if let Some(why) = to_front_page(&url, &chain) {
        return Verdict::Notice(noted(why));
    }
    if status == 200
        && url.scheme() == "http"
        && let Some(verdict) = upgrade(net, raw, &url, noted(chain.trace(raw))).await
    {
        return verdict;
    }

    match status {
        200 => match rejected {
            Some(why) => Verdict::Notice(noted(format!(
                "moved permanently, not rewritten: {why}: {}",
                chain.trace(raw)
            ))),
            // A rename that could not be looked up must not pass silently.
            None if api_note.is_some() => Verdict::Notice(noted("redirects elsewhere".into())),
            None => Verdict::Ok,
        },
        _ => {
            let mut trace = noted(chain.trace(raw));
            if status == 404 && !moved && is_profile(net, &url) {
                trace.push_str(
                    "; if this is a GitHub user, the name may have changed: \
                     GitHub does not redirect links to an old name",
                );
            }
            non_200(status, trace)
        }
    }
}

/// `https://github.com/name`. The old name does not prove who has the new one.
fn is_profile(net: &Net, url: &Url) -> bool {
    url.origin() == net.options().github_web.origin() && plain_segment(trimmed_path(url))
}

fn non_200(status: u16, trace: String) -> Verdict {
    match status {
        // Some hosts send a 202 to a program, without the page.
        201..=299 => Verdict::Notice(format!("answered without showing the page: {trace}")),
        404 | 410 => Verdict::Broken(trace),
        _ => Verdict::Unverified(trace),
    }
}

// Each failure is named so a new one needs a verdict here and in `not_compared`.
fn request_failed(why: &Failure, seen: Option<&str>) -> Verdict {
    let text = match seen {
        Some(seen) => format!("first check: {seen}, but GET could not confirm it: {why}"),
        None => why.to_string(),
    };
    match why {
        Failure::Blocked(_) => Verdict::Blocked(text),
        // A host that just answered may be missing from DNS only briefly.
        Failure::NoSuchHost if seen.is_none() => Verdict::Broken(text),
        // A browser may repair a certificate chain, or get out of a redirect
        // loop with its cookies.
        Failure::NoSuchHost
        | Failure::Unreachable
        | Failure::Timeout
        | Failure::RateLimited
        | Failure::Silent
        | Failure::OutOfTime
        | Failure::BadRedirect
        | Failure::Unclear(_) => Verdict::Unverified(text),
    }
}

/// `http` to `https`, when both are shown to serve the same page. `seen` is what
/// the first request showed.
async fn upgrade(net: &Net, raw: &str, url: &Url, seen: String) -> Option<Verdict> {
    if url.port().is_some() || !raw.get(..7)?.eq_ignore_ascii_case("http://") {
        return None;
    }
    let new = format!("https://{}", &raw[7..]);
    let secure = Url::parse(&new).ok()?;
    if !is_safe_url(&new) {
        return None;
    }
    match compare(net, url, &secure).await {
        Ok(evidence) => evidence.map(|evidence| Verdict::Fix { new, evidence }),
        Err(ComparisonError::OriginalStatus(status, trace)) => Some(non_200(
            status,
            format!("first check: {seen}, but GET {trace}"),
        )),
        Err(ComparisonError::OriginalRequest(why)) => Some(request_failed(&why, Some(&seen))),
        Err(ComparisonError::Proof(why)) => Some(not_compared(&seen, &why)),
        Err(ComparisonError::Elsewhere(why)) => Some(Verdict::Notice(why)),
    }
}

fn not_compared(seen: &str, why: &Failure) -> Verdict {
    let text = format!("{seen}, but https was not compared: {why}");
    match why {
        Failure::RateLimited | Failure::OutOfTime => Verdict::Unverified(text),
        // Often the host has no https, and then no run could end complete.
        Failure::Blocked(_)
        | Failure::NoSuchHost
        | Failure::Unreachable
        | Failure::Timeout
        | Failure::BadRedirect
        | Failure::Silent
        | Failure::Unclear(_) => Verdict::Notice(text),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ComparisonError {
    OriginalRequest(Failure),
    OriginalStatus(u16, String),
    Proof(Failure),
    /// A scheme leaves the site for good or leads to the front page.
    Elsewhere(String),
}

/// `None` means GET confirmed the original page but showed no repair.
/// An unreachable `https` counts as no repair because many hosts have none.
async fn compare(net: &Net, plain: &Url, secure: &Url) -> Result<Option<String>, ComparisonError> {
    use ComparisonError::{Elsewhere, OriginalRequest, OriginalStatus, Proof};

    let page = net
        .follow(Method::GET, plain)
        .await
        .map_err(OriginalRequest)?;
    let tls = net.follow(Method::GET, secure).await;
    // Even an unreachable https must not hide what GET saw at the original URL.
    if page.status() != 200 {
        return Err(OriginalStatus(page.status(), page.trace(plain.as_str())));
    }
    if let Some(why) = to_front_page(plain, &page) {
        return Err(Elsewhere(why));
    }
    let tls = match tls {
        Err(Failure::Unreachable) => return Ok(None),
        answer => answer.map_err(Proof)?,
    };
    let tls = tls.settled().map_err(Proof)?;
    for (from, chain) in [(plain, &page), (secure, &tls)] {
        if page.url == tls.url && leaves_for_good(from, chain) {
            return Err(Elsewhere(format!(
                "moved permanently, not rewritten: the redirect changes host or port: {}",
                chain.trace(from.as_str())
            )));
        }
    }
    if page.url == tls.url
        && let Some(why) = to_front_page(secure, &tls)
    {
        return Err(Elsewhere(why));
    }
    let other_path = same_host(plain, &page.url) && !same_path(plain, &page.url);
    let evidence = same_page(page, tls).await.map_err(Proof)?;
    Ok(evidence.map(|evidence| {
        if other_path {
            format!("{evidence}; both end at another path, so check that address")
        } else {
            evidence
        }
    }))
}

/// Evidence that two followed requests show one page: both end at the same
/// `https` address, or both answer directly with identical bodies.
pub async fn same_page(plain: Chain, tls: Chain) -> Result<Option<String>, Failure> {
    if plain.status() != 200 || tls.status() != 200 {
        return Ok(None);
    }
    // Matching final request URLs cannot prove that the browser lands at
    // the same section when either redirect chain introduces a fragment.
    if plain
        .hops
        .iter()
        .chain(&tls.hops)
        .any(|hop| hop.to.fragment().is_some())
    {
        return Ok(None);
    }
    if plain.url == tls.url {
        return Ok((tls.url.scheme() == "https")
            .then(|| format!("both schemes end at {} with 200", tls.url)));
    }
    if !plain.hops.is_empty() || !tls.hops.is_empty() {
        return Ok(None);
    }
    let (Some(a), Some(b)) = (plain.body().await?, tls.body().await?) else {
        return Ok(None);
    };
    Ok((!a.is_empty() && a == b).then(|| {
        format!(
            "http and https both return 200 with identical bodies ({} bytes)",
            a.len()
        )
    }))
}

/// The parts of a GitHub link a rename would change: owner, repository and,
/// for file links, the branch.
fn repository_of(url: &Url) -> Vec<String> {
    let parts: Vec<&str> = url.path().split('/').skip(1).collect();
    let file = matches!(parts.get(2), Some(&("blob" | "tree")));
    parts
        .iter()
        .enumerate()
        .filter(|(i, _)| *i < 2 || (file && *i == 3))
        .map(|(_, part)| part.to_ascii_lowercase())
        .collect()
}

/// [`ask`], once per path. A failure after the time limit is not kept, so that
/// each link that needs the answer is noted as cut short.
async fn api(net: &Net, path: &str) -> ApiAnswer {
    let cell = net
        .api_cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(path.to_owned())
        .or_default()
        .clone();
    let answer = cell.get_or_try_init(|| async {
        match ask(net, path).await {
            Err(why) if net.is_over() => Err(why),
            answer => Ok(answer),
        }
    });
    answer.await.cloned().unwrap_or_else(Err)
}

/// Follows a GitHub API request and parses a 200 answer. A redirect is how
/// GitHub records renames.
async fn ask(net: &Net, path: &str) -> ApiAnswer {
    let base = &net.options().github_api;
    let url = base.join(path).map_err(|e| e.to_string())?;
    let chain = net
        .look_up(&url)
        .await
        .map_err(|e| format!("GitHub API: {e}"))?;
    match chain.status() {
        200 => {}
        404 => return Ok(None),
        status => {
            return Err(format!(
                "GitHub API answered {status} (rate limit or access)"
            ));
        }
    }
    if chain.url.origin() != base.origin() {
        return Err("GitHub API redirected elsewhere".into());
    }
    let redirected = !chain.hops.is_empty();
    let body = chain.body().await.ok().flatten();
    let body = body.ok_or("GitHub API answer unreadable")?;
    let json = serde_json::from_slice(&body).map_err(|_| "GitHub API answer is not JSON")?;
    Ok(Some((redirected, json)))
}

/// A GitHub owner, repository or branch name safe to splice into a path.
fn plain_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Renamed or moved repository, and renamed default branch. The proof is
/// GitHub's own API record plus a direct 200 for the rewritten link.
async fn github(net: &Net, raw: &str, url: &Url) -> Result<Option<Verdict>, String> {
    if url.origin() != net.options().github_web.origin() {
        return Ok(None);
    }
    // Keep the written path for the edit. Compare the whole path because
    // dot segments can leave a repository and come back to the same names.
    let Some(path_start) = raw
        .find("://")
        .and_then(|i| raw[i + 3..].find(['/', '\\', '?', '#']).map(|j| i + 3 + j))
    else {
        return Ok(None);
    };
    let (prefix, tail) = raw.split_at(path_start);
    let (path, suffix) = tail.split_at(tail.find(['?', '#']).unwrap_or(tail.len()));
    if path != url.path() || path.contains("//") {
        return Ok(None);
    }
    let mut parts: Vec<&str> = path.split('/').skip(1).collect();
    if parts.len() < 2 || !plain_segment(parts[0]) || !plain_segment(parts[1]) {
        return Ok(None);
    }
    let old = format!("{}/{}", parts[0], parts[1]);
    let Some((_, repo)) = api(net, &format!("/repos/{old}")).await? else {
        return Ok(None);
    };
    let (Some(full_name), Some(default_branch)) =
        (repo["full_name"].as_str(), repo["default_branch"].as_str())
    else {
        return Err("GitHub API answer names no repository".into());
    };
    let mut evidence = Vec::new();
    if !full_name.eq_ignore_ascii_case(&old) {
        let Some((owner, name)) = full_name
            .split_once('/')
            .filter(|(owner, name)| plain_segment(owner) && plain_segment(name))
        else {
            return Err("GitHub API answer names no repository".into());
        };
        (parts[0], parts[1]) = (owner, name);
        evidence.push(format!("GitHub API: repository {old} is now {full_name}"));
    }
    if parts.len() > 3
        && matches!(parts[2], "blob" | "tree")
        && parts[3] != default_branch
        && plain_segment(parts[3])
        && plain_segment(default_branch)
    {
        let branch = parts[3];
        let lookup = format!("/repos/{}/{}/branches/{branch}", parts[0], parts[1]);
        if let Some((true, record)) = api(net, &lookup).await?
            && record["name"].as_str() == Some(default_branch)
        {
            evidence.push(format!(
                "GitHub API: branch {branch} was renamed to the default branch {default_branch}"
            ));
            parts[3] = default_branch;
        }
    }
    if evidence.is_empty() {
        return Ok(None);
    }
    let path = format!("/{}", parts.join("/"));
    let new = format!("{prefix}{path}{suffix}");
    if !is_safe_url(&new) {
        return Ok(None);
    }
    let target = Url::parse(&new).map_err(|e| e.to_string())?;
    if target.path() != path {
        return Ok(None);
    }
    let answer = net.follow(Method::GET, &target).await;
    match answer.and_then(Chain::settled) {
        Ok(chain) if chain.hops.is_empty() && chain.status() == 200 => {
            evidence.push("the new link returns 200".into());
            Ok(Some(Verdict::Fix {
                new,
                evidence: evidence.join("; "),
            }))
        }
        Ok(_) => Ok(None),
        Err(why) => Err(format!("the new address: {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Options;
    use ComparisonError::{OriginalRequest, OriginalStatus, Proof};
    use std::time::Duration;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

    async fn compared(status: u16, body: &str) -> crate::Report {
        use wiremock::matchers::{method, path};

        let server = MockServer::start().await;
        for (verb, route, code, content) in [
            ("HEAD", "/http/a", 200, ""),
            ("GET", "/http/a", status, body),
            ("GET", "/https/a", 200, "page"),
            ("HEAD", "/https/b", 200, ""),
        ] {
            Mock::given(method(verb))
                .and(path(route))
                .respond_with(ResponseTemplate::new(code).set_body_string(content.to_owned()))
                .expect(1)
                .mount(&server)
                .await;
        }
        let dir = tempfile::tempdir().unwrap();
        // Scans skip .example names. The second link needs no comparison.
        std::fs::write(
            dir.path().join("a.md"),
            "[a](http://127.0.0.1/a)\n[b](https://127.0.0.1/b)",
        )
        .unwrap();
        let options = Options {
            allow_loopback_for_tests: true,
            comparison_server: Some(Url::parse(&server.uri()).unwrap()),
            host_interval: Duration::ZERO,
            ..Options::default()
        };
        let report = crate::run(dir.path(), options).await.unwrap();
        assert_eq!(server.received_requests().await.unwrap().len(), 4);
        report
    }

    #[tokio::test]
    async fn a_missing_page_after_a_good_head_fails_both_checks() {
        for status in [404, 410] {
            let report = compared(status, "").await;
            let text = report.render();
            assert!(text.contains("BROKEN a.md:1"), "{text}");
            assert!(text.contains("200, but GET"), "{text}");
            assert!(text.contains(&status.to_string()), "{text}");
            assert!(report.has_problems()); // check and check --strict both exit 1
            assert_eq!(report.incomplete(), None);
            assert!(crate::fix::changes(&report).is_empty());
        }
    }

    #[tokio::test]
    async fn a_refused_or_failed_get_after_a_good_head_is_unverified() {
        for status in [403, 500] {
            let report = compared(status, "").await;
            let text = report.render();
            assert!(text.contains("UNVERIFIED a.md:1"), "{text}");
            assert!(text.contains("200, but GET"), "{text}");
            assert!(text.contains(&status.to_string()), "{text}");
            assert!(!report.has_problems());
            assert!(report.incomplete().is_some()); // only check --strict fails
        }
        let report = compared(202, "").await;
        assert!(matches!(&report.findings[0].verdict, Verdict::Notice(why)
            if why.contains("without showing the page") && why.contains("202")));
    }

    #[tokio::test]
    async fn a_connection_failure_after_a_good_head_is_inconclusive() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            drop(listener); // Refuse the GET and its retries.
            let mut lines = BufReader::new(&mut socket).lines();
            let request = lines.next_line().await.unwrap().unwrap();
            assert!(request.starts_with("HEAD /http/a "));
            while !lines.next_line().await.unwrap().unwrap().is_empty() {}
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        });
        let options = Options {
            allow_loopback_for_tests: true,
            comparison_server: Some(Url::parse(&base).unwrap()),
            backoff: Duration::ZERO,
            ..Options::default()
        };
        let net = Net::new(options).unwrap();
        let raw = "http://127.0.0.1/a";
        let verdict = external(&net, raw).await;
        let reason = "cannot connect (TCP or TLS failure)";
        assert_eq!(
            verdict,
            Verdict::Unverified(format!(
                "first check: {raw} -> 200, but GET could not confirm it: {reason}"
            ))
        );
        server.await.unwrap();
        assert_eq!(
            external(&net, raw).await,
            Verdict::Unverified(reason.into())
        );
    }

    #[tokio::test]
    async fn without_an_answer_only_a_host_that_is_not_found_is_broken() {
        let server = MockServer::start().await;
        // Nothing listens on this port once the listener is gone.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let net = Net::new(Options {
            allow_loopback_for_tests: true,
            backoff: Duration::ZERO,
            ..Options::default()
        })
        .unwrap();
        for raw in [
            format!("http://127.0.0.1:{port}/a"),
            format!("http://localhost:{port}/a"),
            // The server speaks no TLS.
            format!("{}/a", server.uri().replace("http:", "https:")),
        ] {
            let verdict = external(&net, &raw).await;
            assert!(
                matches!(&verdict, Verdict::Unverified(why) if why.starts_with("cannot connect")),
                "{raw}: {verdict:?}"
            );
        }
        // No such name exists (RFC 6761), also behind a redirect.
        let missing = "http://no-such-host.invalid/a";
        Mock::given(wiremock::matchers::path("/moved"))
            .respond_with(ResponseTemplate::new(301).insert_header("location", missing))
            .mount(&server)
            .await;
        for raw in [missing.to_owned(), format!("{}/moved", server.uri())] {
            let verdict = external(&net, &raw).await;
            assert!(
                matches!(&verdict, Verdict::Broken(why) if why.starts_with("cannot find the host")),
                "{raw}: {verdict:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_confirmed_page_still_needs_matching_bodies_to_upgrade() {
        assert!(compared(200, "other").await.findings.is_empty());
        let report = compared(200, "page").await;
        assert!(matches!(
            &report.findings[0].verdict,
            Verdict::Fix { new, .. } if new == "https://127.0.0.1/a"
        ));
    }

    /// What `http://127.0.0.1/a` gets with these redirects, each with the scheme
    /// and path that it answers. Everything else is a page. `head` tells whether
    /// HEAD shows the redirects too.
    async fn redirected(head: bool, routes: &[(&str, u16, &str)]) -> Verdict {
        use wiremock::matchers::{method, path};

        let server = MockServer::start().await;
        let page = || ResponseTemplate::new(200).set_body_string("page");
        if !head {
            Mock::given(method("HEAD"))
                .respond_with(page())
                .mount(&server)
                .await;
        }
        for (route, status, target) in routes {
            Mock::given(path(*route))
                .respond_with(ResponseTemplate::new(*status).insert_header("location", *target))
                .mount(&server)
                .await;
        }
        Mock::given(any()).respond_with(page()).mount(&server).await;
        let net = Net::new(Options {
            allow_loopback_for_tests: true,
            comparison_server: Some(Url::parse(&server.uri()).unwrap()),
            host_interval: Duration::ZERO,
            ..Options::default()
        })
        .unwrap();
        external(&net, "http://127.0.0.1/a").await
    }

    /// Only GET sends both schemes to another site, with these statuses.
    async fn off_site(statuses: [u16; 2]) -> Verdict {
        let target = "https://127.0.0.2/page";
        let [plain, secure] = statuses;
        redirected(
            false,
            &[("/http/a", plain, target), ("/https/a", secure, target)],
        )
        .await
    }

    #[tokio::test]
    async fn only_a_temporary_redirect_off_site_lets_the_scheme_change() {
        assert_eq!(
            off_site([302, 302]).await,
            Verdict::Fix {
                new: "https://127.0.0.1/a".into(),
                evidence: "both schemes end at https://127.0.0.2/page with 200".into(),
            }
        );
        for statuses in [[301, 301], [308, 308], [301, 302], [302, 301]] {
            let verdict = off_site(statuses).await;
            assert!(
                matches!(&verdict, Verdict::Notice(why)
                    if why.contains("changes host or port") && why.contains("127.0.0.2")),
                "{statuses:?}: {verdict:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_link_that_comes_back_and_then_leaves_for_good_keeps_its_scheme() {
        let (out, back) = ("https://127.0.0.2/out", "https://127.0.0.1/back");
        let page = "https://127.0.0.2/page";
        for head in [false, true] {
            for status in [301, 308] {
                for (plain, secure) in [(out, out), (out, page), (page, out)] {
                    let verdict = redirected(
                        head,
                        &[
                            ("/http/a", 302, plain),
                            ("/https/a", 302, secure),
                            ("/https/out", 302, back),
                            ("/https/back", status, page),
                        ],
                    )
                    .await;
                    let trace = format!("302 {out} -> 302 {back} -> {status} {page} -> 200");
                    assert!(
                        matches!(&verdict, Verdict::Notice(why)
                            if why.contains("changes host or port") && why.contains(&trace)),
                        "{head} {plain} {secure}: {verdict:?}"
                    );
                }
            }
            // The site itself never moves for good, whatever the other one does.
            for (next, status) in [(page, 301), (back, 302)] {
                let verdict = redirected(
                    head,
                    &[
                        ("/http/a", 302, out),
                        ("/https/a", 302, out),
                        ("/https/out", status, next),
                        ("/https/back", 302, page),
                    ],
                )
                .await;
                assert_eq!(
                    verdict,
                    Verdict::Fix {
                        new: "https://127.0.0.1/a".into(),
                        evidence: format!("both schemes end at {page} with 200"),
                    }
                );
            }
        }
    }

    #[tokio::test]
    async fn an_upgrade_says_when_the_page_moved_to_another_path() {
        let page = "https://127.0.0.1/new";
        for (head, status) in [(false, 301), (false, 308), (true, 301), (true, 308)] {
            assert_eq!(
                redirected(
                    head,
                    &[("/http/a", status, page), ("/https/a", status, page)]
                )
                .await,
                Verdict::Fix {
                    new: "https://127.0.0.1/a".into(),
                    evidence: format!(
                        "both schemes end at {page} with 200; \
                         both end at another path, so check that address"
                    ),
                }
            );
        }
        // The same page, as the rule for permanent redirects sees it.
        for page in ["https://127.0.0.1/a", "https://127.0.0.1/a/"] {
            let mut routes = vec![("/http/a", 302, page)];
            if page.ends_with('/') {
                routes.push(("/https/a", 302, page));
            }
            assert_eq!(
                redirected(true, &routes).await,
                Verdict::Fix {
                    new: "https://127.0.0.1/a".into(),
                    evidence: format!("both schemes end at {page} with 200"),
                }
            );
        }
        assert_eq!(
            redirected(true, &[]).await,
            Verdict::Fix {
                new: "https://127.0.0.1/a".into(),
                evidence: "http and https both return 200 with identical bodies (4 bytes)".into(),
            }
        );
    }

    #[tokio::test]
    async fn a_temporary_redirect_to_the_front_page_is_no_proof_for_https() {
        let front = "https://127.0.0.1/";
        for head in [false, true] {
            for (plain, secure) in [(302, 302), (303, 301), (301, 307)] {
                let routes = [("/http/a", plain, front), ("/https/a", secure, front)];
                let verdict = redirected(head, &routes).await;
                let status = if plain == 301 { secure } else { plain };
                let trace = format!("127.0.0.1/a -> {status} {front} -> 200");
                assert!(
                    matches!(&verdict, Verdict::Notice(why)
                        if why.contains("front page") && why.contains(&trace)),
                    "{head} {plain} {secure}: {verdict:?}"
                );
            }
            // Another deep page does not stop the repair.
            let deep = "https://127.0.0.1/new";
            let verdict =
                redirected(head, &[("/http/a", 302, deep), ("/https/a", 302, deep)]).await;
            assert!(matches!(verdict, Verdict::Fix { .. }), "{verdict:?}");
        }
    }

    #[tokio::test]
    async fn a_comparison_without_a_request_is_not_an_answer() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_string("page"))
            .mount(&server)
            .await;
        let plain = Url::parse(&server.uri()).unwrap();
        let secure = Url::parse(&server.uri().replace("http:", "https:")).unwrap();
        let options = Options {
            allow_loopback_for_tests: true,
            backoff: Duration::ZERO,
            ..Options::default()
        };
        // The server has no https, so there is nothing to repair.
        let net = Net::new(options.clone()).unwrap();
        assert_eq!(compare(&net, &plain, &secure).await, Ok(None));

        let net = Net::new(Options {
            time_limit: Duration::ZERO,
            ..options.clone()
        })
        .unwrap();
        let late = compare(&net, &plain, &secure).await;
        assert_eq!(late, Err(OriginalRequest(Failure::OutOfTime)));

        // Ten requests to https without an answer, and it is not asked again.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let silent = format!("https://{}/", silent.local_addr().unwrap());
        let silent = Url::parse(&silent).unwrap();
        let net = Net::new(Options {
            timeout: Duration::from_millis(300),
            ..options
        })
        .unwrap();
        for _ in 0..4 {
            net.probe(&silent).await.unwrap_err();
        }
        let quiet = compare(&net, &plain, &silent).await;
        assert_eq!(quiet, Err(Proof(Failure::Silent)));
    }

    #[tokio::test]
    async fn a_comparison_with_an_unclear_answer_is_not_an_answer() {
        let server = MockServer::start().await;
        let page = |name: &str, answer| {
            Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path(name))
                .respond_with(answer)
                .mount(&server)
        };
        page("/", ResponseTemplate::new(200)).await;
        page("/429", ResponseTemplate::new(429)).await;
        page("/503", ResponseTemplate::new(503)).await;
        page("/403", ResponseTemplate::new(403)).await;
        page("/404", ResponseTemplate::new(404)).await;
        page("/410", ResponseTemplate::new(410)).await;
        page("/301", ResponseTemplate::new(301)).await;
        page("/202", ResponseTemplate::new(202)).await;
        let late = ResponseTemplate::new(200).set_delay(Duration::from_secs(60));
        page("/late", late).await;
        let options = Options {
            allow_loopback_for_tests: true,
            backoff: Duration::ZERO,
            ..Options::default()
        };
        let net = Net::new(Options {
            timeout: Duration::from_millis(500),
            ..options.clone()
        })
        .unwrap();
        let plain = Url::parse(&server.uri()).unwrap();
        for (name, expected) in [
            ("/429", Err(Failure::Unclear(429))),
            ("/503", Err(Failure::Unclear(503))),
            ("/late", Err(Failure::Timeout)),
            ("/403", Err(Failure::Unclear(403))),
            ("/301", Err(Failure::BadRedirect)),
            ("/202", Err(Failure::Unclear(202))),
            ("/404", Ok(None)),
            ("/410", Ok(None)),
        ] {
            let secure = plain.join(name).unwrap();
            assert_eq!(
                compare(&net, &plain, &secure).await,
                expected.map_err(Proof),
                "{name}"
            );
        }
        // Nothing listens there. `http` answered a moment ago, so for `http` that
        // is no answer, and for `https` it means that there is none. Windows needs
        // two seconds to say so, hence the usual timeout.
        let patient = Net::new(options).unwrap();
        let gone = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr());
        let gone = Url::parse(&format!("http://{}", gone.unwrap())).unwrap();
        let no_http = compare(&patient, &gone, &plain).await;
        assert_eq!(no_http, Err(OriginalRequest(Failure::Unreachable)));
        assert_eq!(compare(&patient, &plain, &gone).await, Ok(None));
        let missing = plain.join("/404").unwrap();
        assert!(matches!(
            compare(&patient, &missing, &gone).await,
            Err(OriginalStatus(404, _))
        ));
        // The first answer asks for a pause, so `https` is not requested.
        let pause = ResponseTemplate::new(429).insert_header("retry-after", "3600");
        page("/pause", pause).await;
        let paused = compare(&net, &plain.join("/pause").unwrap(), &plain).await;
        assert!(matches!(paused, Err(OriginalStatus(429, _))));
        assert_eq!(net.probe(&plain).await.unwrap_err(), Failure::RateLimited);
    }

    #[tokio::test]
    async fn a_page_that_does_not_arrive_whole_is_not_an_answer() {
        use std::io::{Read, Write};
        // The start of a page. Then nothing for `/late`, or the end of the connection.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let part = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for stream in listener.incoming() {
                let (mut stream, mut request) = (stream.unwrap(), [0; 1024]);
                let read = stream.read(&mut request).unwrap_or(0);
                let start = b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\npa";
                stream.write_all(start).unwrap();
                if request[..read].starts_with(b"GET /late") {
                    open.push(stream);
                }
            }
        });
        let server = MockServer::start().await;
        let page = |name: &str, body: Vec<u8>| {
            Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path(name))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
                .mount(&server)
        };
        page("/whole", b"page".to_vec()).await;
        page("/large", vec![b'a'; 2 * 1024 * 1024 + 1]).await;
        let net = Net::new(Options {
            allow_loopback_for_tests: true,
            backoff: Duration::ZERO,
            timeout: Duration::from_secs(2),
            ..Options::default()
        })
        .unwrap();
        let url = |base: &str, name: &str| Url::parse(&format!("{base}{name}")).unwrap();
        let whole = url(&server.uri(), "/whole");
        for (other, expected) in [
            (url(&part, "/late"), Err(Failure::Timeout)),
            (url(&part, "/broken"), Err(Failure::Timeout)),
            // Larger than the limit is an answer: there is no repair.
            (url(&server.uri(), "/large"), Ok(None)),
        ] {
            let sides = [(&whole, &other), (&other, &whole)];
            for (plain, secure) in sides {
                let found = compare(&net, plain, secure).await;
                assert_eq!(found, expected.clone().map_err(Proof), "{plain} {secure}");
            }
        }
    }

    #[test]
    fn a_comparison_that_was_not_made_is_named() {
        for why in [Failure::RateLimited, Failure::OutOfTime] {
            let expected = format!("trace, but https was not compared: {why}");
            assert_eq!(not_compared("trace", &why), Verdict::Unverified(expected));
        }
        for why in [
            Failure::Silent,
            Failure::Timeout,
            Failure::Unclear(503),
            Failure::BadRedirect,
        ] {
            let expected = format!("trace, but https was not compared: {why}");
            assert_eq!(not_compared("trace", &why), Verdict::Notice(expected));
        }
    }

    #[tokio::test]
    async fn a_link_whose_https_was_not_compared_is_listed() {
        // Without time left, nothing is requested.
        let net = Net::new(Options {
            allow_loopback_for_tests: true,
            time_limit: Duration::ZERO,
            ..Options::default()
        })
        .unwrap();
        let raw = "http://127.0.0.1/a";
        let url = Url::parse(raw).unwrap();
        let verdict = upgrade(&net, raw, &url, "trace".into()).await;
        assert!(matches!(verdict, Some(Verdict::Unverified(why))
            if why.contains("trace") && why.contains("GET") && why.contains("time limit")));
    }
}
