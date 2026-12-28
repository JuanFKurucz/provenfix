//! The rules that turn an external link into a fix. Each rule either produces
//! a replacement together with its evidence, or nothing.

use crate::Verdict;
use crate::net::{ApiAnswer, Chain, Failure, Net};
use reqwest::Method;
use std::sync::PoisonError;
use url::Url;

const MAX_URL: usize = 2048;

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

/// Whether two addresses name the same page: the same path, apart from letter
/// case, slashes at the ends, `index.html` and `.html`. A site root says
/// nothing, so there the host must be the same too, apart from `www.`.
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
    let host = |url: &Url| {
        let host = url.host_str().unwrap_or_default();
        host.strip_prefix("www.").unwrap_or(host).to_owned()
    };
    let page_a = page(a);
    page_a == page(b) && (!page_a.is_empty() || host(a) == host(b))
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
        Err(f @ Failure::Blocked(_)) => return Verdict::Blocked(f.to_string()),
        Err(
            // A browser with cookies may get out of a redirect loop.
            f @ (Failure::Timeout
            | Failure::RateLimited
            | Failure::Silent
            | Failure::OutOfTime
            | Failure::BadRedirect),
        ) => {
            return Verdict::Unverified(f.to_string());
        }
        Err(f) => return Verdict::Broken(f.to_string()),
    };
    let (status, moved) = (chain.status(), !chain.hops.is_empty());
    let permanently_moved =
        moved && status == 200 && chain.hops.iter().all(|h| matches!(h.status, 301 | 308));
    // The final request URL omits fragments, but each resolved Location keeps
    // them. Refuse before another repair rule can bypass this evidence.
    if permanently_moved {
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
            Err(note) => api_note = Some(note),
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

    if status == 200
        && url.scheme() == "http"
        && let Some(verdict) = upgrade(net, raw, &url, noted(chain.trace(raw))).await
    {
        return verdict;
    }

    match status {
        200..=299 => match rejected {
            Some(why) => Verdict::Notice(noted(format!(
                "moved permanently, not rewritten: {why}: {}",
                chain.trace(raw)
            ))),
            // A rename that could not be looked up must not pass silently.
            None if api_note.is_some() => Verdict::Notice(noted("redirects elsewhere".into())),
            None => Verdict::Ok,
        },
        404 | 410 => Verdict::Broken(noted(chain.trace(raw))),
        _ => Verdict::Unverified(noted(chain.trace(raw))),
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
        Err(why) => Some(not_compared(&seen, &why)),
    }
}

fn not_compared(seen: &str, why: &Failure) -> Verdict {
    let text = format!("{seen}, but https was not compared: {why}");
    match why {
        // Often the host has no https, and then no run could end complete.
        Failure::Silent | Failure::Timeout | Failure::Busy(_) => Verdict::Notice(text),
        _ => Verdict::Unverified(text),
    }
}

/// Asks for both addresses. An error means that provenfix did not ask, or that
/// the answer may be another one later. A host that refuses the connection has
/// no `https`, so there is no repair.
async fn compare(net: &Net, plain: &Url, secure: &Url) -> Result<Option<String>, Failure> {
    let asked = |answer| match answer {
        Ok(chain) => Ok(Some(chain)),
        Err(Failure::Blocked(_) | Failure::Unreachable | Failure::BadRedirect) => Ok(None),
        Err(why) => Err(why),
    };
    let Some(plain) = asked(net.follow(Method::GET, plain).await)? else {
        return Ok(None);
    };
    let Some(tls) = asked(net.follow(Method::GET, secure).await)? else {
        return Ok(None);
    };
    // Only now: a pause of the host must show in the second request.
    Ok(same_page(plain.settled()?, tls.settled()?).await)
}

/// Evidence that two followed requests show one page: both end at the same
/// `https` address, or both answer directly with identical bodies.
pub async fn same_page(plain: Chain, tls: Chain) -> Option<String> {
    if plain.status() != 200 || tls.status() != 200 {
        return None;
    }
    // Matching final request URLs cannot prove that the browser lands at
    // the same section when either redirect chain introduces a fragment.
    if plain
        .hops
        .iter()
        .chain(&tls.hops)
        .any(|hop| hop.to.fragment().is_some())
    {
        return None;
    }
    if plain.url == tls.url {
        return (tls.url.scheme() == "https")
            .then(|| format!("both schemes end at {} with 200", tls.url));
    }
    if !plain.hops.is_empty() || !tls.hops.is_empty() {
        return None;
    }
    let (a, b) = (plain.body().await?, tls.body().await?);
    (!a.is_empty() && a == b).then(|| {
        format!(
            "http and https both return 200 with identical bodies ({} bytes)",
            a.len()
        )
    })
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
    let body = chain.body().await.ok_or("GitHub API answer unreadable")?;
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
    // Work on the written text so everything else stays byte for byte.
    let Some(path_start) = raw
        .find("://")
        .and_then(|i| raw[i + 3..].find('/').map(|j| i + 3 + j + 1))
    else {
        return Ok(None);
    };
    let (prefix, tail) = raw.split_at(path_start);
    let (path, suffix) = tail.split_at(tail.find(['?', '#']).unwrap_or(tail.len()));
    let mut parts: Vec<&str> = path.split('/').collect();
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
        return Ok(None);
    };
    let mut evidence = Vec::new();
    if !full_name.eq_ignore_ascii_case(&old) {
        let Some((owner, name)) = full_name.split_once('/') else {
            return Ok(None);
        };
        if !plain_segment(owner) || !plain_segment(name) {
            return Ok(None);
        }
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
    let new = format!("{prefix}{}{suffix}", parts.join("/"));
    if !is_safe_url(&new) {
        return Ok(None);
    }
    let target = Url::parse(&new).map_err(|e| e.to_string())?;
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
        // `open-pr.sh` looks for these words: an earlier repair may be valid.
        Err(why) => Err(format!("the new address: {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Options;
    use std::time::Duration;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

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
        assert_eq!(late, Err(Failure::OutOfTime));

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
        assert_eq!(quiet, Err(Failure::Silent));
    }

    #[tokio::test]
    async fn a_comparison_with_a_temporary_answer_is_not_an_answer() {
        let server = MockServer::start().await;
        let page = |name: &str, answer| {
            Mock::given(wiremock::matchers::path(name))
                .respond_with(answer)
                .mount(&server)
        };
        page("/", ResponseTemplate::new(200)).await;
        page("/429", ResponseTemplate::new(429)).await;
        page("/503", ResponseTemplate::new(503)).await;
        page("/404", ResponseTemplate::new(404)).await;
        let late = ResponseTemplate::new(200).set_delay(Duration::from_secs(60));
        page("/late", late).await;
        let net = Net::new(Options {
            allow_loopback_for_tests: true,
            backoff: Duration::ZERO,
            timeout: Duration::from_millis(500),
            ..Options::default()
        })
        .unwrap();
        let plain = Url::parse(&server.uri()).unwrap();
        for (name, expected) in [
            ("/429", Err(Failure::Busy(429))),
            ("/503", Err(Failure::Busy(503))),
            ("/late", Err(Failure::Timeout)),
            ("/404", Ok(None)),
        ] {
            let secure = plain.join(name).unwrap();
            assert_eq!(compare(&net, &plain, &secure).await, expected, "{name}");
        }
        // The first answer asks for a pause, so `https` is not requested.
        let pause = ResponseTemplate::new(429).insert_header("retry-after", "3600");
        page("/pause", pause).await;
        let paused = compare(&net, &plain.join("/pause").unwrap(), &plain).await;
        assert_eq!(paused, Err(Failure::RateLimited));
    }

    #[test]
    fn a_comparison_that_was_not_made_is_named() {
        for why in [Failure::RateLimited, Failure::OutOfTime] {
            let expected = format!("trace, but https was not compared: {why}");
            assert_eq!(not_compared("trace", &why), Verdict::Unverified(expected));
        }
        for why in [Failure::Silent, Failure::Timeout, Failure::Busy(503)] {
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
        let expected = not_compared("trace", &Failure::OutOfTime);
        assert_eq!(verdict, Some(expected));
    }
}
