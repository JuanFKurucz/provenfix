//! Behaviour of whole runs against local mock servers and temporary trees.

use provenfix::net::{Chain, Failure, Net, Options};
use provenfix::prove::{external, judge_target, same_page};
use provenfix::{Report, Verdict, fix, run};
use std::fs;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn options() -> Options {
    Options {
        allow_loopback_for_tests: true,
        backoff: Duration::from_millis(1),
        host_interval: Duration::ZERO,
        timeout: Duration::from_secs(5),
        ..Options::default()
    }
}

fn tree(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (name, content) in files {
        let target = dir.path().join(name);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, content).unwrap();
    }
    dir
}

async fn reply(server: &MockServer, at: &str, response: ResponseTemplate) {
    Mock::given(path(at))
        .respond_with(response)
        .mount(server)
        .await;
}

fn moved(status: u16, to: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).insert_header("location", to)
}

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_string("page")
}

async fn check_one(options: Options, url: &str) -> Verdict {
    let dir = tree(&[("a.md", &format!("[x]({url})\n"))]);
    let report = run(dir.path(), options).await.unwrap();
    report
        .findings
        .first()
        .map_or(Verdict::Ok, |f| f.verdict.clone())
}

#[tokio::test]
async fn permanent_redirects() {
    let s = MockServer::start().await;
    reply(&s, "/new", moved(301, "/New/index.html")).await;
    reply(&s, "/New/index.html", moved(308, "/new.html")).await;
    reply(&s, "/new.html", ok()).await;
    reply(&s, "/old", moved(301, "/new.html")).await;
    reply(&s, "/standard/1619", moved(301, "/standard/2030")).await;
    reply(&s, "/standard/2030", ok()).await;
    reply(&s, "/guide/x", moved(301, "/en/")).await;
    reply(&s, "/en/", ok()).await;
    reply(&s, "/temp", moved(302, "/new.html")).await;
    reply(&s, "/mixed", moved(301, "/temp")).await;
    reply(&s, "/to-root", moved(301, "/")).await;
    reply(&s, "/", ok()).await;
    reply(&s, "/docs/gone", moved(301, "/docs")).await;
    reply(&s, "/docs", ok()).await;
    reply(&s, "/private", moved(301, "/login?next=private")).await;
    reply(&s, "/login", ok()).await;
    reply(&s, "/tracked", moved(301, "/new.html?session=1")).await;
    reply(&s, "/dead", moved(301, "/nowhere")).await;
    reply(&s, "/inject", moved(301, "/new)%20[x](javascript:1")).await;
    let base = s.uri();

    match check_one(options(), &format!("{base}/new")).await {
        Verdict::Fix { new, evidence } => {
            assert_eq!(new, format!("{base}/new.html"));
            assert!(evidence.contains("301") && evidence.contains("308"));
        }
        other => panic!("{other:?}"),
    }
    for fine in ["/new.html", "/temp", "/mixed"] {
        assert_eq!(
            check_one(options(), &format!("{base}{fine}")).await,
            Verdict::Ok,
            "{fine}"
        );
    }
    for refused in [
        "/to-root",
        "/docs/gone",
        "/private",
        "/tracked",
        "/new#part",
        "/old",
        "/standard/1619",
        "/guide/x",
    ] {
        let verdict = check_one(options(), &format!("{base}{refused}")).await;
        assert!(
            matches!(verdict, Verdict::Notice(_)),
            "{refused}: {verdict:?}"
        );
    }
    let dead = check_one(options(), &format!("{base}/dead")).await;
    assert!(matches!(dead, Verdict::Broken(_)), "{dead:?}");
    let inject = check_one(options(), &format!("{base}/inject")).await;
    assert!(!matches!(inject, Verdict::Fix { .. }), "{inject:?}");
}

#[tokio::test]
async fn a_permanent_redirect_off_site_leaves_the_link_alone() {
    let site = MockServer::start().await;
    let other = MockServer::start().await;
    // A different host on the same port. The scanner skips .test names.
    let destination = format!("http://localhost:{}/x", site.address().port());
    Mock::given(path("/x"))
        .and(wiremock::matchers::header(
            "host",
            site.address().to_string(),
        ))
        .respond_with(moved(301, &destination))
        .mount(&site)
        .await;
    reply(&site, "/x", ok()).await;

    // A second port stands for another site, as in the benchmark.
    let port = format!("{}/port", other.uri());
    reply(&site, "/port", moved(301, &port)).await;
    reply(&other, "/port", ok()).await;
    let middle = format!("{}/middle", other.uri());
    reply(&site, "/back", moved(308, &middle)).await;
    let back = format!("{}/back.html", site.uri());
    reply(&other, "/middle", moved(301, &back)).await;
    reply(&site, "/back.html", ok()).await;

    for (path, target) in [("/x", destination), ("/port", port), ("/back", back)] {
        let link = format!("[x]({}{path})\n", site.uri());
        let dir = tree(&[("a.md", &link)]);
        let report = run(dir.path(), options()).await.unwrap();
        let text = report.render();
        assert!(text.contains("NOTE a.md:1"), "{text}");
        assert!(text.contains(&format!("301 {target} -> 200")), "{text}");
        if path == "/back" {
            assert!(text.contains(&middle), "{text}");
        }
        assert_eq!(fix::diff(&fix::changes(&report)), "");
    }
}

#[tokio::test]
async fn an_explicit_rst_target_keeps_its_trailing_underscore() {
    let server = MockServer::start().await;
    reply(&server, "/guide_", moved(301, "/guide_/")).await;
    reply(&server, "/guide_/", ok()).await;
    reply(&server, "/more", ok()).await;
    let base = server.uri();
    let page = format!(".. _guide: {base}/guide_\n\nSee {base}/more.\n");
    let dir = tree(&[("a.rst", &page)]);
    let report = run(dir.path(), options()).await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(requests.iter().any(|r| r.url.path() == "/guide_"));

    fix::write(dir.path(), &fix::changes(&report)).unwrap();
    let after = fs::read_to_string(dir.path().join("a.rst")).unwrap();
    assert_eq!(
        after,
        format!(".. _guide: {base}/guide_/\n\nSee {base}/more.\n")
    );
    let links = provenfix::extract::rst(&after);
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].url, format!("{base}/guide_/"));
    assert_eq!(links[1].url, format!("{base}/more"));
}

#[tokio::test]
async fn permanent_redirect_fragment_yields_no_patch() {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .and(path("/with-fragment"))
        .respond_with(moved(301, "/with-fragment.html"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/with-fragment"))
        .respond_with(moved(301, "/with-fragment.html#section"))
        .mount(&server)
        .await;
    reply(
        &server,
        "/without-fragment",
        moved(301, "/without-fragment/"),
    )
    .await;
    reply(&server, "/without-fragment/", ok()).await;
    reply(&server, "/via-fragment", moved(308, "/middle#section")).await;
    reply(&server, "/middle", moved(301, "/via-fragment.html")).await;
    reply(&server, "/via-fragment.html", ok()).await;
    reply(&server, "/with-fragment.html", ok()).await;
    let base = server.uri();

    for path in ["/with-fragment", "/via-fragment"] {
        let dir = tree(&[("a.md", &format!("[x]({base}{path})\n"))]);
        let report = run(dir.path(), options()).await.unwrap();
        let text = report.render();
        assert!(
            text.contains("not rewritten: the redirect introduces fragment #section"),
            "{text}"
        );
        assert_eq!(fix::diff(&fix::changes(&report)), "");
    }

    let dir = tree(&[("a.md", &format!("[x]({base}/without-fragment)\n"))]);
    let report = run(dir.path(), options()).await.unwrap();
    let patch = fix::diff(&fix::changes(&report));
    assert!(
        patch.contains(&format!("+[x]({base}/without-fragment/)")),
        "{patch}"
    );
}

#[test]
fn redirect_destinations() {
    let judge = |from: &str, to: &str| {
        let (from, to) = (Url::parse(from).unwrap(), Url::parse(to).unwrap());
        judge_target(&from, &to, std::iter::once(&to))
    };
    assert!(judge("https://a.test/x", "http://a.test/y").is_err());
    assert!(judge("https://a.test/x", "https://login.a.test/x").is_err());
    assert!(judge("https://a.test/x", "https://a.test/errors/404.html").is_err());
    assert!(judge("https://a.test/auth/x", "https://a.test/auth/x/").is_ok());
    assert!(judge("http://a.test/x", "https://b.test/x").is_err());
    assert!(judge("https://a.test/x", "https://b.test/x").is_err());
    assert!(judge("https://docs.a.test/x", "https://a.test/x").is_err());
    assert!(judge("https://a.test/x", "https://a.test:8443/x").is_err());
    assert!(judge("https://a.test:8443/x", "https://a.test:9443/x").is_err());
    let from = Url::parse("https://a.test/x").unwrap();
    let away = Url::parse("https://b.test/x").unwrap();
    let back = Url::parse("https://a.test/x.html").unwrap();
    assert!(judge_target(&from, &back, [&away, &back].into_iter()).is_err());
    assert!(judge_target(&from, &away, std::iter::empty()).is_err());
    assert!(judge("https://a.test/x", "https://a.test/y#section").is_err());
    assert_eq!(
        judge("https://a.test/x", "https://a.test/y?a=1"),
        Err("the redirect adds query parameters")
    );
    assert_eq!(
        judge("https://a.test/x?a=1", "https://a.test/y"),
        Err("the redirect drops query parameters")
    );
    assert_eq!(
        judge("https://a.test/x?a=1", "https://a.test/y?a=2"),
        Err("the redirect changes query parameters")
    );
    assert!(judge("https://a.test/x?a=1", "https://a.test/x/?a=1").is_ok());

    for (from, to) in [
        ("http://a.test/x", "https://a.test/x"),
        ("http://a.test:80/x", "https://a.test:443/x"),
        ("http://a.test/x", "https://www.a.test/x"),
        ("http://www.a.test/x", "https://a.test/x"),
        ("https://a.test/x", "https://www.a.test/x"),
        ("https://www.a.test/x", "https://a.test/x"),
        ("https://a.test:8443/x", "https://a.test:8443/x/"),
        ("https://a.test/x", "https://a.test/x.html"),
        ("https://a.test/x.htm", "https://a.test/x/"),
        ("https://a.test/x/", "https://a.test/x/index.html"),
        ("https://a.test/x/index.html", "https://a.test/x/"),
        ("https://a.test/index.html", "https://a.test/"),
        ("https://a.test/Docs/X", "https://a.test/docs/x"),
        ("https://a.test/", "https://www.a.test/index.html"),
    ] {
        assert_eq!(judge(from, to), Ok(()), "{from} {to}");
    }
    for (from, to) in [
        (
            "https://a.test/standard/1619",
            "https://a.test/standard/2030",
        ),
        ("https://a.test/guide/x", "https://a.test/en/"),
        ("https://a.test/guide/x", "https://a.test/guide/"),
        ("https://a.test/guide", "https://a.test/"),
        ("https://a.test/index.html", "https://b.test/"),
        ("https://a.test/x", "https://a.test/en/x"),
        ("https://a.test/latest/x", "https://a.test/v2/x"),
        ("https://a.test/o/r.git", "https://a.test/o/r"),
        ("https://a.test/my-index.html", "https://a.test/my-"),
        ("https://a.test/", "https://b.test/"),
    ] {
        assert_eq!(
            judge(from, to),
            Err("the new address is not shown to be the same page"),
            "{from} {to}"
        );
    }
}

#[tokio::test]
async fn permanent_redirects_that_drop_query_are_refused() {
    let s = MockServer::start().await;
    reply(&s, "/drop-301", moved(301, "/new")).await;
    reply(&s, "/drop-308", moved(308, "/new")).await;
    reply(&s, "/changed", moved(301, "/new?a=2")).await;
    reply(&s, "/keep", moved(301, "/keep.html?a=1")).await;
    reply(&s, "/keep.html", ok()).await;
    reply(&s, "/new", ok()).await;
    let base = s.uri();

    for (from, expected) in [
        ("/drop-301?a=1", "drops query"),
        ("/drop-308?a=1", "drops query"),
        ("/changed?a=1", "changes query"),
    ] {
        let dir = tree(&[("a.md", &format!("[x]({base}{from})\n"))]);
        let report = run(dir.path(), options()).await.unwrap();
        assert_eq!(report.findings.len(), 1, "{from}");
        match &report.findings[0].verdict {
            Verdict::Notice(why) => assert!(why.contains(expected), "{from}: {why}"),
            other => panic!("{from}: {other:?}"),
        }
        let changes = fix::changes(&report);
        assert!(changes.is_empty(), "{from}");
        assert!(fix::diff(&changes).is_empty(), "{from}");
        assert!(!report.has_problems(), "{from}");
        let rendered = report.render();
        assert!(rendered.contains("NOTE"), "{rendered}");
        assert!(rendered.contains(expected), "{rendered}");
        assert!(!rendered.contains("FIX"), "{rendered}");
    }

    let dir = tree(&[("a.md", &format!("[x]({base}/keep?a=1)\n"))]);
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.findings.len(), 1);
    match &report.findings[0].verdict {
        Verdict::Fix { new, evidence } => {
            assert_eq!(*new, format!("{base}/keep.html?a=1"));
            assert!(evidence.contains("301"), "{evidence}");
        }
        other => panic!("{other:?}"),
    }
    let changes = fix::changes(&report);
    assert_eq!(changes.len(), 1);
    let diff = fix::diff(&changes);
    let expected = format!("+[x]({base}/keep.html?a=1)");
    assert!(diff.contains(&expected), "{diff}");
}

#[tokio::test]
async fn statuses_retries_and_head_fallback() {
    let s = MockServer::start().await;
    Mock::given(method("HEAD"))
        .and(path("/no-head"))
        .respond_with(ResponseTemplate::new(405))
        .mount(&s)
        .await;
    reply(&s, "/no-head", ok()).await;
    Mock::given(path("/busy"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
        .up_to_n_times(2)
        .mount(&s)
        .await;
    reply(&s, "/busy", ok()).await;
    reply(&s, "/down", ResponseTemplate::new(503)).await;
    reply(&s, "/loop", moved(301, "/loop")).await;
    let base = s.uri();
    let check = |p: &'static str| check_one(options(), Box::leak(format!("{base}{p}").into()));

    assert_eq!(check("/no-head").await, Verdict::Ok);
    assert_eq!(check("/busy").await, Verdict::Ok);
    assert!(matches!(check("/missing").await, Verdict::Broken(_)));
    assert!(matches!(check("/down").await, Verdict::Unverified(_)));
    assert!(matches!(check("/loop").await, Verdict::Unverified(_)));
    let tries = s.received_requests().await.unwrap();
    let down = tries.iter().filter(|r| r.url.path() == "/down").count();
    assert_eq!(down, 6, "HEAD and GET, each with two retries");
}

#[tokio::test]
async fn a_long_rate_limit_pauses_the_host() {
    let s = MockServer::start().await;
    let wait = ResponseTemplate::new(429).insert_header("retry-after", "600");
    reply(&s, "/a", wait).await;
    let net = Net::new(options()).unwrap();
    let url = Url::parse(&format!("{}/a", s.uri())).unwrap();
    assert_eq!(net.probe(&url).await.unwrap().status(), 429);
    assert_eq!(net.probe(&url).await.unwrap_err(), Failure::RateLimited);
    assert_eq!(s.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_host_that_keeps_limiting_is_paused() {
    let s = MockServer::start().await;
    reply(&s, "/a", ResponseTemplate::new(429)).await;
    let net = Net::new(options()).unwrap();
    let url = |p: &str| Url::parse(&format!("{}{p}", s.uri())).unwrap();
    // One address that refuses says nothing about the others, and another
    // answer starts the count again: 12 refusals here, never ten in a row.
    for _ in 0..4 {
        assert_eq!(net.probe(&url("/gone")).await.unwrap().status(), 404);
        assert_eq!(net.probe(&url("/a")).await.unwrap().status(), 429);
    }
    assert_eq!(net.probe(&url("/gone")).await.unwrap().status(), 404);

    // A host that gave no other answer is paused once a link has used its retries.
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(429))
        .mount(&s)
        .await;
    let net = Net::new(options()).unwrap();
    let url = |p: &str| Url::parse(&format!("{}{p}", s.uri())).unwrap();
    assert_eq!(net.probe(&url("/a")).await.unwrap().status(), 429);
    for _ in 0..2 {
        let failure = net.probe(&url("/b")).await.unwrap_err();
        assert_eq!(failure, Failure::RateLimited);
    }
    let asked = s.received_requests().await.unwrap().len();
    assert_eq!(asked, 3, "one request and two retries");
    // Another host is still checked.
    let (_healthy, page) = other_host().await;
    let page = Url::parse(&page).unwrap();
    assert_eq!(net.probe(&page).await.unwrap().status(), 200);

    // Many links wait at the same time, and the retries come after them.
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(429))
        .mount(&s)
        .await;
    let links: String = (0..50).map(|n| format!("[x]({}/{n})\n", s.uri())).collect();
    let report = run(tree(&[("a.md", &links)]).path(), options())
        .await
        .unwrap();
    assert_eq!(report.findings.len(), 50);
    for finding in &report.findings {
        assert!(matches!(finding.verdict, Verdict::Unverified(_)));
    }
    let asked = s.received_requests().await.unwrap().len();
    // Ten without a useful answer, and seven more that were already on their way.
    assert!(asked <= 17, "{asked} requests");
}

/// A page on a host with another name than the one of the other mock servers.
async fn other_host() -> (MockServer, String) {
    let server = MockServer::start().await;
    reply(&server, "/page", ok()).await;
    let page = format!("http://localhost:{}/page", server.address().port());
    (server, page)
}

#[tokio::test]
async fn a_host_that_limits_for_a_moment_is_still_checked() {
    // Each link alone, and then all links at the same time.
    for refusals in [1, 2, 5] {
        let s = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(429))
            .up_to_n_times(refusals)
            .mount(&s)
            .await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ok())
            .mount(&s)
            .await;
        if refusals < 3 {
            let net = Net::new(options()).unwrap();
            for page in ["a", "b"] {
                let url = Url::parse(&format!("{}/{page}", s.uri())).unwrap();
                assert_eq!(net.probe(&url).await.unwrap().status(), 200);
            }
        } else {
            let links: String = (0..50).map(|n| format!("[x]({}/{n})\n", s.uri())).collect();
            let dir = tree(&[("a.md", &links)]);
            let report = run(dir.path(), options()).await.unwrap();
            assert_eq!(report.external, 50);
            assert!(report.findings.is_empty(), "{}", report.render());
        }
    }
}

#[tokio::test]
async fn a_host_that_does_not_answer_is_left_alone() {
    let s = MockServer::start().await;
    let late = || ok().set_delay(Duration::from_secs(60));
    Mock::given(wiremock::matchers::path_regex("^/late/"))
        .respond_with(late())
        .mount(&s)
        .await;
    let links: String = (0..50)
        .map(|n| format!("[x]({}/late/{n})\n", s.uri()))
        .collect();
    let dir = tree(&[("a.md", &links)]);
    let options = || Options {
        timeout: Duration::from_millis(200),
        ..options()
    };
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.findings.len(), 50);
    for finding in &report.findings {
        assert!(matches!(finding.verdict, Verdict::Unverified(_)));
    }
    let asked = s.received_requests().await.unwrap().len();
    // Ten without a useful answer, and seven more that were already on their way.
    assert!(asked <= 17, "{asked} requests");

    // An answer in between starts the count again.
    let net = Net::new(options()).unwrap();
    let url = |p: &str| Url::parse(&format!("{}{p}", s.uri())).unwrap();
    reply(&s, "/fast", ok()).await;
    for _ in 0..3 {
        for _ in 0..2 {
            let failure = net.probe(&url("/late/x")).await.unwrap_err();
            assert_eq!(failure, Failure::Timeout);
        }
        assert_eq!(net.probe(&url("/fast")).await.unwrap().status(), 200);
    }

    // Many hosts have no https, or a port that does not answer. The links to
    // their other ports must still be checked.
    for scheme in ["https", "http"] {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let quiet = format!("{scheme}://{}/", silent.local_addr().unwrap());
        let quiet = Url::parse(&quiet).unwrap();
        for _ in 0..3 {
            assert_eq!(net.probe(&quiet).await.unwrap_err(), Failure::Timeout);
        }
        assert_eq!(net.probe(&quiet).await.unwrap_err(), Failure::Silent);
        assert_eq!(net.probe(&url("/fast")).await.unwrap().status(), 200);
        // That answer says nothing about the port that is silent.
        assert_eq!(net.probe(&quiet).await.unwrap_err(), Failure::Silent);
    }
    // Another host is still checked.
    let (_healthy, page) = other_host().await;
    let page = Url::parse(&page).unwrap();
    assert_eq!(net.probe(&page).await.unwrap().status(), 200);
}

#[tokio::test]
async fn a_run_out_of_time_still_reports() {
    let s = MockServer::start().await;
    let slow = || ok().set_delay(Duration::from_millis(100));
    Mock::given(wiremock::matchers::any())
        .respond_with(slow())
        .mount(&s)
        .await;
    let links: String = (0..200)
        .map(|n| format!("[x]({}/{n})\n", s.uri()))
        .collect();
    let source = format!("# One Two\n[x](#One_Two)\n\n{links}");

    // No time at all, a little time, and a queue longer than the limit.
    for (limit, interval) in [(0, 0), (1500, 0), (1500, 10_000)] {
        let dir = tree(&[("a.md", &source)]);
        let options = Options {
            time_limit: Duration::from_millis(limit),
            host_interval: Duration::from_millis(interval),
            ..options()
        };
        s.reset().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(slow())
            .mount(&s)
            .await;
        let report = tokio::time::timeout(Duration::from_secs(8), run(dir.path(), options))
            .await
            .expect("the limit ends the run")
            .unwrap();
        let asked = s.received_requests().await.unwrap().len();
        assert_eq!(asked + report.cut_short, 200, "{limit} {interval}");
        assert_eq!(asked > 0, limit > 0);
        assert!(report.cut_short > 0);
        let line = format!(
            "{} of 200 external URLs were not fully checked",
            report.cut_short
        );
        let text = report.render();
        assert!(text.contains(&line), "{line}");
        // The Action reads the totals from the last line.
        assert!(text.lines().last().unwrap().contains("0 files skipped;"));
        assert!(report.incomplete().is_some(), "--strict uses this");

        // A repair that was proven is still written.
        fix::write(dir.path(), &fix::changes(&report)).unwrap();
        let now = fs::read_to_string(dir.path().join("a.md")).unwrap();
        assert_eq!(now, source.replace("(#One_Two)", "(#one-two)"));
    }
    let dir = tree(&[("a.md", "[x](b.md)\n")]);
    let report = run(dir.path(), options()).await.unwrap();
    assert!(!report.render().contains("CUT SHORT"));
}

#[tokio::test]
async fn a_redirect_without_a_usable_target_is_unverified() {
    let s = MockServer::start().await;
    reply(&s, "/none", ResponseTemplate::new(301)).await;
    reply(&s, "/bad", moved(301, "http://[")).await;
    let net = Net::new(options()).unwrap();
    for path in ["/none", "/bad"] {
        let link = format!("{}{path}", s.uri());
        let failure = net.probe(&Url::parse(&link).unwrap()).await.unwrap_err();
        assert_eq!(failure, Failure::BadRedirect, "{path}");
        let dir = tree(&[("a.md", &format!("[x]({link})\n"))]);
        let report = run(dir.path(), options()).await.unwrap();
        let expected = Verdict::Unverified(failure.to_string());
        assert_eq!(report.findings[0].verdict, expected, "{path}");
    }
}

#[tokio::test]
async fn a_new_address_with_an_unclear_answer_is_named() {
    let (web, api) = (MockServer::start().await, MockServer::start().await);
    let renamed = r#"{"full_name":"new/kit","default_branch":"main"}"#;
    let renamed = ResponseTemplate::new(200).set_body_string(renamed);
    let get = |name| Mock::given(method("GET")).and(path(name));
    get("/repos/old/tool")
        .respond_with(renamed)
        .mount(&api)
        .await;
    let options = || Options {
        github_web: Url::parse(&web.uri()).unwrap(),
        github_api: Url::parse(&api.uri()).unwrap(),
        ..options()
    };
    let dir = tree(&[("a.md", &format!("[x]({}/old/tool)\n", web.uri()))]);
    for status in [403, 429, 503, 404] {
        web.reset().await;
        get("/new/kit")
            .respond_with(ResponseTemplate::new(status))
            .mount(&web)
            .await;
        let report = run(dir.path(), options()).await.unwrap();
        let Verdict::Broken(why) = &report.findings[0].verdict else {
            panic!("{:?}", report.findings[0].verdict);
        };
        // A 404 is an answer: the new address does not work.
        let note = "; GitHub lookup without a result: the new address: answered";
        let named = why.ends_with(&format!("{note} {status}"));
        assert_eq!(named, status != 404, "{why}");
    }
    // An address that provenfix does not ask.
    for location in ["ftp://a.example/kit", "http://user@a.example/kit"] {
        web.reset().await;
        get("/new/kit")
            .respond_with(ResponseTemplate::new(301).insert_header("location", location))
            .mount(&web)
            .await;
        let report = run(dir.path(), options()).await.unwrap().render();
        let named = report.contains("; GitHub lookup without a result: the new address: ");
        assert!(named, "{location}: {report}");
    }
    let unnamed = r#"{"full_name":"new/","default_branch":"main"}"#;
    for answer in ["{}", unnamed] {
        api.reset().await;
        get("/repos/old/tool")
            .respond_with(ResponseTemplate::new(200).set_body_string(answer))
            .mount(&api)
            .await;
        let report = run(dir.path(), options()).await.unwrap().render();
        let note = "; GitHub lookup without a result: GitHub API answer names no repository";
        assert!(report.contains(note), "{answer}: {report}");
    }
}

#[tokio::test]
async fn a_success_without_the_page_is_named() {
    let s = MockServer::start().await;
    let answer = |verb, name, status| {
        Mock::given(method(verb))
            .and(path(name))
            .respond_with(ResponseTemplate::new(status))
            .mount(&s)
    };
    for verb in ["HEAD", "GET"] {
        answer(verb, "/accepted", 202).await;
    }
    // Only an answer to `GET` counts.
    answer("HEAD", "/page", 202).await;
    answer("GET", "/page", 200).await;
    let links = format!("[x]({0}/accepted)\n[y]({0}/page)\n", s.uri());
    let report = run(tree(&[("a.md", &links)]).path(), options())
        .await
        .unwrap();
    assert_eq!(report.findings.len(), 1, "{}", report.render());
    let Verdict::Notice(why) = &report.findings[0].verdict else {
        panic!("{:?}", report.findings[0].verdict);
    };
    assert!(
        why.starts_with("answered without showing the page: "),
        "{why}"
    );
    assert!(why.ends_with("/accepted -> 202"), "{why}");
}

#[tokio::test]
async fn a_repair_that_the_time_limit_stops_is_named() {
    let (web, api) = (MockServer::start().await, MockServer::start().await);
    let renamed = ResponseTemplate::new(200)
        .set_body_string(r#"{"full_name":"new/kit","default_branch":"main"}"#)
        .set_delay(Duration::from_secs(3));
    reply(&api, "/repos/old/tool", renamed).await;
    reply(&web, "/new/kit", ok()).await;
    let options = Options {
        github_web: Url::parse(&web.uri()).unwrap(),
        github_api: Url::parse(&api.uri()).unwrap(),
        time_limit: Duration::from_secs(2),
        ..options()
    };
    // The time ends before the request to the new address.
    let dir = tree(&[("a.md", &format!("[x]({}/old/tool)\n", web.uri()))]);
    let report = run(dir.path(), options).await.unwrap();
    let verdict = &report.findings[0].verdict;
    assert!(
        matches!(verdict, Verdict::Broken(why) if why.contains("the new address: not checked: ")),
        "{verdict:?}"
    );
    assert_eq!(report.cut_short, 1);
    assert!(report.render().contains("CUT SHORT"));
    assert!(report.incomplete().unwrap().contains("time limit"));
}

#[tokio::test]
async fn a_repair_does_not_hide_that_the_time_ended() {
    // The redirect proves the repair, but GitHub is asked for a rename first.
    for (limit, delay, cut) in [(2, 3, 2), (60, 0, 0)] {
        let (web, api) = (MockServer::start().await, MockServer::start().await);
        for old in ["/org/tool.html", "/org/tool.html/"] {
            reply(&web, old, moved(301, "/org/tool")).await;
        }
        Mock::given(method("HEAD"))
            .respond_with(ok())
            .mount(&web)
            .await;
        // With the short limit, the time ends during this last answer.
        let last = ok().set_delay(Duration::from_secs(delay));
        reply(&web, "/org/tool", last).await;
        let options = Options {
            github_web: Url::parse(&web.uri()).unwrap(),
            github_api: Url::parse(&api.uri()).unwrap(),
            time_limit: Duration::from_secs(limit),
            ..options()
        };
        // Both links need the same answer of the API.
        let old = format!("{}/org/tool.html", web.uri());
        let dir = tree(&[("a.md", &format!("[a]({old}) [b]({old}/)\n"))]);
        let report = run(dir.path(), options).await.unwrap();
        let fixes = report.findings.iter();
        let fixes = fixes.filter(|f| matches!(f.verdict, Verdict::Fix { .. }));
        assert_eq!(fixes.count(), 2, "{:?}", report.findings);
        let asked = api.received_requests().await.unwrap().len();
        assert_eq!(asked, usize::from(cut == 0), "the API, once at most");
        assert_eq!(report.cut_short, cut);
        assert_eq!(report.render().contains("CUT SHORT"), cut > 0);
    }
}

#[tokio::test]
async fn private_addresses_are_never_requested() {
    let s = MockServer::start().await;
    let port = s.address().port();
    let strict = || Options {
        allow_loopback_for_tests: false,
        ..options()
    };
    for url in [
        format!("http://127.0.0.1:{port}/"),
        format!("http://localhost:{port}/"),
        format!("http://[::1]:{port}/"),
        format!("http://[::ffff:127.0.0.1]:{port}/"),
        format!("http://2130706433:{port}/"),
        "http://169.254.169.254/latest/meta-data/".into(),
        "http://10.0.0.1/".into(),
    ] {
        let verdict = external(&Net::new(strict()).unwrap(), &url).await;
        assert!(matches!(verdict, Verdict::Blocked(_)), "{url}: {verdict:?}");
    }
    // The same for a link in a document.
    let dir = tree(&[("a.md", &format!("[x](http://127.0.0.1:{port}/)\n"))]);
    let report = run(dir.path(), strict()).await.unwrap();
    assert!(matches!(report.findings[0].verdict, Verdict::Blocked(_)));
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn redirects_into_private_space_are_blocked() {
    let s = MockServer::start().await;
    reply(&s, "/meta", moved(301, "http://169.254.169.254/latest/")).await;
    reply(&s, "/lan", moved(302, "http://192.168.0.1/")).await;
    reply(&s, "/file", moved(301, "file:///etc/passwd")).await;
    for p in ["/meta", "/lan", "/file"] {
        let verdict = check_one(options(), &format!("{}{p}", s.uri())).await;
        assert!(matches!(verdict, Verdict::Blocked(_)), "{p}: {verdict:?}");
    }
}

#[tokio::test]
async fn a_missing_github_name_gets_a_hint_and_stays_broken() {
    let (web, api) = (MockServer::start().await, MockServer::start().await);
    let options = Options {
        github_web: Url::parse(&web.uri()).unwrap(),
        github_api: Url::parse(&api.uri()).unwrap(),
        ..options()
    };
    for (path, hint) in [("old-name", true), ("old-name/", true), ("a/b/c", false)] {
        let verdict = check_one(options.clone(), &format!("{}/{path}", web.uri())).await;
        let Verdict::Broken(why) = &verdict else {
            panic!("{verdict:?}");
        };
        assert_eq!(why.contains("the name may have changed"), hint, "{why}");
    }
    // Another site says nothing about GitHub names.
    let other = MockServer::start().await;
    let verdict = check_one(options, &format!("{}/old-name", other.uri())).await;
    assert!(matches!(&verdict, Verdict::Broken(why) if !why.contains("GitHub")));
}

#[tokio::test]
async fn github_rename_requires_the_path_as_requested() {
    let (web, api) = (MockServer::start().await, MockServer::start().await);
    let renamed = ResponseTemplate::new(200)
        .set_body_string(r#"{"full_name":"new/kit","default_branch":"main"}"#);
    reply(&api, "/repos/old/tool", renamed).await;
    // Even the wrong repository would confirm the proposed link with a 200.
    reply(&web, "/new/live", ok()).await;
    reply(&web, "/new/kit/live", ok()).await;
    reply(&web, "/new/kit/blob/main/%C3%A9.md", ok()).await;
    let options = Options {
        github_web: Url::parse(&web.uri()).unwrap(),
        github_api: Url::parse(&api.uri()).unwrap(),
        ..options()
    };

    for tail in [
        "../live",
        "%2e%2e/live",
        "../../old/tool/live",
        "docs/../live",
        "docs//live",
        r"docs\live",
        "blob/main/é.md",
    ] {
        let old = format!("{}/old/tool/{tail}", web.uri());
        let verdict = check_one(options.clone(), &old).await;
        assert_eq!(verdict, Verdict::Broken(format!("{old} -> 404")));
        assert!(api.received_requests().await.unwrap().is_empty(), "{old}");
    }

    let old = format!("{}/old/tool/live?raw=1#L3", web.uri());
    match check_one(options, &old).await {
        Verdict::Fix { new, .. } => assert_eq!(new, format!("{}/new/kit/live?raw=1#L3", web.uri())),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn github_rename_and_default_branch() {
    let (web, api) = (MockServer::start().await, MockServer::start().await);
    reply(&api, "/repos/old/tool", moved(301, "/repositories/7")).await;
    let moved_repo = ResponseTemplate::new(200)
        .set_body_string(r#"{"full_name":"new/kit","default_branch":"main"}"#);
    reply(&api, "/repositories/7", moved_repo.clone()).await;
    reply(&api, "/repos/new/kit", moved_repo).await;
    reply(
        &api,
        "/repos/new/kit/branches/master",
        moved(301, "/repos/new/kit/branches/main"),
    )
    .await;
    reply(
        &api,
        "/repos/new/kit/branches/main",
        ResponseTemplate::new(200).set_body_string(r#"{"name":"main"}"#),
    )
    .await;
    reply(&web, "/new/kit/blob/main/a.md", ok()).await;
    reply(&web, "/new/kit", ok()).await;
    let options = Options {
        github_web: Url::parse(&web.uri()).unwrap(),
        github_api: Url::parse(&api.uri()).unwrap(),
        github_token: Some("test-token".into()),
        ..options()
    };

    let old = format!("{}/old/tool/blob/master/a.md#L3", web.uri());
    match check_one(options.clone(), &old).await {
        Verdict::Fix { new, evidence } => {
            assert_eq!(new, format!("{}/new/kit/blob/main/a.md#L3", web.uri()));
            assert!(evidence.contains("is now new/kit") && evidence.contains("renamed"));
            assert!(!evidence.contains("test-token"));
        }
        other => panic!("{other:?}"),
    }
    reply(&web, "/old/tool", moved(301, "/new/kit#section")).await;
    let verdict = check_one(options.clone(), &format!("{}/old/tool", web.uri())).await;
    assert!(
        matches!(&verdict, Verdict::Notice(why) if why.contains("fragment #section")),
        "{verdict:?}"
    );
    reply(
        &web,
        "/old/tool/blob/main/a.md",
        moved(308, "/new/kit/blob/main/a.md"),
    )
    .await;
    let old = format!("{}/old/tool/blob/main/a.md?raw=1", web.uri());
    let verdict = check_one(options.clone(), &old).await;
    assert!(
        matches!(&verdict, Verdict::Notice(why) if why.contains("drops query")),
        "{verdict:?}"
    );

    // A branch that is merely missing, with no rename on record, proves nothing.
    let gone = format!("{}/new/kit/blob/feature/a.md", web.uri());
    let verdict = check_one(options, &gone).await;
    assert!(matches!(verdict, Verdict::Broken(_)), "{verdict:?}");

    for request in web.received_requests().await.unwrap() {
        assert!(!request.headers.contains_key("authorization"));
    }
    for request in api.received_requests().await.unwrap() {
        assert!(request.headers.contains_key("authorization"));
    }
}

#[tokio::test]
async fn token_does_not_follow_a_redirect_away_from_the_api() {
    let (web, api, other) = (
        MockServer::start().await,
        MockServer::start().await,
        MockServer::start().await,
    );
    reply(
        &api,
        "/repos/o/r",
        moved(301, &format!("{}/steal", other.uri())),
    )
    .await;
    reply(
        &other,
        "/steal",
        ResponseTemplate::new(200)
            .set_body_string(r#"{"full_name":"x/y","default_branch":"main"}"#),
    )
    .await;
    let options = Options {
        github_web: Url::parse(&web.uri()).unwrap(),
        github_api: Url::parse(&api.uri()).unwrap(),
        github_token: Some("test-token".into()),
        ..options()
    };
    let verdict = check_one(options, &format!("{}/o/r", web.uri())).await;
    assert!(matches!(verdict, Verdict::Broken(_)), "{verdict:?}");
    let seen = other.received_requests().await.unwrap();
    assert!(!seen.is_empty());
    assert!(
        seen.iter()
            .all(|r| !r.headers.contains_key("authorization"))
    );
}

#[tokio::test]
async fn links_in_documents_are_checked_without_the_token() {
    let (web, api) = (MockServer::start().await, MockServer::start().await);
    reply(&api, "/direct", ok()).await;
    reply(&api, "/target", ok()).await;
    reply(&web, "/page", moved(302, &format!("{}/target", api.uri()))).await;
    let options = Options {
        github_api: Url::parse(&api.uri()).unwrap(),
        github_token: Some("test-token".into()),
        ..options()
    };
    for url in [
        format!("{}/direct", api.uri()),
        format!("{}/page", web.uri()),
    ] {
        assert_eq!(check_one(options.clone(), &url).await, Verdict::Ok, "{url}");
    }
    let seen = api.received_requests().await.unwrap();
    assert!(seen.len() >= 2);
    assert!(
        seen.iter()
            .all(|r| !r.headers.contains_key("authorization"))
    );
}

#[tokio::test]
async fn same_page_needs_identical_direct_answers() {
    let s = MockServer::start().await;
    reply(&s, "/a", ok()).await;
    reply(&s, "/b", ok()).await;
    reply(
        &s,
        "/c",
        ResponseTemplate::new(200).set_body_string("other"),
    )
    .await;
    reply(&s, "/empty", ResponseTemplate::new(200)).await;
    let net = Net::new(options()).unwrap();
    let get = async |p: &str| {
        let url = Url::parse(&format!("{}{p}", s.uri())).unwrap();
        net.follow(reqwest::Method::GET, &url).await.unwrap()
    };
    assert!(
        same_page(get("/a").await, get("/b").await)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        same_page(get("/a").await, get("/c").await)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        same_page(get("/empty").await, get("/empty").await)
            .await
            .unwrap()
            .is_none()
    );
    // Two requests ending at one plain-http address prove nothing about https.
    assert!(
        same_page(get("/a").await, get("/a").await)
            .await
            .unwrap()
            .is_none()
    );
}

// Use a private trust root for this one request. The production client and
// the host's trust store must never trust a test certificate.
async fn tls_page(body: &'static str) -> Chain {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio_rustls::{TlsAcceptor, rustls};

    let key = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let cert = key.cert.der().clone();
    let private = rustls::pki_types::PrivatePkcs8KeyDer::from(key.signing_key.serialize_der());
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], private.into())
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("https://{}/doc", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let tls = TlsAcceptor::from(std::sync::Arc::new(config));
        let mut stream = BufReader::new(tls.accept(socket).await.unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            assert!(stream.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
        }
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .tls_certs_only([reqwest::Certificate::from_der(&cert).unwrap()])
        .build()
        .unwrap();
    let response = client.get(url.clone()).send().await.unwrap();
    server.await.unwrap();
    Chain {
        url,
        hops: Vec::new(),
        response,
    }
}

#[tokio::test]
async fn http_to_https_needs_identical_nonempty_bodies() {
    let plain = MockServer::start().await;
    reply(&plain, "/doc", ok()).await;
    reply(&plain, "/empty", ResponseTemplate::new(200)).await;
    let net = Net::new(options()).unwrap();
    let get = async |path: &str| {
        let url = Url::parse(&format!("{}{path}", plain.uri())).unwrap();
        net.follow(reqwest::Method::GET, &url).await.unwrap()
    };
    let evidence = same_page(get("/doc").await, tls_page("page").await)
        .await
        .unwrap()
        .expect("matching bodies prove the upgrade");
    assert!(
        evidence.contains("identical bodies (4 bytes)"),
        "{evidence}"
    );
    assert!(
        same_page(get("/doc").await, tls_page("diff").await)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        same_page(get("/empty").await, tls_page("").await)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn local_links_and_minimal_edits() {
    let readme = "\u{feff}# Title\r\n\r\n[a](docs/guide.md#Getting_Started) [b](#nope)\r\n\
                  [c](docs/missing.md) [d](docs/guide) [e](docs/guide.html#INSTALL)\r\n\
                  [f](/site/route) [g](../outside.md) [h](mailto:x) [i](docs/guide.md#TWICE) \
                  [j](api/index.html)";
    let guide = "## Getting started\n\n## Install\n\n## T wice\n\n## Twice!\n";
    let dir = tree(&[("README.md", readme), ("docs/guide.md", guide)]);
    let report = run(dir.path(), options()).await.unwrap();
    let text = report.render();
    assert!(
        text.contains("1 fixable, 3 broken, 3 unverified (1 uncertain repairs)"),
        "{text}"
    );

    let changes = fix::changes(&report);
    let diff = fix::diff(&changes);
    assert!(
        diff.contains("+[a](docs/guide.md#getting-started) [b](#nope)"),
        "{diff}"
    );
    fix::write(dir.path(), &changes).unwrap();
    let after = fs::read_to_string(dir.path().join("README.md")).unwrap();
    // `#INSTALL` differs in upper case only, and some sites keep that.
    let expected = readme.replace("#Getting_Started", "#getting-started");
    assert_eq!(after, expected);
}

#[tokio::test]
async fn only_the_project_guide_gets_a_patch() {
    let protected = [
        "LICENSE.md",
        "COPYING.md",
        "Unlicense.markdown",
        "NOTICES.md",
        "docs/Third-Party-Notices.mdx",
        "third_party_licenses.md",
        "ThirdPartyNotices.md",
        "license-guide.md",
        "vendor/guide.md",
        "node_modules/guide.md",
        "docs/third_party/lib/guide.md",
        "third-party/guide.md",
        "docs/LiCeNcE-en.markdown",
        "docs/notice.fr.md",
        "docs/COPYING_extra.md",
        "docs/Vendor/guide.md",
    ];
    let mut files = protected.map(|name| (name, OWN)).to_vec();
    files.push(("docs/notices-guide.md", OWN));
    let dir = tree(&files);
    let report = run(dir.path(), options()).await.unwrap();
    let text = report.render();
    assert_eq!(report.files, files.len());
    assert!(text.contains("1 fixable, 16 broken"), "{text}");
    for file in protected {
        assert!(text.contains(&format!("BROKEN {file}:2")), "{text}");
    }
    assert_eq!(text.matches("should be #one-two").count(), protected.len());
    assert!(text.contains("protected license or notice file"), "{text}");
    assert!(text.contains("protected third-party folder"), "{text}");
    let changes = fix::changes(&report);
    assert_eq!(changes.len(), 1);
    assert!(fix::diff(&changes).contains("+++ b/docs/notices-guide.md"));
    fix::write(dir.path(), &changes).unwrap();
    for file in protected {
        assert_eq!(
            fs::read(dir.path().join(file)).unwrap(),
            OWN.as_bytes(),
            "{file}"
        );
    }
    let after = fs::read_to_string(dir.path().join("docs/notices-guide.md")).unwrap();
    assert_eq!(after, OWN.replace("#One_Two", "#one-two"));
}

#[tokio::test]
async fn a_web_repair_in_a_protected_document_is_a_note() {
    let server = MockServer::start().await;
    reply(&server, "/guide", moved(301, "/guide/")).await;
    reply(&server, "/guide/", ok()).await;
    let url = format!("{}/guide", server.uri());
    let page = format!(".. _guide: {url}\n");
    let dir = tree(&[("NOTICE.rst", &page)]);
    let report = run(dir.path(), options()).await.unwrap();
    let text = report.render();
    assert!(text.contains("NOTE NOTICE.rst:1"), "{text}");
    assert!(text.contains(&format!("should be {url}/")), "{text}");
    assert!(text.contains("301") && text.contains("protected"), "{text}");
    assert!(!report.has_problems());
    assert!(fix::changes(&report).is_empty());
}

#[tokio::test]
async fn protection_uses_whole_names_below_the_scan_root() {
    let dir = tree(&[
        ("vendor/repo/LICENSE.md", HEADING),
        ("vendor/repo/licenses.md", "[x](LICENSE.md#One_Two)\n"),
        ("vendor/repo/vendor-tools/NOTICE-.md", OWN),
        ("vendor/repo/NOTICE/guide.md", OWN),
        ("vendor/repo/lib/vendor/guide.md", OWN),
    ]);
    let root = dir.path().join("vendor/repo");
    let report = run(&root, options()).await.unwrap();
    let text = report.render();
    assert!(text.contains("BROKEN lib/vendor/guide.md"), "{text}");
    assert!(text.contains("3 fixable, 1 broken"), "{text}");
    fix::write(&root, &fix::changes(&report)).unwrap();
    let after = fs::read_to_string(root.join("licenses.md")).unwrap();
    assert_eq!(after, "[x](LICENSE.md#one-two)\n");
}

#[tokio::test]
async fn literal_user_content_anchors_and_aliases_need_no_repair() {
    let page = "# User Content Install\n\n## Usage\n\n\
                [a](#user-content-install) [b](#user-content-user-content-install)\n\
                [c](#user-content-usage) [d](#usage)\n";
    let dir = tree(&[("a.md", page)]);
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.links, 4);
    assert!(report.findings.is_empty(), "{}", report.render());

    fs::write(dir.path().join("b.md"), "[x](a.md#User_Content_Install)\n").unwrap();
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.findings.len(), 1, "{}", report.render());
    let finding = &report.findings[0];
    let Verdict::Fix { new, .. } = &finding.verdict else {
        panic!("{finding:?}");
    };
    assert_ne!(new, &finding.url);
    assert_eq!(new, "a.md#user-content-install");
}

#[tokio::test]
async fn only_a_valid_path_can_prove_a_repair() {
    let page = "[x](%FF.md#Set_up) [y](caf%C3%A9.md#Set_up)\n";
    let dir = tree(&[
        ("a.md", page),
        ("\u{fffd}.md", "## Set up\n"),
        ("café.md", "## Set up\n"),
    ]);
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.findings.len(), 2);
    assert!(
        matches!(&report.findings[0].verdict, Verdict::Unverified(why) if why.contains("UTF-8"))
    );
    let changes = fix::changes(&report);
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].after,
        "[x](%FF.md#Set_up) [y](caf%C3%A9.md#set-up)\n"
    );
}

#[tokio::test]
async fn invalid_fragment_bytes_neither_match_an_id_nor_prove_a_repair() {
    let dir = tree(&[
        (
            "from.md",
            "[x](a.md#%FF) [y](a.md#%EF%BF%BD) [z](b.md#Set%FFup)\n",
        ),
        ("a.md", "<a id=\"\u{fffd}\"></a>\n"),
        ("b.md", "## Set up\n"),
    ]);
    let report = run(dir.path(), options()).await.unwrap();
    let invalid = ["a.md#%FF", "b.md#Set%FFup"];
    assert_eq!(report.links, 3);
    assert_eq!(report.findings.len(), invalid.len());
    for (finding, url) in report.findings.iter().zip(invalid) {
        assert_eq!(finding.url, url);
        assert!(matches!(&finding.verdict, Verdict::Unverified(why) if why.contains("UTF-8")));
    }
    assert!(fix::changes(&report).is_empty());
}

#[tokio::test]
async fn invalid_fragment_bytes_do_not_change_the_target_lookup() {
    let dir = tree(&[
        (
            "from.md",
            "[missing](gone.md#%FF) [moved](guide.md#Set%FFup)\n\
             [image](image.png#%FF) [folder](docs/#%FF)\n",
        ),
        ("docs/guide.md", "## Set up\n"),
        ("image.png", ""),
    ]);
    let report = run(dir.path(), options()).await.unwrap();
    let broken = ["gone.md#%FF", "guide.md#Set%FFup"];
    assert_eq!(report.links, 4);
    assert_eq!(report.findings.len(), broken.len());
    for (finding, url) in report.findings.iter().zip(broken) {
        assert_eq!(finding.url, url);
        assert!(matches!(finding.verdict, Verdict::Broken(_)));
    }
    assert!(fix::changes(&report).is_empty());
}

#[tokio::test]
async fn a_folder_is_a_target_but_a_file_cannot_hold_another_file() {
    let long = "a".repeat(256);
    let page =
        format!("[x](gone.md) [y](a.md/b.md) [z](guide.md#Set_up) [long]({long}) [nul](a%00.md)\n");
    let dir = tree(&[
        ("a.md", &page),
        ("guide.md/child", ""),
        ("guide.md.md", "## Set up\n"),
    ]);
    let report = run(dir.path(), options()).await.unwrap();
    let missing = ["gone.md", "a.md/b.md", &long, "a%00.md"];
    assert_eq!(report.links, 5);
    assert_eq!(report.findings.len(), missing.len());
    for (finding, url) in report.findings.iter().zip(missing) {
        assert_eq!(finding.url, url);
        assert!(matches!(finding.verdict, Verdict::Broken(_)));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_inaccessible_target_never_gives_way_to_another_file() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Restore(std::path::PathBuf, fs::Permissions);
    impl Drop for Restore {
        fn drop(&mut self) {
            fs::set_permissions(&self.0, self.1.clone()).unwrap();
        }
    }

    let page = "[x](private/g.md) [y](guide#Set_up)\n";
    let dir = tree(&[
        (".ignore", "private/\n"),
        ("a.md", page),
        ("private/g.md", "<a id=\"Set_up\"></a>\n"),
        ("guide.md", "## Set up\n"),
    ]);
    let root = dir.path();
    let before = run(root, options()).await.unwrap();
    let changes = fix::changes(&before);
    assert_eq!(changes.len(), 1);
    symlink("private/g.md", root.join("guide")).unwrap();
    // While readable, the exact target has the anchor as written.
    let linked = run(root, options()).await.unwrap();
    assert!(linked.findings.is_empty(), "{}", linked.render());

    let private = root.join("private");
    let open = fs::metadata(&private).unwrap().permissions();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = Restore(private, open);
    let Err(error) = root.join("private/g.md").symlink_metadata() else {
        return; // A privileged user can still look inside.
    };
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);

    let report = run(root, options()).await.unwrap();
    assert_eq!(report.findings.len(), 2);
    for finding in &report.findings {
        assert!(matches!(&finding.verdict, Verdict::Unverified(why) if !why.is_empty()));
    }
    assert!(fix::changes(&report).is_empty());
    assert!(fix::write(root, &changes).is_err());
    assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), page);

    // Only the published address /private/ puts g/ in the locked folder.
    fs::write(root.join("mkdocs.yml"), "site_name: Test\n").unwrap();
    fs::write(root.join("private.md"), "[z](g/)\n").unwrap();
    let report = run(root, options()).await.unwrap();
    let link = report.findings.iter().find(|f| f.url == "g/").unwrap();
    assert!(matches!(link.verdict, Verdict::Unverified(_)));
    assert!(fix::changes(&report).is_empty());
}

#[tokio::test]
async fn writing_refuses_a_file_that_changed() {
    let dir = tree(&[("a.md", "# One Two\n[x](#One_Two)\n")]);
    let report: Report = run(dir.path(), options()).await.unwrap();
    fs::write(dir.path().join("a.md"), "edited meanwhile\n").unwrap();
    assert!(fix::write(dir.path(), &fix::changes(&report)).is_err());
}

const HEADING: &str = "# One Two\n";
const OWN: &str = "# One Two\n[x](#One_Two)\n";

#[tokio::test]
async fn a_caller_cannot_redirect_a_write_to_a_protected_file() {
    let dir = tree(&[("a.md", OWN), ("b.md", OWN)]);
    let report = run(dir.path(), options()).await.unwrap();
    fs::create_dir(dir.path().join("vendor")).unwrap();
    for file in ["LICENSE.md", "vendor/guide.md"] {
        fs::write(dir.path().join(file), OWN).unwrap();
        let mut changes = fix::changes(&report);
        changes[1].file = std::path::Path::new(file);
        let why = fix::write(dir.path(), &changes).unwrap_err().to_string();
        assert!(
            why.contains("protected") && why.contains("nothing written"),
            "{why}"
        );
        for name in ["a.md", "b.md", file] {
            assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), OWN);
        }
    }
}

#[tokio::test]
async fn one_changed_file_stops_every_write() {
    let dir = tree(&[("a.md", OWN), ("z.md", OWN)]);
    let report = run(dir.path(), options()).await.unwrap();
    let changes = fix::changes(&report);
    assert_eq!(changes.len(), 2);
    fs::write(dir.path().join("z.md"), "edited meanwhile\n").unwrap();
    assert!(fix::write(dir.path(), &changes).is_err());
    let now = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(now("a.md"), OWN);
    assert_eq!(now("z.md"), "edited meanwhile\n");
}

fn names(dir: &TempDir) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_read_only_file_stops_every_write() {
    let dir = tree(&[("a.md", OWN), ("b.md", OWN)]);
    let report = run(dir.path(), options()).await.unwrap();
    let locked = dir.path().join("b.md");
    let open = fs::metadata(&locked).unwrap().permissions();
    let mut closed = open.clone();
    closed.set_readonly(true);
    fs::set_permissions(&locked, closed).unwrap();
    let result = fix::write(dir.path(), &fix::changes(&report));
    // Windows cannot delete the folder otherwise.
    fs::set_permissions(&locked, open).unwrap();
    let why = result.unwrap_err().to_string();
    assert!(why.starts_with("b.md"), "{why}");
    assert_eq!(fs::read_to_string(dir.path().join("a.md")).unwrap(), OWN);
    assert_eq!(names(&dir), ["a.md", "b.md"]);
}

/// A file that is replaced is whole at every moment, old or new. One that is
/// emptied first is not, and a full disk leaves it that way.
#[tokio::test]
async fn a_document_is_replaced_and_not_emptied() {
    use std::io::Read;
    let dir = tree(&[("a.md", OWN)]);
    let report = run(dir.path(), options()).await.unwrap();
    let mut old = fs::File::open(dir.path().join("a.md")).unwrap();
    fix::write(dir.path(), &fix::changes(&report)).unwrap();
    let mut text = String::new();
    old.read_to_string(&mut text).unwrap();
    assert_eq!(text, OWN);
    assert_ne!(fs::read_to_string(dir.path().join("a.md")).unwrap(), OWN);
    assert_eq!(names(&dir), ["a.md"]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_repaired_document_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [0o600, 0o664, 0o755] {
        let dir = tree(&[("a.md", OWN)]);
        let file = dir.path().join("a.md");
        fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
        let report = run(dir.path(), options()).await.unwrap();
        fix::write(dir.path(), &fix::changes(&report)).unwrap();
        assert_ne!(fs::read_to_string(&file).unwrap(), OWN);
        let now = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(now & 0o7777, mode);
    }
}

#[tokio::test]
async fn a_target_that_changed_stops_every_write() {
    let link = "[x](b.md#One_Two)\n";
    for (late, written) in [
        (Some(HEADING), true),
        (Some("# One Two\n\nMore text.\n"), true),
        (Some("# Other\n"), false),
        (Some("# One Two\n\n<a id=\"One_Two\"></a>\n"), false),
        (Some("# One Two\n\n<a id=\"onetwo\"></a>\n"), false),
        (None, false),
    ] {
        let dir = tree(&[("a.md", OWN), ("b.md", HEADING), ("c.md", link)]);
        let report = run(dir.path(), options()).await.unwrap();
        let changes = fix::changes(&report);
        assert_eq!(changes.len(), 2, "{:?}", report.findings);
        match late {
            Some(text) => fs::write(dir.path().join("b.md"), text).unwrap(),
            None => fs::remove_file(dir.path().join("b.md")).unwrap(),
        }
        let result = fix::write(dir.path(), &changes);
        assert_eq!(result.is_ok(), written, "{late:?}: {result:?}");
        if let Err(why) = result {
            assert!(why.to_string().contains("nothing written"), "{why}");
        }
        for (name, before) in [("a.md", OWN), ("c.md", link)] {
            let now = fs::read_to_string(dir.path().join(name)).unwrap();
            assert_eq!(now != before, written, "{late:?} {name}: {now}");
        }
    }
}

#[tokio::test]
async fn files_are_compared_after_the_proofs() {
    let link = "[x](b.md?x=1#One_Two)\n";
    let dir = tree(&[("a.md", link), ("b.md", HEADING)]);
    let report = run(dir.path(), options()).await.unwrap();
    let changes = fix::changes(&report);
    assert_eq!(changes.len(), 1, "{:?}", report.findings);
    fs::write(dir.path().join("a.md"), "edited meanwhile\n").unwrap();
    let why = fix::write(dir.path(), &changes).unwrap_err().to_string();
    assert!(why.starts_with("a.md changed during the run"), "{why}");
    // With both changed, the proof is the one that refuses first.
    fs::write(dir.path().join("b.md"), "# Other\n").unwrap();
    let why = fix::write(dir.path(), &changes).unwrap_err().to_string();
    assert!(
        why.starts_with("a.md: the target of b.md?x=1#One_Two changed"),
        "{why}"
    );
}

#[tokio::test]
async fn nested_repositories_are_left_alone() {
    // A submodule has a `.git` file and a clone has a folder.
    let dir = tree(&[
        ("a.md", OWN),
        ("module/.git", "gitdir: elsewhere\n"),
        ("module/b.md", OWN),
        ("clone/.git/HEAD", "ref: refs/heads/main\n"),
        ("clone/deep/c.md", OWN),
    ]);
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.files, 1);
    fix::write(dir.path(), &fix::changes(&report)).unwrap();
    for name in ["module/b.md", "clone/deep/c.md"] {
        assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), OWN);
    }
    assert_ne!(fs::read_to_string(dir.path().join("a.md")).unwrap(), OWN);
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_put_in_place_of_a_file_is_not_followed() {
    let outside = tree(&[("same.md", OWN)]);
    let dir = tree(&[("a.md", OWN)]);
    let report = run(dir.path(), options()).await.unwrap();
    let file = dir.path().join("a.md");
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(outside.path().join("same.md"), &file).unwrap();
    assert!(fix::write(dir.path(), &fix::changes(&report)).is_err());
    let now = fs::read_to_string(outside.path().join("same.md")).unwrap();
    assert_eq!(now, OWN);
}

#[tokio::test]
async fn addresses_with_braces_are_never_requested_or_changed() {
    let s = MockServer::start().await;
    reply(&s, "/%7Buser%7D/a", moved(301, "/%7Buser%7D/a/")).await;
    reply(&s, "/%7Buser%7D/a/", ok()).await;
    let base = s.uri();
    let source = format!(
        "[x]({base}/{{user}}/a) ![x]({base}/{{user}}/a)\n<a href=\"{base}/{{user}}/a\">x</a>\n\n\
         [r]\n\n[r]: {base}/{{user}}/a\n"
    );
    let double = format!("[x]({base}/{{{{VERSION}}}}/guide)\n\n<{base}/{{{{VERSION}}}}/guide>\n");
    let rst = format!("`x <{base}/{{user}}/a>`_\n\n.. _n: {base}/{{user}}/a\n");
    let dir = tree(&[
        ("a.md", &source),
        ("b.mdx", &source),
        ("c.md", &double),
        ("d.rst", &rst),
    ]);
    let report = run(dir.path(), options()).await.unwrap();
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert_eq!((report.external, fix::changes(&report).len()), (0, 0));
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn names_reserved_for_examples_are_not_checked() {
    let source = "https://api.example.com/v1 http://EXAMPLE.org. http://server.test/ \
                  http://localhost:1/ http://app.localhost/ https://x.invalid/ https://x.example/\n\n\
                  [a](http://localhost:PORT/x) [b](https://me@Example.com:port/) \
                  [c](<https://a.test:$PORT/x>) [d](https://zz.nope/%7Bid%7D)\n";
    let dir = tree(&[("a.md", source)]);
    let report = run(dir.path(), options()).await.unwrap();
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert_eq!(report.external, 0);
    // Other names that end alike are checked.
    let s = MockServer::start().await;
    let gone = check_one(options(), &format!("{}/example.com", s.uri())).await;
    assert!(matches!(gone, Verdict::Broken(_)), "{gone:?}");
    for url in ["http://myexample.com:PORT/", "http://localhost.a.b:PORT/"] {
        let bad = check_one(options(), url).await;
        assert!(matches!(bad, Verdict::Broken(_)), "{url}: {bad:?}");
    }
}

#[tokio::test]
async fn an_anchor_that_cannot_be_known_is_not_called_broken() {
    let page = |heading: &str, link: &str| format!("{heading}\n\n[x]({link})\n");
    let mkdocs = ("mkdocs.yml", "site_name: x\n");
    let settings = ("mkdocs.yml", "- toc:\n    separator: \"_\"\n");
    let inline = ("mkdocs.yml", "x: [{toc: {separator: \"_\"}}]\n");
    let inherit = ("mkdocs.yml", "INHERIT: ../base.yml\n");
    let slugs = ("conf.py", "myst_heading_slug_func = f\n");
    let prefix = ("_config.yml", "kramdown:\n  auto_id_prefix: h-\n");
    let search = ("mkdocs.yml", "- search:\n    separator: '[\\s\\-]+'\n");
    let none = ("other.txt", "");
    // An id in a form that is not read, on any site.
    for (config, text, expected) in [
        (
            none,
            page("## Set up\n{: #set_it}", "#set_it"),
            "unverified",
        ),
        (none, page("## Set up {: .big #set_it}", "#set_it"), "fine"),
        (none, page("(set_it)=\n## Set up", "#set_it"), "unverified"),
        (
            none,
            page("## Set up <!-- #set_it -->", "#set_it"),
            "unverified",
        ),
        (none, page("[](){#set_it}", "#set_it"), "unverified"),
        // The link itself declares nothing, and neither does another attribute.
        (none, page("<a data-id=set_it></a>", "#set_it"), "broken"),
        (none, page("## Set up", "#set_it"), "broken"),
        (
            none,
            "## Set up\n\n[x][r]\n\n[r]: #set_it\n".into(),
            "broken",
        ),
        // Other generators may build the page.
        (none, page("## 1. Install", "#_1-install"), "unverified"),
        (none, page("## Vue.js", "#vue-js"), "unverified"),
        // Letters that they write in different ways.
        (
            mkdocs,
            page("## Instalaci\u{f3}n", "#instalacion"),
            "unverified",
        ),
        (none, page("## Instalaci\u{f3}n", "#instalacion"), "broken"),
        (mkdocs, page("## Install", "#gone"), "broken"),
        // Settings of the site.
        (settings, page("## Set up", "#set_up"), "unverified"),
        (settings, page("## Set up", "#gone"), "unverified"),
        (search, page("## Set up", "#gone"), "broken"),
        (inline, page("## Set up", "#set_up"), "unverified"),
        (inherit, page("## Set up", "#set_up"), "unverified"),
        (prefix, page("## Set up", "#h-set-up"), "unverified"),
        // Content of another file.
        (none, page("-8<- \"p.md\"", "#gone"), "unverified"),
        (none, page("::include{file=p.md}", "#gone"), "unverified"),
        (
            none,
            page("{%-\n  include-markdown \"p.md\"\n%}", "#gone"),
            "unverified",
        ),
        (none, page("{!p.md!}", "#gone"), "unverified"),
        (none, page("[p](a.md ':include')", "#gone"), "unverified"),
        (none, page("`include` is a word", "#gone"), "broken"),
        // Anywhere in the text. In a sample a generator may still read it.
        (
            none,
            page("Intro {% include p.md %}", "#gone"),
            "unverified",
        ),
        (
            none,
            page("- a\n- b {{< include p.md >}} c", "#gone"),
            "unverified",
        ),
        (
            none,
            page("Intro {%\n  include p.md\n%}", "#gone"),
            "unverified",
        ),
        (none, page("Intro {!p.md!}", "#gone"), "unverified"),
        (none, page("Intro {{#include p.md}}", "#gone"), "unverified"),
        (
            none,
            page("Intro <!--#include p.md -->", "#gone"),
            "unverified",
        ),
        (
            none,
            page("See [!INCLUDE [p](a.md)]", "#gone"),
            "unverified",
        ),
        (
            none,
            page("Write `{% include p.md %}` there.", "#gone"),
            "unverified",
        ),
        (
            none,
            page("```\n{% include p.md %}\n```", "#gone"),
            "unverified",
        ),
        (none, page("```{include} p.md\n```", "#gone"), "unverified"),
        (none, page("What {we} include", "#gone"), "broken"),
        (none, page("## Files {#include-files}", "#gone"), "broken"),
        (
            none,
            page("`p.md`: [p](a.md ':include')", "#gone"),
            "unverified",
        ),
        (
            none,
            page("!!! note\n\n    --8<-- \"p.md\"", "#gone"),
            "unverified",
        ),
        (
            none,
            page("=== \"A\"\n\n    {!p.md!}", "#gone"),
            "unverified",
        ),
        (
            none,
            page("- ```{include} p.md\n  ```", "#gone"),
            "unverified",
        ),
        (
            none,
            page("- :::{include} p.md\n  :::", "#gone"),
            "unverified",
        ),
        (none, page("Set { include: true } here.", "#gone"), "broken"),
        (
            none,
            page("<a b={{ include: ['a'] }}></a>", "#gone"),
            "broken",
        ),
        (none, page("Show {!open && 1} here.", "#gone"), "broken"),
        // A heading or an id that only a code sample has: it is never proposed,
        // and a link to it is reported.
        (
            none,
            page(
                "{% highlight md %}\n# Set up\n{% endhighlight %}",
                "#Set_up",
            ),
            "broken",
        ),
        (
            none,
            page(
                "{% highlight md %}\n# Set up\n{% endhighlight %}",
                "#set-up",
            ),
            "unverified",
        ),
        (
            none,
            page(
                "<div>\n{% highlight html %}\n<a id=\"b\"></a>\n{% endhighlight %}\n</div>",
                "#b",
            ),
            "unverified",
        ),
        // Where the tags mean nothing, both headings have a number.
        (
            none,
            page(
                "{% highlight md %}\n\n# Set up\n\n{% endhighlight %}\n\n## Set up",
                "#set-up-1",
            ),
            "unverified",
        ),
        (
            none,
            "{% highlight md %}\n[x](#gone)\n{% endhighlight %}\n".into(),
            "unverified",
        ),
        // Without an end the tag may be only text, and the heading is shown.
        (
            none,
            page("{% highlight md %}\n\n# Set up\n", "#set-up"),
            "fine",
        ),
        (
            none,
            page(
                "{{< highlight md >}}\n<a id=\"set-up\"></a>\n{{< /highlight >}}",
                "#set-up",
            ),
            "unverified",
        ),
        (
            none,
            page("```\n{% highlight a %}\n```\n\n## Set up", "#set-up"),
            "fine",
        ),
        (none, page("We\nimport it from p.md", "#gone"), "broken"),
        (slugs, page("## Set up", "#Set_up"), "unverified"),
        (none, page("} from './p.mdx'", "#gone"), "unverified"),
        (none, page("We include tests.", "#gone"), "broken"),
        (none, page("::: {.code}\n:::", "#gone"), "broken"),
        (none, page("Copy it from [b](a.md).", "#gone"), "broken"),
        // Words that are no attributes.
        (none, page("Set name = value", "#gone"), "broken"),
        // After a tag nobody can tell, so the link is listed, and never dropped.
        (
            none,
            page("<b>x</b>\n\nSet name = value", "#gone"),
            "unverified",
        ),
        (none, page("<b>x</b>", "#gone"), "broken"),
        (
            none,
            page("+++\nname = \"x\"\n+++\n\n<b>x</b>", "#gone"),
            "broken",
        ),
        // A route of an application.
        (none, page("## Guide", "#/guide"), "unverified"),
        (none, page("## Guide", "#!/guide"), "unverified"),
        // Nobody uses the definition.
        (none, "# Set up\n\n[r]: #Set_up\n".into(), "fine"),
        (
            none,
            "# Set up\n\n![x][r]\n\n[r]: #Set_up\n".into(),
            "broken",
        ),
    ] {
        let dir = tree(&[config, ("a.md", &text)]);
        let report = run(dir.path(), options()).await.unwrap();
        let found: Vec<&str> = report
            .findings
            .iter()
            .map(|f| match f.verdict {
                Verdict::Broken(_) => "broken",
                Verdict::Unverified(_) => "unverified",
                _ => "other",
            })
            .collect();
        let expected = if expected == "fine" {
            vec![]
        } else {
            vec![expected]
        };
        assert_eq!(
            found, expected,
            "{} {text}: {:?}",
            config.0, report.findings
        );
    }
}

#[tokio::test]
async fn allowed_prefixes_are_left_alone() {
    let s = MockServer::start().await;
    let options = Options {
        allow: vec![s.uri(), "gone/".into()],
        ..options()
    };
    let dir = tree(&[("a.md", &format!("{}/x [y](gone/z.md)\n", s.uri()))]);
    let report = run(dir.path(), options).await.unwrap();
    assert!(report.findings.is_empty());
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_do_not_escape_the_root() {
    use std::os::unix::fs::symlink;
    let outside = tree(&[("secret.md", "# Secret Heading\n[x](#Secret_Heading)\n")]);
    // Each kind of link, to a page that is there and to one that is not.
    let links = [
        "[](out/secret.md#Secret_Heading)",
        "[](out/gone.md#Secret_Heading)",
        "[](out/secret.md)",
        "[](out/gone.md)",
        "[](out/secret)",
        "[](out/gone)",
        "[](out/secret.html)",
        "[](out/gone.html)",
        "[](/out/secret.md)",
        "[](/out/gone.md)",
        "[](s.md#secret)",
        "[](g.md#secret)",
        // Two pages can be the target, and one leads outside.
        "[](two#x)",
        "[](three#x)",
    ];
    let source = links.join("\n");
    let dir = tree(&[("a.md", &source), ("two.md", ""), ("three.md", "")]);
    for (target, name) in [
        ("", "out"),
        ("secret.md", "s.md"),
        ("gone.md", "g.md"),
        ("secret.md", "two.mdx"),
        ("gone.md", "three.mdx"),
    ] {
        symlink(outside.path().join(target), dir.path().join(name)).unwrap();
    }
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.files, 3);
    let why = "a symbolic link leads out of the scanned folder, so it was not checked";
    let expected = Verdict::Unverified(why.into());
    let verdicts: Vec<_> = report.findings.iter().map(|f| &f.verdict).collect();
    assert_eq!(
        verdicts,
        vec![&expected; links.len()],
        "{}",
        report.render()
    );
    let text = report.render();
    assert!(!text.contains(outside.path().to_str().unwrap()), "{text}");
}

/// Files above the scanned folder change what is checked at most, never the rest.
#[cfg(unix)]
#[tokio::test]
async fn strange_files_above_the_root_change_nothing_else() {
    let page = "# A\n\n[x](gone.md) [y](#none) [z](own.md)\n";
    let files = [("repo/docs/a.md", page), ("repo/docs/own.md", "")];
    let expected = {
        let dir = tree(&files);
        fs::create_dir(dir.path().join("repo/.git")).unwrap();
        let report = run(&dir.path().join("repo/docs"), options()).await;
        report.unwrap().render()
    };
    let secret = "[z-a]do-not-show\n";
    for strange in ["bytes", "folder", "link", "pattern"] {
        let dir = tree(&files);
        fs::create_dir(dir.path().join("repo/.git")).unwrap();
        fs::write(dir.path().join("rules"), secret).unwrap();
        for name in [".gitignore", ".ignore"] {
            let path = dir.path().join("repo").join(name);
            match strange {
                "bytes" => fs::write(path, b"\xff\xfe[z-a]\n").unwrap(),
                "folder" => fs::create_dir(path).unwrap(),
                "link" => std::os::unix::fs::symlink("../rules", path).unwrap(),
                _ => fs::write(path, secret).unwrap(),
            }
        }
        let report = run(&dir.path().join("repo/docs"), options()).await;
        let mut report = report.unwrap();
        let text = report.render();
        assert!(!text.contains("do-not-show"), "{text}");
        let skipped = std::mem::take(&mut report.skipped);
        assert_eq!(skipped.len(), if strange == "link" { 2 } else { 0 });
        assert_eq!(report.render(), expected, "{strange}");
    }
    // The settings of a site too: only the anchors are in doubt.
    for strange in ["bytes", "folder"] {
        let dir = tree(&files);
        fs::create_dir(dir.path().join("repo/.git")).unwrap();
        let path = dir.path().join("repo/mkdocs.yml");
        match strange {
            "bytes" => fs::write(path, b"\xff\xfe").unwrap(),
            _ => fs::create_dir(path).unwrap(),
        }
        let report = run(&dir.path().join("repo/docs"), options()).await;
        let report = report.unwrap();
        let broken = |f: &&provenfix::Finding| matches!(f.verdict, Verdict::Broken(_));
        let broken: Vec<_> = report.findings.iter().filter(broken).collect();
        assert_eq!(broken[0].url, "gone.md", "{strange}");
        assert_eq!(report.findings.len(), 2, "{strange}");
    }
}

#[test]
fn command_line_exit_codes_and_diff() {
    let dir = tree(&[("a.md", "# One Two\n\n[x](#One_Two)\n")]);
    let bin = env!("CARGO_BIN_EXE_provenfix");
    let go = |args: &[&str]| {
        Command::new(bin)
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap()
    };
    assert_eq!(go(&["check"]).status.code(), Some(1));
    let dry = go(&["fix", "--dry-run"]);
    assert_eq!(dry.status.code(), Some(0));
    let diff = String::from_utf8(dry.stdout).unwrap();
    assert!(diff.starts_with("--- a/a.md\n+++ b/a.md\n"), "{diff}");
    assert!(diff.contains("+[x](#one-two)"));
    assert!(dry.stderr.starts_with(b"FIX a.md:3\n"));
    // Without an option it shows the same, writes nothing and says how to write.
    let shown = go(&["fix"]);
    assert_eq!(shown.status.code(), Some(0));
    assert_eq!(String::from_utf8(shown.stdout).unwrap(), diff);
    let report = String::from_utf8(shown.stderr).unwrap();
    let hint = report.strip_prefix(std::str::from_utf8(&dry.stderr).unwrap());
    assert!(hint.unwrap().contains("--write"), "{report}");
    assert_eq!(go(&["fix", "--dry-run", "--write"]).status.code(), Some(2));
    assert_eq!(go(&["check"]).status.code(), Some(1));
    let written = go(&["fix", "--write"]);
    assert_eq!(written.status.code(), Some(0));
    assert_eq!(written.stdout, dry.stderr);
    assert!(written.stderr.is_empty());
    assert_eq!(go(&["check"]).status.code(), Some(0));
    // With nothing to write there is no hint.
    let shown = go(&["fix"]);
    assert!(shown.stdout.is_empty());
    assert!(!String::from_utf8(shown.stderr).unwrap().contains("--write"));
    assert_eq!(go(&["check", "no-such-dir"]).status.code(), Some(2));
    assert_eq!(go(&["check", "--allow", ""]).status.code(), Some(2));
    for (minutes, code) in [("1", 0), ("0", 2), ("x", 2)] {
        let status = go(&["check", "--time-limit", minutes]).status;
        assert_eq!(status.code(), Some(code), "{minutes}");
    }
}

#[test]
fn hostile_text_is_neutralised_in_reports() {
    let dir = tree(&[("a.md", "[x](<gone\u{1b}[31m`.md>)\n")]);
    let out = Command::new(env!("CARGO_BIN_EXE_provenfix"))
        .arg("check")
        .arg(dir.path())
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("BROKEN"), "{text}");
    assert!(!text.contains('\u{1b}') && !text.contains('`'), "{text}");
}

#[tokio::test]
async fn a_link_to_one_of_two_files_is_broken_only_if_both_are() {
    for (second, expected) in [("## Other\n", true), ("## Usage\n", false)] {
        let dir = tree(&[
            ("a.md", "[x](guide#usage)\n"),
            ("guide.md", "## Guide\n"),
            ("guide.mdx", second),
        ]);
        let report = run(dir.path(), options()).await.unwrap();
        let verdict = &report.findings[0].verdict;
        assert_eq!(
            matches!(verdict, Verdict::Broken(_)),
            expected,
            "{verdict:?}"
        );
        assert!(!matches!(verdict, Verdict::Fix { .. }));
    }
}

#[tokio::test]
async fn an_anchor_repair_needs_a_single_source() {
    let dir = tree(&[
        ("a.md", "[x](guide#Set_up)\n"),
        ("guide.md", "## Set up\n"),
        ("guide.mdx", "## Setup\n"),
    ]);
    let report = run(dir.path(), options()).await.unwrap();
    let text = report.render();
    assert!(
        text.contains("guide.md, and guide.mdx can also be the target"),
        "{text}"
    );
    assert_eq!(fix::diff(&fix::changes(&report)), "");

    fs::remove_file(dir.path().join("guide.mdx")).unwrap();
    let report = run(dir.path(), options()).await.unwrap();
    let changes = fix::changes(&report);
    assert_eq!(changes.len(), 1, "{}", report.render());
    assert_eq!(changes[0].after, "[x](guide#set-up)\n");
}

#[tokio::test]
async fn a_link_to_one_of_three_files_is_broken_only_if_all_are() {
    for (third, expected) in [("## Other\n", true), ("## Usage\n", false)] {
        let dir = tree(&[
            ("a.md", "[x](guide.html#usage)\n"),
            ("guide.html.md", "## Guide\n"),
            ("guide.md", "## Guide\n"),
            ("guide.mdx", third),
        ]);
        let report = run(dir.path(), options()).await.unwrap();
        let verdict = &report.findings[0].verdict;
        let broken = matches!(verdict, Verdict::Broken(_));
        assert_eq!(broken, expected, "{verdict:?}");
    }
    // The path may start at another folder, also when it can mean two files.
    for (git, expected) in [(".git/HEAD", true), ("other", false)] {
        let dir = tree(&[
            (git, ""),
            ("a.md", "[x](/guide#usage)\n"),
            ("guide.md", "## Guide\n"),
            ("guide.mdx", "## Guide\n"),
        ]);
        let report = run(dir.path(), options()).await.unwrap();
        let verdict = &report.findings[0].verdict;
        let broken = matches!(verdict, Verdict::Broken(_));
        assert_eq!(broken, expected, "{git}: {verdict:?}");
    }
}

#[tokio::test]
async fn settings_are_found_up_to_the_top_of_the_repository() {
    let dir = tree(&[
        ("mkdocs.yml", "- toc:\n    separator: \"_\"\n"),
        (".git/HEAD", ""),
        ("docs/en/a.md", "[x](#set_up)\n\n## Set up\n"),
    ]);
    let report = run(&dir.path().join("docs/en"), options()).await.unwrap();
    assert!(matches!(report.findings[0].verdict, Verdict::Unverified(_)));
}

#[tokio::test]
async fn long_lines_of_signs_are_read_in_linear_time() {
    let signs = format!("{{{}\n\n[x](#gone)\n", ":#".repeat(500_000));
    let tags = "{% highlight a %}[x](b.md){% endhighlight %} ".repeat(20_000);
    let folders = format!("[x]({}b)\n", "a/".repeat(500_000));
    for text in [signs, tags, folders] {
        let dir = tree(&[("a.md", &text)]);
        let start = std::time::Instant::now();
        run(dir.path(), options()).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(30));
    }
}

#[tokio::test]
async fn an_address_of_the_site_is_not_a_missing_file() {
    let page = "[a](../b/) [b](../release-1.2/#x) [c](../../top) [d](../gone/) [e](LICENCE)\n";
    let files = [
        ("docs/x/a.md", page),
        ("docs/x/b.md", ""),
        ("docs/x/release-1.2.md", ""),
        ("docs/top/index.md", ""),
        // This one leaves the scanned folder.
        ("up.md", "[f](../gone/)\n"),
    ];
    const SITE: &str = "UUUBBU";
    for (settings, expected) in [
        ("mkdocs.yml", SITE),
        ("astro.config.mjs", SITE),
        ("docusaurus.config.js", SITE),
        // GitHub shows these as files.
        ("other.yml", "BBBBBU"),
    ] {
        let dir = tree(&[&files[..], &[(settings, "")]].concat());
        let report = run(dir.path(), options()).await.unwrap();
        let verdicts = report.findings.iter().map(|f| match f.verdict {
            Verdict::Unverified(_) => 'U',
            Verdict::Broken(_) => 'B',
            _ => '?',
        });
        assert_eq!(verdicts.collect::<String>(), expected, "{settings}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_site_address_may_lead_to_a_symlink_on_disk() {
    use std::os::unix::fs::symlink;

    let page = "[a](../guide/) [b](../book/) [c](../gone/) [d](../topic/) \
                [e](../Guide/) [f](../dead/) [g](../away/) \
                [h](away.md) [i](../both/)\n";
    let dir = tree(&[
        ("mkdocs.yml", "site_name: Test\n"),
        ("docs/a.md", page),
        ("README.md", ""),
        ("chapters/index.md", ""),
        ("docs/Topic.md", ""),
        ("docs/both/index.md", ""),
    ]);
    let docs = dir.path().join("docs");
    symlink("../README.md", docs.join("guide.md")).unwrap();
    symlink("../chapters", docs.join("book")).unwrap();
    symlink("absent.md", docs.join("dead.md")).unwrap();
    let outside = tree(&[("other.md", "")]);
    let target = outside.path().join("other.md");
    symlink(&target, docs.join("away.md")).unwrap();
    symlink(&target, docs.join("both.md")).unwrap();

    let guide = if docs.join("Guide.md").try_exists().unwrap() {
        'U'
    } else {
        'B'
    };
    let report = run(dir.path(), options()).await.unwrap();
    let verdicts = report.findings.iter().map(|f| match f.verdict {
        Verdict::Unverified(_) => 'U',
        Verdict::Broken(_) => 'B',
        _ => '?',
    });
    assert_eq!(
        verdicts.collect::<String>(),
        format!("UUBB{guide}BUUU"),
        "{}",
        report.render()
    );
    assert_eq!(report.findings[6].verdict, report.findings[7].verdict);
    assert!(
        matches!(&report.findings[8].verdict, Verdict::Unverified(why) if why.contains("docs/both/index.md"))
    );
    assert!(fix::changes(&report).is_empty());

    fs::remove_file(target).unwrap();
    assert_eq!(
        run(dir.path(), options()).await.unwrap().render(),
        report.render()
    );
}

#[tokio::test]
async fn mkdocs_site_addresses_do_not_prove_which_page_owns_an_anchor() {
    for (path, published, source) in [
        ("../b/", "docs/x/b.md", "docs/b.md"),
        ("../b/index.html", "docs/x/b.md", "docs/b/index.md"),
        ("../b.md/", "docs/x/b.md/index.md", "docs/b.md.md"),
        ("../b/", "docs/x/b.mkd", "docs/b.md"),
        ("../b/", "docs/x/b/index.html", "docs/b.md"),
    ] {
        let dir = tree(&[
            ("mkdocs.yml", "site_name: Demo\nuse_directory_urls: true\n"),
            ("docs/x/a.md", &format!("[x]({path}#set_up)\n")),
            (published, "<a id=\"set_up\"></a>\n"),
            (source, "## Set up\n"),
        ]);
        let report = run(dir.path(), options()).await.unwrap();
        assert_eq!(report.findings.len(), 1, "{published}");
        let Verdict::Unverified(why) = &report.findings[0].verdict else {
            panic!("{published}: {:?}", report.findings);
        };
        assert!(
            why.contains("MkDocs") && why.replace('\\', "/").contains(source),
            "{why}"
        );
        assert!(fix::changes(&report).is_empty());
    }
}

#[tokio::test]
async fn mkdocs_needs_exact_source_links_even_from_an_index_page() {
    let index = "docs/x/index.md";
    for (file, settings) in [
        (index, "site_name: Demo\n"),
        (
            index,
            "use_directory_urls: false\nuse_directory_urls: true\n",
        ),
        (index, "extra: {\nuse_directory_urls: false\n}\n"),
        (
            "docs/x/a.md",
            "site_name: Demo\nuse_directory_urls: false\n",
        ),
        (
            "docs/x/a.md",
            "site_name: \"Demo\nuse_directory_urls: false\nmore: text\"\n",
        ),
    ] {
        let dir = tree(&[
            ("docs/x/mkdocs.yaml", settings),
            (
                file,
                "[x](../b/#set_up) [y](../b.md/?q=1#set_up) \
                 [z](../b.md%2F#set_up) [h](../b.html#set_up)\n",
            ),
            ("docs/b.md", "## Set up\n"),
        ]);
        let report = run(dir.path(), options()).await.unwrap();
        assert_eq!(report.findings.len(), 4, "{settings}");
        for finding in &report.findings {
            assert!(
                matches!(finding.verdict, Verdict::Unverified(_)),
                "{finding:?}"
            );
        }
        assert!(fix::changes(&report).is_empty());
    }
}

#[tokio::test]
async fn directory_urls_can_point_to_another_page_without_known_mkdocs_settings() {
    // From /x/a/, ../b/ opens /x/b/, not the page the file lookup found.
    for settings in [
        ("other.yml", "site_name: Demo\n"),
        ("site/mkdocs.yml", "site_name: Demo\ndocs_dir: ../docs\n"),
        ("hugo.toml", ""),
        ("eleventy.config.js", ""),
        ("zola.toml", ""),
        ("astro.config.mjs", ""),
        ("docusaurus.config.js", ""),
        ("_config.yml", "baseurl: ''\npermalink: pretty\n"),
        // Only the location of the Hexo settings matters to this check.
        ("site/_config.yml", "source_dir: ../docs\n"),
        ("conf.py", "extensions = ['myst_parser']\n"),
    ] {
        let dir = tree(&[
            settings,
            ("docs/x/a.md", "[x](../b/#set_up)\n"),
            ("docs/x/b.md", "<a id=\"set_up\"></a>\n"),
            ("docs/b.md", "## Set up\n"),
        ]);
        let report = run(dir.path(), options()).await.unwrap();
        assert_eq!(report.findings.len(), 1, "{settings:?}");
        assert!(
            matches!(&report.findings[0].verdict, Verdict::Unverified(why)
                if why.replace('\\', "/").contains("docs/b.md")),
            "{settings:?}: {:?}",
            report.findings
        );
        assert!(fix::changes(&report).is_empty());
    }
}

#[tokio::test]
async fn repairs_agree_with_published_addresses() {
    // A tiny site manifest. Publish aliases *from* the assigned addresses.
    // Keep every owner of a URL, including the page containing the links.
    type Page<'a> = (&'a str, &'a str); // file, public path ("" for the site root)
    fn publish<'a>(pages: &[Page<'a>]) -> std::collections::HashMap<String, Vec<&'a str>> {
        let mut site = std::collections::HashMap::<_, Vec<_>>::new();
        for &(file, address) in pages {
            for suffix in [
                "",
                "/",
                ".html",
                ".html/",
                "/index",
                "/index/",
                "/index.html",
                "/index.html/",
            ] {
                site.entry(format!("{address}{suffix}"))
                    .or_default()
                    .push(file);
            }
        }
        site
    }

    async fn check(
        page: Page<'_>,
        target: Page<'_>,
        rival: Option<Page<'_>>,
        stem: &str,
        errors: &mut Vec<String>,
    ) -> (usize, usize, usize) {
        // Positive controls, separate from the site lookup below. Each has
        // four spellings, with and without "./" and ".html". Leave out the
        // disputed nested index linked from x/index.md itself.
        let control = rival.is_none()
            && match stem {
                "b" | "b/index" | "v1.2" | "v1.2/index" | "c/b" | "c/b/index" => true,
                "index" => page == target,
                "index/index" => page.0 != "x/index.md",
                _ => false,
            };
        let mut links = Vec::new();
        for start in ["", "./"] {
            for tail in ["", "/", ".html", ".html/", ".md"] {
                let required = tail == ".md" || (control && matches!(tail, "" | ".html"));
                links.push((format!("{start}{stem}{tail}#set_up"), required));
            }
        }
        if stem == "index" {
            links.push((".#set_up".into(), false));
        }

        // Only the file used for a repair lacks the original anchor.
        let mut text: String = links
            .iter()
            .map(|(url, _)| format!("[x]({url})\n"))
            .collect();
        let mut pages = vec![page];
        let mut files = Vec::new();
        let anchor = "<a id=\"set_up\"></a>\n";
        if page == target {
            text.push_str("\n## Set up\n");
        } else {
            text.push('\n');
            text.push_str(anchor);
            pages.push(target);
            files.push((target.0, "## Set up\n"));
        }
        if let Some(other) = rival {
            pages.push(other);
            files.push((other.0, anchor));
        }
        files.push((page.0, text.as_str()));
        let dir = tree(&files);
        let report = run(dir.path(), options()).await.unwrap();
        if report.links != links.len() {
            errors.push(format!(
                "{pages:?} {stem}: read {} of {} links",
                report.links,
                links.len()
            ));
        }

        let site = publish(&pages);
        let bases =
            ["/", ""].map(|end| Url::parse(&format!("https://site.test{}{end}", page.1)).unwrap());
        let (mut inferred, mut exact) = (0, 0);
        for (url, required) in &links {
            let answers = bases.each_ref().map(|base| {
                let result = base.join(url).unwrap();
                let owners = site
                    .get(result.path())
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                (base.path(), result, owners)
            });
            let finding = report.findings.iter().find(|f| f.url == *url);
            let path = url.split_once('#').unwrap().0;
            if let Some(Verdict::Fix { new, evidence }) = finding.map(|f| &f.verdict) {
                if path.ends_with(".md") {
                    exact += 1;
                } else {
                    inferred += 1;
                }
                if !evidence
                    .replace('\\', "/")
                    .starts_with(&format!("{} ", target.0))
                    || *new != format!("{path}#set-up")
                    || answers
                        .iter()
                        .any(|(_, _, owners)| owners.iter().any(|&owner| owner != target.0))
                {
                    errors.push(format!("{pages:?} {url}: {evidence} -> {new}, {answers:?}"));
                }
            } else if *required {
                errors.push(format!(
                    "{pages:?} {url}: missing repair, {finding:?}, {answers:?}"
                ));
            }
        }
        (links.len(), inferred, exact)
    }

    let mut errors = Vec::new();
    let (mut cases, mut inferred, mut exact) = (0, 0, 0);
    // Each row assigns public paths explicitly, independently of the file lookup.
    // The last row has a real directory called index, with its own landing page.
    for (name, child, sibling, top) in [
        ("b", "/x/a/b", "/x/b", "/b"),
        ("b/index", "/x/a/b", "/x/b", "/b"),
        ("v1.2", "/x/a/v1.2", "/x/v1.2", "/v1.2"),
        ("v1.2/index", "/x/a/v1.2", "/x/v1.2", "/v1.2"),
        ("c/b", "/x/a/c/b", "/x/c/b", "/c/b"),
        ("c/b/index", "/x/a/c/b", "/x/c/b", "/c/b"),
        ("index", "/x/a", "/x", ""),
        ("index/index", "/x/a/index", "/x/index", "/index"),
    ] {
        for (page, nearby) in [
            (("x/a.md", "/x/a"), [child, sibling]),
            (("x/index.md", "/x"), [sibling, top]),
            (("x/_index.md", "/x"), [sibling, top]),
            (("x/README.md", "/x"), [sibling, top]),
        ] {
            for (prefix, dir, address, locations) in [
                ("", "x/", sibling, nearby),
                ("../", "", top, [sibling, top]),
            ] {
                let source = format!("{dir}{name}.md");
                let stem = format!("{prefix}{name}");
                let mut rivals = vec![None];
                for at in locations {
                    let folder = at.trim_start_matches('/');
                    if !folder.is_empty() && name != "index/index" {
                        let (parent, leaf) = at.rsplit_once('/').unwrap();
                        let upper = leaf.to_ascii_uppercase();
                        rivals.extend([
                            Some((format!("{folder}.md"), at)),
                            Some((format!("{folder}.adoc"), at)),
                            Some((
                                format!("{parent}/{upper}.njk")
                                    .trim_start_matches('/')
                                    .to_owned(),
                                at,
                            )),
                        ]);
                    }
                    for file in ["index.md", "_index.md", "README.md"] {
                        rivals.push(Some((
                            format!("{folder}/{file}")
                                .trim_start_matches('/')
                                .to_owned(),
                            at,
                        )));
                    }
                }
                for rival in &rivals {
                    if rival
                        .as_ref()
                        .is_some_and(|(file, _)| file == page.0 || file == &source)
                    {
                        continue;
                    }
                    let other = rival.as_ref().map(|(file, at)| (file.as_str(), *at));
                    let (count, fixed, direct) =
                        check(page, (&source, address), other, &stem, &mut errors).await;
                    cases += count;
                    inferred += fixed;
                    exact += direct;
                }
            }
        }
    }
    assert!(
        errors.is_empty(),
        "{} mismatches in {cases} cases, {inferred} inferred and {exact} exact repairs:\n{}",
        errors.len(),
        errors.join("\n")
    );
    // 693 trees with ten links each, plus 36 links to ".". Exact source
    // links must never hide a regression that refuses all inferred repairs.
    assert_eq!((cases, inferred, exact), (6_966, 112, 1_386));
}

#[tokio::test]
async fn a_site_address_can_also_name_a_child_of_the_published_page() {
    let children = [
        ("../b", "b.md", "x/b.md"),
        ("%2E%2E/b?q=1", "b.md", "x/b.md"),
        ("../b/index.html", "b/index.md", "x/b.md"),
        ("b/", "x/b.md", "x/a/b.md"),
        ("b%2F?q=1", "x/b.md", "x/a/b.md"),
        ("../b.md/", "b.md", "x/b.md/index.md"),
        ("b.md/.", "x/b.md", "x/a/b.md/index.md"),
        ("./b", "x/b.md", "x/a/b.md"),
        ("./b", "x/b.md", "x/a/B.md"),
        ("./b", "x/b.md", "x/a/b.astro"),
        ("./b", "x/b.md", "x/a/b.mkd"),
        ("./b", "x/b.md", "x/a/b.html"),
        ("./b", "x/b.md", "x/a/b.rst"),
        ("./b", "x/b.md", "x/a/b.ipynb"),
        ("./b", "x/b.md", "x/a/b.adoc"),
        ("./b", "x/b.md", "x/a/b.njk"),
        ("b", "x/b.mdx", "x/a/b/index.md"),
        ("./b.html", "x/b.md", "x/a/b.html"),
        ("./b.html", "x/b.md", "x/a/b/index.njk"),
        ("./b.html", "x/b.md", "x/a/b.adoc"),
        ("./b/index.html", "x/b/index.md", "x/a/b.md"),
        ("./b/index.html", "x/b/index.md", "x/a/b/_index.adoc"),
        ("./b/index", "x/b/index.md", "x/a/b.ipynb"),
        ("./b/index", "x/b/index.md", "x/a/b/README.njk"),
        ("./c/b", "x/c/b.md", "x/a/c/b.njk"),
        ("./c/b", "x/c/b.md", "x/a/C/b.md"),
        ("./b.html", "x/b.md", "x/a/b.md"),
        ("./b.html", "x/b.md", "x/a/b/index.md"),
        ("./b/index.html", "x/b/index.md", "x/a/b/index.md"),
        ("./b/index", "x/b/index.md", "x/a/b.md"),
        ("./b/index", "x/b/index.md", "x/a/b/index.md"),
        ("./v1.2", "x/v1.2.md", "x/a/v1.2.md"),
        ("./v1.2", "x/v1.2.md", "x/a/v1.2/index.md"),
        ("./v1.2.html", "x/v1.2.md", "x/a/v1.2.md"),
        ("./c/b/index.html", "x/c/b/index.md", "x/a/c/b.adoc"),
    ];
    for (page, path, source, published) in children
        .into_iter()
        .map(|(link, source, child)| ("x/a.md", link, source, child))
        .chain([
            ("x/a.md", "./b/index.html", "x/b/index.md", "x/b.md"),
            ("x/index.md", "./b.html", "x/b.md", "b.md"),
            ("x/README.md", "./b", "x/b.md", "x/README/b.md"),
            ("x/_index.md", "./b", "x/b.md", "x/_index/b.md"),
        ])
    {
        let dir = tree(&[
            (page, &format!("[x]({path}#set_up)\n")),
            (source, "## Set up\n"),
            (published, "<a id=\"set_up\"></a>\n"),
        ]);
        let report = run(dir.path(), options()).await.unwrap();
        assert_eq!(report.findings.len(), 1, "{path}");
        assert!(
            matches!(report.findings[0].verdict, Verdict::Unverified(_)),
            "{path}: {:?}",
            report.findings
        );
        assert!(fix::changes(&report).is_empty());

        // Only the index still has the competing page.
        let command = |program: &str, args: &[&str]| {
            let out = Command::new(program)
                .args(args)
                .current_dir(dir.path())
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env("GIT_CONFIG_GLOBAL", dir.path().join("no-config"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{path} {published}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        command("git", &["init", "-q"]);
        command("git", &["add", "."]);
        fs::remove_file(dir.path().join(published)).unwrap();
        let text = command(env!("CARGO_BIN_EXE_provenfix"), &["check", "--staged"]);
        assert!(
            text.contains(&format!("UNVERIFIED {page}:1")),
            "{path} {published}: {text}"
        );
        assert!(!text.contains("#set-up"), "{path} {published}: {text}");
    }
}

#[tokio::test]
async fn exact_sources_and_unambiguous_siblings_still_allow_repairs() {
    let off = "site_name: Demo # use_directory_urls\nuse_directory_urls: false # flat\n";
    for (settings, path) in [
        (("mkdocs.yml", ""), "../b.md"),
        (("mkdocs.yml", ""), ""),
        (("mkdocs.yml", off), "../b.md"),
        (("other.yml", ""), "../b.md"),
        (("astro.config.mjs", ""), "../b.md"),
        (("docusaurus.config.js", ""), "./b"),
        ((".vitepress/config.ts", ""), "./b"),
        (("other.yml", ""), "b?next=../"),
        (("other.yml", ""), "./b.html"),
        (("other.yml", ""), "../b%2Emd?q=1"),
    ] {
        let sibling = if path.starts_with("../") {
            "<a id=\"set_up\"></a>\n"
        } else {
            "## Set up\n"
        };
        let dir = tree(&[
            settings,
            ("docs/x/a.md", &format!("## Set up\n\n[x]({path}#set_up)\n")),
            ("docs/b.md", "## Set up\n"),
            ("docs/x/b.md", sibling),
            ("docs/x/a/other.md", ""),
            ("docs/x/a/book.md", ""),
            ("docs/x/a/c/b.njk", ""),
        ]);
        let report = run(dir.path(), options()).await.unwrap();
        let changes = fix::changes(&report);
        assert_eq!(
            changes.len(),
            1,
            "{settings:?} {path}: {:?}",
            report.findings
        );
        assert_eq!(
            changes[0].after,
            format!("## Set up\n\n[x]({path}#set-up)\n")
        );
    }
}

#[tokio::test]
async fn adding_mkdocs_settings_after_the_check_stops_the_write() {
    let link = "[x](./b#set_up)\n";
    let dir = tree(&[("docs/x/a.md", link), ("docs/x/b.md", "## Set up\n")]);
    let report = run(dir.path(), options()).await.unwrap();
    let changes = fix::changes(&report);
    assert_eq!(changes.len(), 1);
    fs::write(dir.path().join("mkdocs.yml"), "site_name: Demo\n").unwrap();
    let error = fix::write(dir.path(), &changes).unwrap_err();
    assert!(error.to_string().contains("the target of ./b#set_up"));
    assert_eq!(
        fs::read_to_string(dir.path().join("docs/x/a.md")).unwrap(),
        link
    );
}

#[tokio::test]
async fn anchors_of_more_generators_are_not_changed() {
    let page = "[x](#Set_up)\n\n## Set up\n";
    for (name, settings, page, fixed) in [
        ("other.js", "slugify", page, true),
        ("eleventy.config.js", "", page, true),
        ("eleventy.config.js", "slugify", page, false),
        ("vuepress.config.js", "slugify", page, false),
        ("astro.config.mjs", "slugify", page, false),
        ("zola.toml", "slugify", page, false),
        // Pandoc starts at the first letter and keeps periods.
        (
            "_quarto.yml",
            "",
            "[x](#a-b)\n\n## 1. A & b\n\n## AB\n",
            false,
        ),
        (
            "_quarto.yml",
            "",
            "[x](#node.js-1.0)\n\n## Node.js 1.0\n",
            false,
        ),
    ] {
        let dir = tree(&[(name, settings), ("a.md", page)]);
        let report = run(dir.path(), options()).await.unwrap();
        let verdict = &report.findings[0].verdict;
        let expected = match fixed {
            true => matches!(verdict, Verdict::Fix { .. }),
            false => matches!(verdict, Verdict::Unverified(_)),
        };
        assert!(expected, "{name}: {verdict:?}");
    }
    // Settings behind a symbolic link are not read, so they may say anything.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tree(&[("mkdocs.yml", ""), ("config.js", ""), ("y.md", "")]);
        // The file itself, or the folder that it is in.
        for (link, target) in [("mkdocs.yml", "mkdocs.yml"), (".vitepress", "")] {
            let dir = tree(&[("a.md", page)]);
            symlink(outside.path().join(target), dir.path().join(link)).unwrap();
            let report = run(dir.path(), options()).await.unwrap();
            let verdict = &report.findings[0].verdict;
            assert!(matches!(verdict, Verdict::Unverified(_)), "{link}");
        }
        // A site address that leads outside gets the same verdict as a direct link.
        let dir = tree(&[
            ("mkdocs.yml", ""),
            ("c/d.md", "[x](../out/y/) [y](../gone/)\n"),
        ]);
        symlink(outside.path(), dir.path().join("c/out")).unwrap();
        let report = run(dir.path(), options()).await.unwrap();
        let why = "a symbolic link leads out of the scanned folder, so it was not checked";
        assert_eq!(report.findings[0].verdict, Verdict::Unverified(why.into()));
        // A page that is missing inside is still broken.
        assert!(matches!(report.findings[1].verdict, Verdict::Broken(_)));
    }
    // Settings that are not UTF-8 may change the anchors.
    let dir = tree(&[("a.md", page)]);
    fs::write(dir.path().join("mkdocs.yml"), b"site_name: caf\xe9\n").unwrap();
    let report = run(dir.path(), options()).await.unwrap();
    assert!(matches!(report.findings[0].verdict, Verdict::Unverified(_)));
}

#[tokio::test]
async fn a_host_of_a_local_network_is_not_requested() {
    let local = r#"Unverified("not requested: a host without a dot is a name of a local network")"#;
    let blocked = r#"Blocked("address is not public")"#;
    for (url, expected) in [
        ("http://jenkins/", local),
        ("http://NAS:8080/x", local),
        ("https://wiki./x", local),
        // Neither of these is a name.
        ("http://[::1]/x", blocked),
        ("http://2130706433/x", blocked),
        ("http://jenkins:PORT/x", r#"Broken("not a valid URL")"#),
    ] {
        let verdict = check_one(Options::default(), url).await;
        assert_eq!(format!("{verdict:?}"), expected, "{url}");
    }
    // Written twice, the scheme is taken for a host. The answer for such a name
    // depends on the network.
    for url in ["https://https://a.b/c", "http://www/x", "http://www./x"] {
        let verdict = check_one(options(), url).await;
        assert_ne!(format!("{verdict:?}"), local, "{url}");
    }
}

/// Text that only starts like a link is not one.
#[tokio::test]
async fn only_a_link_that_ends_is_changed() {
    let s = MockServer::start().await;
    reply(&s, "/a", moved(301, "/a/")).await;
    reply(&s, "/a/", ok()).await;
    let url = format!("{}/a", s.uri());
    for (after, fixed) in [
        (")", true),
        (" )", true),
        (" \"The title\")", true),
        (" \"The (new) title\")", true),
        (" 'see ](x)')", true),
        ("\n'The title' ).", true),
        (" (The title)) and (b)", true),
        ("", false),
        (" and more text.", false),
        (" (b)", false),
        (" \"The title\"", false),
        (" extra)", false),
        (" \"The title\" extra)", false),
        (" \"The | title\")", false),
        (" (The (new title))", false),
    ] {
        for (open, close) in [("", ""), ("<", ">")] {
            let page = format!("See [x]({open}{url}{close}{after}\n");
            let report = run(tree(&[("a.md", &page)]).path(), options())
                .await
                .unwrap();
            let verdict = &report.findings[0].verdict;
            let expected = match fixed {
                true => matches!(verdict, Verdict::Fix { .. }),
                false => matches!(verdict, Verdict::Uncertain(_)),
            };
            assert!(expected, "{page}: {verdict:?}");
        }
    }
    for page in [
        // A link in the text of another one leaves the outer one as text.
        format!("See [a [b](a.md) c]({url}) here.\n"),
        // So does the end of a cell.
        format!("| a | b |\n|---|---|\n| [x | y]({url}) |\n"),
    ] {
        let report = run(tree(&[("a.md", &page)]).path(), options())
            .await
            .unwrap();
        let verdicts: Vec<_> = report.findings.iter().map(|f| &f.verdict).collect();
        assert!(
            matches!(verdicts[..], [Verdict::Uncertain(_)]),
            "{page}: {verdicts:?}"
        );
    }
}

/// MyST, the Markdown of Sphinx, finds `(name)=` in any page of the site.
#[tokio::test]
async fn a_label_of_myst_is_not_a_missing_file() {
    const RULES: &str = "# Rules\n\n(labels/size)=\n## Size\n\nText.\n(two words)=\n";
    let heading = "[x](#Size_Rule)\n\n## Size rule\n";
    for (page, other, expected) in [
        ("[x](labels/size)\n", RULES, "U"),
        ("[x](<two words>)\n", RULES, "U"),
        ("[x](two%20words)\n", RULES, "U"),
        // Upper and lower case do not count.
        ("[x](Labels/Size)\n", RULES, "U"),
        ("[x](size)\n\n(size)=\n## Size\n", "", "U"),
        // With `#` it is broken on GitHub, and this page may not be of the site.
        ("[x](#labels/size)\n", RULES, "B"),
        // The label may be the target, so the heading here is no repair.
        (heading, "(Size_Rule)=\n# Other\n", "B"),
        (heading, "(size_rule)=\n# Other\n", "B"),
        (heading, "(Size)=\n# Other\n", "F"),
        // Nobody defines these.
        ("[x](labels/gone)\n", RULES, "B"),
        ("[x](size)\n", "Text (size)= here.\n", "B"),
        ("[x](size)\n", "```md\n(size)=\n```\n", "B"),
        ("[x](size)\n", "Text.\n\n    (size)=\n", "B"),
        ("[x](size)\n", "<!--\n(size)=\n-->\n", "B"),
        ("[x](size)\n", "```\n(no)=\n```\n\n(size)=\n", "U"),
        // A file is still the target.
        ("[x](b)\n", "(b)=\n", ""),
        ("[x](b#gone)\n", "(b)=\n", "B"),
    ] {
        let dir = tree(&[("a.md", page), ("b.md", other)]);
        let report = run(dir.path(), options()).await.unwrap();
        let verdicts: String = report
            .findings
            .iter()
            .map(|finding| match finding.verdict {
                Verdict::Unverified(_) | Verdict::Uncertain(_) => 'U',
                Verdict::Broken(_) => 'B',
                Verdict::Fix { .. } => 'F',
                _ => '?',
            })
            .collect();
        assert_eq!(verdicts, expected, "{page} {other}: {:?}", report.findings);
    }
}

/// A README is seldom a page of the site, and GitHub knows no labels.
#[tokio::test]
async fn a_label_of_the_site_does_not_excuse_a_readme() {
    let dir = tree(&[
        (
            "README.md",
            "[x](#installation)\n\n[y](#Getting_Started)\n\n## Getting Started\n",
        ),
        ("docs/conf.py", ""),
        (
            "docs/setup.md",
            "(installation)=\n(getting_started)=\n# Setup\n",
        ),
    ]);
    let report = run(dir.path(), options()).await.unwrap();
    let [first, second] = &report.findings[..] else {
        panic!("{:?}", report.findings);
    };
    assert!(matches!(first.verdict, Verdict::Broken(_)), "{first:?}");
    // The heading is named, and the person decides.
    assert!(
        matches!(&second.verdict, Verdict::Broken(why) if why.starts_with("#getting-started may be right")),
        "{second:?}"
    );
}

#[tokio::test]
async fn an_ambiguous_heading_link_names_the_competing_headings() {
    // Not in the order of the alphabet, which is `re-sign`, `resign`.
    for (page, said) in [
        (
            "# Resign\n# Re sign\n[x](#ReSign)\n",
            "  #ReSign\n  no anchor #ReSign in a.md\n  \
             #resign, #re-sign have the same letters and digits, so no repair is chosen\n1 files",
        ),
        (
            "# Resign\n# Re sign\n# R esign\n# Res ign\n# Resi gn\n[x](#ReSign)\n",
            "  #ReSign\n  no anchor #ReSign in a.md\n  \
             #resign, #re-sign, #r-esign and 2 more have the same letters and digits, \
             so no repair is chosen\n1 files",
        ),
        // No heading competes for it.
        (
            "# Resign\n[x](#gone)\n",
            "  #gone\n  no anchor #gone in a.md\n1 files",
        ),
    ] {
        let dir = tree(&[("a.md", page)]);
        let report = run(dir.path(), options()).await.unwrap();
        let text = report.render();
        assert_eq!(report.findings.len(), 1, "{text}");
        assert!(matches!(report.findings[0].verdict, Verdict::Broken(_)));
        assert!(text.contains(said), "{text}");
        assert!(fix::changes(&report).is_empty(), "{page}");
    }
}

/// The report of a page with these links.
async fn report_of(options: Options, urls: &[String]) -> String {
    let page: String = urls.iter().map(|url| format!("[x]({url})\n")).collect();
    let dir = tree(&[("a.md", &page)]);
    run(dir.path(), options).await.unwrap().render()
}

#[tokio::test]
async fn a_report_with_many_unchecked_addresses_says_so_first() {
    let s = MockServer::start().await;
    let wait = ResponseTemplate::new(429).insert_header("retry-after", "600");
    Mock::given(wiremock::matchers::path_regex("^/busy"))
        .respond_with(wait)
        .mount(&s)
        .await;
    let urls: Vec<_> = (0..8).map(|i| format!("{}/busy{i}", s.uri())).collect();
    let text = report_of(options(), &urls).await;
    let top = "NOT CHECKED: 8 of 8 external URLs could not be checked\n  \
               127.0.0.1: 8 (rate limit)\nUNVERIFIED a.md:1\n";
    assert!(text.starts_with(top), "{text}");
    let last = text.lines().last().unwrap();
    assert!(last.starts_with("1 files, 8 links, "), "{text}");
}

#[tokio::test]
async fn unchecked_hosts_are_ordered_and_limited_to_three() {
    // A name without a dot is never requested.
    let urls = [
        "wiki/1",
        "nas/1",
        "jenkins/1",
        "build/1",
        "jenkins/2",
        "nas/2",
        "jenkins/3",
    ]
    .map(|url| format!("http://{url}"));
    let text = report_of(options(), &urls).await;
    let top = "NOT CHECKED: 7 of 7 external URLs could not be checked\n  \
               jenkins: 3 (name of a local network)\n  \
               nas: 2 (name of a local network)\n  \
               build: 1 (name of a local network)\n  \
               and 1 more host\nUNVERIFIED a.md:1\n";
    assert!(text.starts_with(top), "{text}");
}

#[tokio::test]
async fn unchecked_addresses_are_counted_by_reason() {
    let s = MockServer::start().await;
    // The 429 answers come late. A host that has only answered 429 is paused
    // sooner, and then the other links would not be requested.
    let late = Duration::from_millis(300);
    for (route, status, delay) in [("^/limited", 429, late), ("^/down", 503, Duration::ZERO)] {
        Mock::given(wiremock::matchers::path_regex(route))
            .respond_with(ResponseTemplate::new(status).set_delay(delay))
            .mount(&s)
            .await;
    }
    let base = s.uri();
    // Fewer than ten answers with 429, so that the host is not paused.
    let urls: Vec<_> = ["limited1", "limited2", "down1", "down2", "down3"]
        .map(|path| format!("{base}/{path}"))
        .into();
    let text = report_of(options(), &urls).await;
    let top = "NOT CHECKED: 5 of 5 external URLs could not be checked\n  \
               127.0.0.1: 5 (rate limit 2, unclear answer 3)\nUNVERIFIED a.md:1\n";
    assert!(text.starts_with(top), "{text}");

    let late = Options {
        time_limit: Duration::ZERO,
        ..options()
    };
    let text = report_of(late, &urls).await;
    assert!(text.contains("  127.0.0.1: 5 (time limit)\n"), "{text}");
    assert!(text.contains("\nCUT SHORT: "), "{text}");
}

#[tokio::test]
async fn a_small_share_of_unchecked_addresses_adds_nothing() {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::path_regex("^/ok"))
        .respond_with(ok())
        .mount(&s)
        .await;
    let base = s.uri();
    // At least five, and at least a quarter.
    for (unchecked, working, said) in [(4, 0, false), (5, 15, true), (5, 16, false)] {
        let local = (0..unchecked).map(|i| format!("http://nas/{i}"));
        let urls: Vec<_> = local
            .chain((0..working).map(|i| format!("{base}/ok{i}")))
            .collect();
        let text = report_of(options(), &urls).await;
        assert_eq!(text.starts_with("NOT CHECKED: "), said, "{text}");
        if !said {
            assert!(text.starts_with("UNVERIFIED a.md:1\n"), "{text}");
        }
    }
}
