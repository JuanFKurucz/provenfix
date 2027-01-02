//! The only code that talks to the network.
//!
//! Every request, including every redirect hop, passes the address guard:
//! literal IP hosts are checked here and host names are checked by the DNS
//! resolver that supplies the addresses actually connected to.

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue, LOCATION, RETRY_AFTER};
use reqwest::{Method, Response, StatusCode, redirect};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{OnceCell, Semaphore};
use tokio::time::Instant;
use url::{Host, Url};

const MAX_REDIRECTS: usize = 10;
const MAX_BODY: usize = 2 * 1024 * 1024;
const RETRIES: u32 = 2;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(10);
/// Pause for a host whose quota is spent: longer than any run should take.
const QUOTA_PAUSE: Duration = Duration::from_secs(3600);
/// Requests in a row, retries included, that a host may leave without an answer
/// or answer with 429 before it is left alone. A host that has only answered 429
/// is left alone sooner, when one link has used its retries.
const MAX_REFUSALS: u32 = 10;
const GLOBAL_CONCURRENCY: usize = 32;
const HOST_CONCURRENCY: usize = 8;

/// Settings of a run. The defaults are what the command line uses.
#[derive(Clone)]
pub struct Options {
    /// Links starting with one of these prefixes are neither checked nor changed.
    pub allow: Vec<String>,
    /// Token sent to the origin of `github_api` and nowhere else.
    pub github_token: Option<String>,
    /// Origin of GitHub web links.
    pub github_web: Url,
    /// Origin of the GitHub REST API.
    pub github_api: Url,
    /// Total time allowed for one request.
    pub timeout: Duration,
    /// Time after which a run starts no new request.
    pub time_limit: Duration,
    /// First retry delay; doubles on each further retry.
    pub backoff: Duration,
    /// Minimum spacing between two requests to the same host.
    pub host_interval: Duration,
    /// Lets tests reach a mock server. The command line cannot set it.
    pub allow_loopback_for_tests: bool,
    #[cfg(test)]
    pub(crate) comparison_server: Option<Url>,
}

impl Default for Options {
    fn default() -> Self {
        #[allow(clippy::expect_used)]
        let constant = |s: &str| Url::parse(s).expect("constant URL");
        Self {
            allow: Vec::new(),
            github_token: None,
            github_web: constant("https://github.com"),
            github_api: constant("https://api.github.com"),
            timeout: Duration::from_secs(20),
            time_limit: Duration::from_secs(15 * 60),
            backoff: Duration::from_millis(500),
            host_interval: Duration::from_millis(50),
            allow_loopback_for_tests: false,
            #[cfg(test)]
            comparison_server: None,
        }
    }
}

/// Whether an address is on the public internet. Cloud metadata, private,
/// loopback, link-local, carrier-grade NAT and reserved ranges are not.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b == 18 || b == 19))
        // Azure's platform endpoint sits in public address space.
        || ip == Ipv4Addr::new(168, 63, 129, 16))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // Only global unicast, minus the blocks that tunnel to or document others.
    (s[0] & 0xe000) == 0x2000
        && !(s[0] == 0x2001 && s[1] < 0x0200)
        && !(s[0] == 0x2001 && s[1] == 0x0db8)
        && s[0] != 0x2002
        && !(s[0] == 0x3fff && s[1] < 0x1000)
}

fn permitted(ip: IpAddr, allow_loopback: bool) -> bool {
    is_public(ip) || (allow_loopback && ip.is_loopback())
}

/// Host names the resolver refused. The HTTP client hides resolver errors, so
/// this is how a refusal is told apart from an ordinary lookup failure.
type Refused = Arc<Mutex<HashSet<String>>>;

struct GuardedResolver {
    allow_loopback: bool,
    refused: Refused,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let allow = self.allow_loopback;
        let refused = self.refused.clone();
        Box::pin(async move {
            let found: Vec<SocketAddr> =
                tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            // One private answer taints the name.
            if found.iter().any(|a| !permitted(a.ip(), allow)) {
                lock(&refused).insert(name.as_str().to_owned());
                return Err("address is not public".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a request produced no response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The security policy refused the URL or the address behind it.
    Blocked(&'static str),
    /// Name resolution, connection or TLS failed.
    Unreachable,
    /// No answer in time, or the exchange broke off.
    Timeout,
    /// More redirects than allowed, or a redirect without a usable target.
    BadRedirect,
    /// The host asked to be left alone for longer than a run waits.
    RateLimited,
    /// Earlier requests to the host got no answer.
    Silent,
    /// The run reached its time limit.
    OutOfTime,
    /// An answer that neither shows a page nor says that it is gone, such as
    /// 403, 429 or 503.
    Unclear(u16),
}

impl Failure {
    /// The kind of gap that this failure leaves.
    pub(crate) fn gap(&self) -> Gap {
        match self {
            Self::RateLimited | Self::Unclear(429) => Gap::RateLimit,
            Self::Unreachable | Self::Timeout | Self::Silent => Gap::NoAnswer,
            Self::OutOfTime => Gap::TimeLimit,
            // A blocked address is listed as `BLOCKED`, so it is not counted.
            Self::Unclear(_) | Self::Blocked(_) => Gap::UnclearAnswer,
            Self::BadRedirect => Gap::BadRedirect,
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Blocked(why) => why,
            Self::Unreachable => "cannot connect (DNS, TCP or TLS failure)",
            Self::Timeout => "timed out or connection broke off",
            Self::BadRedirect => "redirect loop or invalid redirect",
            Self::RateLimited => "not requested: the host is rate limiting",
            Self::Silent => "not checked: the host did not answer earlier requests",
            Self::OutOfTime => "not checked: the run reached its time limit",
            Self::Unclear(status) => return write!(f, "answered {status}"),
        })
    }
}

/// One redirect: the status that caused it and where it pointed.
#[derive(Debug, Clone)]
pub struct Hop {
    /// Redirect status code.
    pub status: u16,
    /// Resolved `Location`.
    pub to: Url,
}

/// A request followed to its final response.
#[derive(Debug)]
pub struct Chain {
    /// Redirects taken, in order.
    pub hops: Vec<Hop>,
    /// URL that gave the final response.
    pub url: Url,
    /// Final response; its body has not been read.
    pub response: Response,
}

impl Chain {
    /// Final status code.
    pub fn status(&self) -> u16 {
        self.response.status().as_u16()
    }

    /// Refuses an answer that says nothing about the page. A 202 can be one: some
    /// hosts send it, without the page, to a program.
    pub(crate) fn settled(self) -> Result<Self, Failure> {
        match self.status() {
            200 | 404 | 410 => Ok(self),
            status => Err(Failure::Unclear(status)),
        }
    }

    /// Whether every step is a permanent redirect, so the chain may justify a
    /// rewrite and has to be confirmed with `GET`.
    fn could_prove(&self) -> bool {
        !self.hops.is_empty() && self.hops.iter().all(|h| matches!(h.status, 301 | 308))
    }

    /// Human-readable trace, for evidence.
    pub fn trace(&self, start: &str) -> String {
        let mut out = start.to_owned();
        for hop in &self.hops {
            out.push_str(&format!(" -> {} {}", hop.status, hop.to));
        }
        format!("{out} -> {}", self.status())
    }

    /// Reads the body, or `None` if it is larger than the limit. A body that
    /// does not arrive whole is a failure.
    pub async fn body(mut self) -> Result<Option<Vec<u8>>, Failure> {
        let mut body = Vec::new();
        loop {
            match self.response.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_BODY => {
                    body.extend_from_slice(&chunk);
                }
                Ok(Some(_)) => return Ok(None),
                Ok(None) => return Ok(Some(body)),
                Err(_) => return Err(Failure::Timeout),
            }
        }
    }
}

/// Why the check of an address was inconclusive, in the order of the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Gap {
    RateLimit,
    NoAnswer,
    TimeLimit,
    UnclearAnswer,
    BadRedirect,
    LocalName,
}

impl std::fmt::Display for Gap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::RateLimit => "rate limit",
            Self::NoAnswer => "no answer",
            Self::TimeLimit => "time limit",
            Self::UnclearAnswer => "unclear answer",
            Self::BadRedirect => "redirect loop or invalid redirect",
            Self::LocalName => "name of a local network",
        })
    }
}

tokio::task_local! {
    /// Whether the time limit stopped a request of the current link.
    static CUT: Cell<bool>;
    /// Why the current link is inconclusive, if it is.
    static GAP: Cell<Option<Gap>>;
}

pub(crate) fn note_gap(gap: Gap) {
    // Outside of `noting_cuts` nothing is counted.
    let _ = GAP.try_with(|noted| noted.set(Some(gap)));
}

/// Runs the check of one link, and tells whether the time limit stopped any of
/// its requests, which does not depend on what the check makes of the failure,
/// and what [`note_gap`] was told last.
pub(crate) async fn noting_cuts<T>(check: impl Future<Output = T>) -> (T, bool, Option<Gap>) {
    let watched = async {
        let result = check.await;
        (result, CUT.with(Cell::get), GAP.with(Cell::get))
    };
    let cut = CUT.scope(Cell::new(false), watched);
    GAP.scope(Cell::new(None), cut).await
}

struct HostGate {
    slots: Semaphore,
    next: Mutex<Instant>,
    /// Without and with the token, which have separate quotas.
    paused_until: [Mutex<Option<Instant>>; 2],
    /// Requests without an answer since the last answer, for each port: many
    /// hosts have `http` or `https` only, or another port that is closed off.
    unanswered: Mutex<HashMap<Option<u16>, u32>>,
    /// Answers with status 429 since the last other answer, without and with
    /// the token.
    limited: [AtomicU32; 2],
    /// Whether any answer had another status than 429, without and with the token.
    useful: [AtomicBool; 2],
}

/// Guarded HTTP client with retries and per-host rate limits.
pub struct Net {
    client: reqwest::Client,
    options: Options,
    deadline: Instant,
    global: Semaphore,
    hosts: Mutex<HashMap<String, Arc<HostGate>>>,
    refused: Refused,
    /// One answer per GitHub API path, so each repository is asked about once.
    pub(crate) api_cache: Mutex<HashMap<String, Arc<OnceCell<ApiAnswer>>>>,
}

/// A parsed GitHub API answer: whether it redirected, and the JSON. `None`
/// means not found.
pub(crate) type ApiAnswer = Result<Option<(bool, serde_json::Value)>, String>;

impl Net {
    /// Builds the client. Proxies from the environment are ignored on purpose:
    /// a proxy would resolve names itself and bypass the address guard.
    pub fn new(options: Options) -> Result<Self, crate::Error> {
        let refused = Refused::default();
        let client = reqwest::Client::builder()
            .user_agent(concat!("provenfix/", env!("CARGO_PKG_VERSION")))
            .redirect(redirect::Policy::none())
            .referer(false)
            .no_proxy()
            .connect_timeout(options.timeout.min(Duration::from_secs(10)))
            .timeout(options.timeout)
            .dns_resolver(Arc::new(GuardedResolver {
                allow_loopback: options.allow_loopback_for_tests,
                refused: refused.clone(),
            }))
            .build()?;
        Ok(Self {
            client,
            deadline: Instant::now() + options.time_limit,
            options,
            global: Semaphore::new(GLOBAL_CONCURRENCY),
            hosts: Mutex::new(HashMap::new()),
            refused,
            api_cache: Mutex::default(),
        })
    }

    /// The settings this client was built with.
    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Whether the time limit was reached, so that no request starts any more.
    pub(crate) fn is_over(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Checks that need no network: scheme, credentials, literal addresses.
    fn guard(&self, url: &Url) -> Result<(), Failure> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Failure::Blocked("scheme is not http or https"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Failure::Blocked("URL carries credentials"));
        }
        let literal = match url.host() {
            Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
            Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
            Some(Host::Domain(_)) => return Ok(()),
            None => return Err(Failure::Blocked("URL has no host")),
        };
        if permitted(literal, self.options.allow_loopback_for_tests) {
            Ok(())
        } else {
            Err(Failure::Blocked("address is not public"))
        }
    }

    fn gate(&self, url: &Url) -> Arc<HostGate> {
        lock(&self.hosts)
            .entry(url.host_str().unwrap_or_default().to_owned())
            .or_insert_with(|| {
                Arc::new(HostGate {
                    slots: Semaphore::new(HOST_CONCURRENCY),
                    next: Mutex::new(Instant::now()),
                    paused_until: Default::default(),
                    unanswered: Default::default(),
                    limited: Default::default(),
                    useful: Default::default(),
                })
            })
            .clone()
    }

    /// One request without following redirects, retried with backoff on
    /// rate limiting, gateway errors, timeouts and connection failures.
    async fn once(&self, method: &Method, url: &Url, lookup: bool) -> Result<Response, Failure> {
        // Simulate two hosts and both schemes on one HTTP server in tests.
        #[cfg(test)]
        let mock = self
            .options
            .comparison_server
            .as_ref()
            .filter(|_| {
                matches!(url.host_str(), Some("127.0.0.1" | "127.0.0.2")) && url.port().is_none()
            })
            .map(|base| {
                base.join(&format!("/{}{}", url.scheme(), url.path()))
                    .unwrap()
            });
        #[cfg(test)]
        let url = mock.as_ref().unwrap_or(url);
        self.guard(url)?;
        let gate = self.gate(url);
        let token = if lookup {
            self.authorization(url)
        } else {
            None
        };
        let port = url.port_or_known_default();
        let limited = &gate.limited[usize::from(token.is_some())];
        let useful = &gate.useful[usize::from(token.is_some())];
        let paused_until = &gate.paused_until[usize::from(token.is_some())];
        // Answers with 429 to this request and its retries.
        let mut refusals = 0;
        let left_alone = || {
            if lock(paused_until).is_some_and(|until| Instant::now() < until) {
                return Err(Failure::RateLimited);
            }
            if lock(&gate.unanswered).get(&port) >= Some(&MAX_REFUSALS) {
                return Err(Failure::Silent);
            }
            Ok(())
        };
        let mut attempt = 0;
        loop {
            let outcome = {
                // Host first, so a slow host does not hold global slots.
                let _host = gate.slots.acquire().await;
                // A refused request takes no turn.
                left_alone()?;
                let start = {
                    let mut next = lock(&gate.next);
                    let start = (*next).max(Instant::now());
                    *next = start + self.options.host_interval;
                    start
                };
                // Many links to one host can queue beyond the end of the run.
                tokio::time::sleep_until(start.min(self.deadline)).await;
                let _global = self.global.acquire().await;
                // Again after the last wait, in which other answers can arrive.
                left_alone()?;
                if self.is_over() {
                    // The only place that refuses a request for its time.
                    let _ = CUT.try_with(|cut| cut.set(true));
                    return Err(Failure::OutOfTime);
                }
                // crates.io, among others, answers 404 unless HTML is accepted.
                let mut request = self
                    .client
                    .request(method.clone(), url.clone())
                    .header(ACCEPT, "text/html,application/json;q=0.9,*/*;q=0.8");
                if let Some(value) = &token {
                    request = request.header(AUTHORIZATION, value);
                }
                let outcome = request.send().await.map_err(|e| classify(&e));
                // Counted before the next request gets its turn.
                match &outcome {
                    Ok(response) => {
                        lock(&gate.unanswered).remove(&port);
                        if response.status() != StatusCode::TOO_MANY_REQUESTS {
                            limited.store(0, Ordering::Relaxed);
                            useful.store(true, Ordering::Relaxed);
                        } else {
                            refusals += 1;
                            let in_a_row = limited.fetch_add(1, Ordering::Relaxed) + 1;
                            // A short limit ends during the retries of a link, which
                            // wait longer each time. If the host gave another answer
                            // before, the limit may be for this address only.
                            let only_refuses =
                                refusals > RETRIES && !useful.load(Ordering::Relaxed);
                            if in_a_row >= MAX_REFUSALS || only_refuses {
                                *lock(paused_until) = Some(Instant::now() + QUOTA_PAUSE);
                            }
                        }
                        if let Some(pause) = pause_asked(response) {
                            *lock(paused_until) = Some(Instant::now() + pause);
                            return outcome;
                        }
                    }
                    // Retries count: they wait behind the first request of every
                    // other link, so giving up on one link comes late.
                    Err(Failure::Timeout) => {
                        *lock(&gate.unanswered).entry(port).or_default() += 1;
                    }
                    Err(_) => {}
                }
                outcome
            };
            if outcome.is_err()
                && url
                    .host_str()
                    .is_some_and(|h| lock(&self.refused).contains(h))
            {
                return Err(Failure::Blocked("host resolves to a non-public address"));
            }
            let wait = match &outcome {
                Ok(r) if matches!(r.status().as_u16(), 429 | 502..=504) => {
                    Some(retry_after(r).unwrap_or_default())
                }
                Err(Failure::Timeout | Failure::Unreachable) => Some(Duration::ZERO),
                _ => None,
            };
            match wait {
                Some(asked) if attempt < RETRIES => {
                    tokio::time::sleep(retry_delay(asked, self.options.backoff, attempt)).await;
                    attempt += 1;
                }
                _ => return outcome,
            }
        }
    }

    /// The token header, only for requests to the API origin.
    fn authorization(&self, url: &Url) -> Option<HeaderValue> {
        let token = self.options.github_token.as_deref()?;
        if url.origin() != self.options.github_api.origin() {
            return None;
        }
        let mut value = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
        value.set_sensitive(true);
        Some(value)
    }

    /// Sends `method` to `url` and follows redirects by hand, guarding each hop.
    /// Never sends the token.
    pub async fn follow(&self, method: Method, url: &Url) -> Result<Chain, Failure> {
        self.chain(method, url, false).await
    }

    /// Follows a GitHub API lookup made by provenfix itself. Only these carry
    /// the token; links from documents go through [`Net::follow`].
    pub(crate) async fn look_up(&self, url: &Url) -> Result<Chain, Failure> {
        self.chain(Method::GET, url, true).await
    }

    async fn chain(&self, method: Method, url: &Url, lookup: bool) -> Result<Chain, Failure> {
        let mut url = url.clone();
        url.set_fragment(None);
        let mut hops = Vec::new();
        loop {
            let response = self.once(&method, &url, lookup).await?;
            let status = response.status();
            if !matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) {
                return Ok(Chain {
                    hops,
                    url,
                    response,
                });
            }
            if hops.len() == MAX_REDIRECTS {
                return Err(Failure::BadRedirect);
            }
            let to = response
                .headers()
                .get(LOCATION)
                .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
                .and_then(|v| url.join(v).ok())
                .ok_or(Failure::BadRedirect)?;
            hops.push(Hop {
                status: status.as_u16(),
                to: to.clone(),
            });
            url = to;
            url.set_fragment(None);
        }
    }

    /// `HEAD` first. All but a 200 is confirmed with `GET`, and so is a permanent
    /// redirect.
    /// A host that did not answer, or is rate limiting, is not asked a second
    /// way.
    pub async fn probe(&self, url: &Url) -> Result<Chain, Failure> {
        match self.follow(Method::HEAD, url).await {
            Ok(chain)
                if chain.status() == 429 || (chain.status() == 200 && !chain.could_prove()) =>
            {
                Ok(chain)
            }
            Err(failure) if failure != Failure::BadRedirect => Err(failure),
            _ => self.follow(Method::GET, url).await,
        }
    }
}

/// How long to sleep before a retry. The server's `Retry-After` is honoured
/// only up to [`MAX_RETRY_AFTER`]: a hostile host must not stall the run.
fn retry_delay(asked: Duration, backoff: Duration, attempt: u32) -> Duration {
    asked.min(MAX_RETRY_AFTER).max(backoff * (1 << attempt))
}

/// How long to leave a host alone, when it asks for more than a retry can wait.
fn pause_asked(response: &Response) -> Option<Duration> {
    let status = response.status().as_u16();
    let spent = response
        .headers()
        .get("x-ratelimit-remaining")
        .is_some_and(|v| v == "0");
    pause_for(status, spent, retry_after(response))
}

/// The decision of [`pause_asked`]. The pause is capped: an absurd value must
/// not overflow the clock.
fn pause_for(status: u16, quota_spent: bool, asked: Option<Duration>) -> Option<Duration> {
    match asked {
        Some(asked) if matches!(status, 403 | 429 | 503) && asked > MAX_RETRY_AFTER => {
            Some(asked.min(QUOTA_PAUSE))
        }
        _ => (quota_spent && matches!(status, 403 | 429)).then_some(QUOTA_PAUSE),
    }
}

fn retry_after(response: &Response) -> Option<Duration> {
    let value = response.headers().get(RETRY_AFTER)?.to_str().ok()?;
    value.trim().parse().ok().map(Duration::from_secs)
}

fn classify(error: &reqwest::Error) -> Failure {
    if error.is_connect() && !error.is_timeout() {
        Failure::Unreachable
    } else {
        Failure::Timeout
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn links_do_not_use_up_the_quota_of_lookups() {
        let server = MockServer::start().await;
        let spent = ResponseTemplate::new(403).insert_header("x-ratelimit-remaining", "0");
        Mock::given(wiremock::matchers::path("/spent"))
            .respond_with(spent)
            .mount(&server)
            .await;
        let base = Url::parse(&server.uri()).unwrap();
        let net = Net::new(Options {
            allow_loopback_for_tests: true,
            host_interval: Duration::ZERO,
            github_api: base.clone(),
            github_token: Some("test-token".into()),
            ..Options::default()
        })
        .unwrap();
        let (spent, other) = (base.join("spent").unwrap(), base.join("other").unwrap());
        assert_eq!(net.follow(Method::GET, &spent).await.unwrap().status(), 403);
        assert!(net.follow(Method::GET, &other).await.is_err());
        assert_eq!(net.look_up(&other).await.unwrap().status(), 404);
        // The quota of the lookups pauses them in the same way.
        assert_eq!(net.look_up(&spent).await.unwrap().status(), 403);
        assert!(net.look_up(&other).await.is_err());
    }

    #[tokio::test]
    async fn answers_429_to_links_do_not_pause_lookups() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(429))
            .mount(&server)
            .await;
        let base = Url::parse(&server.uri()).unwrap();
        let net = Net::new(Options {
            allow_loopback_for_tests: true,
            backoff: Duration::ZERO,
            host_interval: Duration::ZERO,
            github_api: base.clone(),
            github_token: Some("test-token".into()),
            ..Options::default()
        })
        .unwrap();
        assert_eq!(net.follow(Method::GET, &base).await.unwrap().status(), 429);
        // A link that used its retries pauses the host for links only.
        for _ in 0..2 {
            let failure = net.follow(Method::GET, &base).await.unwrap_err();
            assert_eq!(failure, Failure::RateLimited);
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
        assert_eq!(net.look_up(&base).await.unwrap().status(), 429);
    }

    /// Each turn is a minute apart, and a refusal must not take one.
    #[tokio::test]
    async fn a_host_that_is_left_alone_is_refused_without_a_wait() {
        let server = MockServer::start().await;
        let wait = ResponseTemplate::new(429).insert_header("retry-after", "600");
        Mock::given(any()).respond_with(wait).mount(&server).await;
        let url = Url::parse(&server.uri()).unwrap();
        for expected in [Failure::RateLimited, Failure::Silent] {
            let net = Net::new(Options {
                allow_loopback_for_tests: true,
                host_interval: Duration::from_secs(60),
                ..Options::default()
            })
            .unwrap();
            assert_eq!(net.probe(&url).await.unwrap().status(), 429);
            if expected == Failure::Silent {
                let gate = net.gate(&url);
                *lock(&gate.paused_until[0]) = None;
                lock(&gate.unanswered).insert(url.port(), MAX_REFUSALS);
            }
            for _ in 0..20 {
                let refused = tokio::time::timeout(Duration::from_secs(5), net.probe(&url));
                let refused = refused.await.expect("refused without a wait");
                assert_eq!(refused.unwrap_err(), expected);
            }
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    /// The second request waits for its turn while the first one is refused.
    #[tokio::test]
    async fn a_request_that_waited_sees_that_the_host_is_left_alone() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(429))
            .mount(&server)
            .await;
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let options = Options {
            allow_loopback_for_tests: true,
            backoff: Duration::ZERO,
            host_interval: Duration::ZERO,
            timeout: Duration::from_millis(500),
            ..Options::default()
        };
        let limited = Url::parse(&server.uri()).unwrap();
        let quiet = Url::parse(&format!("http://{}/", silent.local_addr().unwrap())).unwrap();
        for (url, expected) in [(&limited, Failure::RateLimited), (&quiet, Failure::Silent)] {
            let net = Net::new(options.clone()).unwrap();
            // Nine in a row, and one place left for a request.
            let gate = net.gate(url);
            gate.limited[0].store(MAX_REFUSALS - 1, Ordering::Relaxed);
            lock(&gate.unanswered).insert(url.port(), MAX_REFUSALS - 1);
            let others = net.global.acquire_many(GLOBAL_CONCURRENCY as u32 - 1);
            let _others = others.await.unwrap();
            let get = || net.follow(Method::GET, url);
            let (first, second) = tokio::join!(get(), get());
            assert_eq!(first.unwrap_err(), expected);
            assert_eq!(second.unwrap_err(), expected);
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        silent.set_nonblocking(true).unwrap();
        let connections = std::iter::from_fn(|| silent.accept().ok()).count();
        assert_eq!(connections, 1);
    }

    #[tokio::test]
    async fn only_a_name_of_a_local_network_gets_no_request() {
        for (url, requested) in [
            ("http://jenkins/", false),
            ("http://NAS:8080/x", false),
            ("https://wiki./x", false),
            ("https://https://a.b/c", true),
            ("http://www/x", true),
            ("http://www./x", true),
            ("http://localhost/x", true),
            ("http://localhost./x", true),
        ] {
            let net = Net::new(Options {
                backoff: Duration::ZERO,
                host_interval: Duration::ZERO,
                timeout: Duration::from_secs(1),
                ..Options::default()
            })
            .unwrap();
            crate::prove::external(&net, url).await;
            // A host is listed right before its first request.
            assert_eq!(!lock(&net.hosts).is_empty(), requested, "{url}");
        }
    }

    #[test]
    fn retry_after_cannot_stall_a_retry() {
        let backoff = Duration::from_millis(500);
        let huge = Duration::from_secs(u64::MAX);
        assert_eq!(retry_delay(huge, backoff, 1), MAX_RETRY_AFTER);
        assert_eq!(
            retry_delay(Duration::from_secs(3), backoff, 0),
            Duration::from_secs(3)
        );
        assert_eq!(
            retry_delay(Duration::ZERO, backoff, 1),
            Duration::from_secs(1)
        );
    }

    #[test]
    fn pauses_are_capped() {
        let huge = Some(Duration::from_secs(u64::MAX));
        for status in [403, 429, 503] {
            assert_eq!(pause_for(status, false, huge), Some(QUOTA_PAUSE));
        }
        assert_eq!(pause_for(502, false, huge), None);
        assert_eq!(pause_for(429, false, Some(Duration::from_secs(5))), None);
        assert_eq!(pause_for(403, true, None), Some(QUOTA_PAUSE));
        // The clock must be able to represent the pause.
        assert!(Instant::now().checked_add(QUOTA_PAUSE).is_some());
    }

    #[tokio::test]
    async fn a_hostile_retry_after_does_not_panic() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(
                ResponseTemplate::new(429).insert_header("retry-after", u64::MAX.to_string()),
            )
            .mount(&server)
            .await;
        let net = Net::new(Options {
            allow_loopback_for_tests: true,
            backoff: Duration::from_millis(1),
            host_interval: Duration::ZERO,
            ..Options::default()
        })
        .unwrap();
        let url = Url::parse(&server.uri()).unwrap();
        assert_eq!(net.probe(&url).await.unwrap().status(), 429);
        assert_eq!(net.probe(&url).await.unwrap_err(), Failure::RateLimited);
    }
}
