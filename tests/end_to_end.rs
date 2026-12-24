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

/// A text that names the old and the new address tells about the move. With one
/// address in both places it says nothing.
#[tokio::test]
async fn a_text_that_tells_a_move_is_left_alone() {
    let s = MockServer::start().await;
    for (from, to) in [("/x", "/x/"), ("/X", "/x/"), ("/y", "/y/"), ("/z/", "/z")] {
        reply(&s, from, moved(301, to)).await;
    }
    reply(&s, "/z", ok()).await;
    reply(&s, "/x/", ok()).await;
    reply(&s, "/y/", ok()).await;
    let at = s.uri();
    for (source, kept) in [
        (format!("Moved from {at}/x to {at}/x/ today.\n"), true),
        (format!("Moved from {at}/x\nto [here]({at}/x/).\n"), true),
        (format!("|Old|New|\n|-|-|\n|{at}/x|{at}/x/|\n"), true),
        (format!("> From {at}/x\n> to `{at}/x/`\n"), true),
        // Both would become the same address.
        (format!("Renamed from {at}/X to {at}/x\n"), true),
        // Other addresses, and other paragraphs, say nothing about this one.
        (format!("See {at}/x and {at}/x again.\n"), false),
        (format!("See {at}/z/ and {at}/z/, {at}/z.html\n"), false),
        (format!("From {at}/z/ to {at}/z.\n"), true),
        (
            format!("From {at}/x\nfor\nyears\nand years\nto {at}/x/\n"),
            false,
        ),
        (format!("See {at}/x and {at}/y/\n"), false),
        (format!("See {at}/x and {at}/x/more\n"), false),
        (format!("See {at}/x\n\nSee {at}/x/\n"), false),
        (format!("See {at}/x\r\n\r\nSee {at}/x/\r\n"), false),
    ] {
        let dir = tree(&[("a.md", &source)]);
        let report = run(dir.path(), options()).await.unwrap();
        let diff = fix::diff(&fix::changes(&report));
        assert_eq!(diff.is_empty(), kept, "{source}{:?}", report.findings);
        let noted = |f: &provenfix::Finding| matches!(&f.verdict, Verdict::Notice(why) if why.contains("moved to"));
        assert_eq!(report.findings.iter().any(noted), kept, "{source}");
    }
}

#[tokio::test]
async fn many_moved_addresses_on_one_line_are_fast() {
    let s = MockServer::start().await;
    reply(&s, "/x", moved(301, "/x/")).await;
    reply(&s, "/x/", ok()).await;
    let source = format!("[a]({}/x) ", s.uri()).repeat(50_000);
    let dir = tree(&[("a.md", &source)]);
    let start = std::time::Instant::now();
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.findings.len(), 50_000);
    let time = start.elapsed();
    assert!(time.as_secs() < 20, "{time:?}");
}

#[tokio::test]
async fn letters_that_people_can_read_are_not_encoded() {
    let s = MockServer::start().await;
    reply(&s, "/%C3%91", moved(301, "/%C3%91/")).await;
    reply(&s, "/%C3%91/", ok()).await;
    let plain = check_one(options(), &format!("{}/Ñ", s.uri())).await;
    assert!(
        matches!(&plain, Verdict::Notice(why) if why.contains("/%C3%91/")),
        "{plain:?}"
    );
    // One that is encoded already loses nothing.
    let encoded = check_one(options(), &format!("{}/%C3%91", s.uri())).await;
    assert!(matches!(encoded, Verdict::Fix { .. }), "{encoded:?}");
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
    assert!(judge("http://a.test/x", "https://b.test/x").is_ok());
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
    reply(&s, "/b", ok()).await;
    let net = Net::new(options()).unwrap();
    let url = |p: &str| Url::parse(&format!("{}{p}", s.uri())).unwrap();
    assert_eq!(net.probe(&url("/a")).await.unwrap().status(), 429);
    assert_eq!(
        net.probe(&url("/b")).await.unwrap_err(),
        Failure::RateLimited
    );
    assert_eq!(s.received_requests().await.unwrap().len(), 3);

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
    assert!(asked < 25, "{asked} requests");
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
    assert!(asked < 25, "{asked} requests");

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
        let line = format!("{} of 200 external URLs were not checked", report.cut_short);
        let text = report.render();
        assert!(text.contains(&line), "{line}");
        assert!(text.trim_end().ends_with("0 files skipped"));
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
    // Not rewritten beside its new address, but the old one is gone.
    let source = format!("{old} is now {}/new/kit/blob/main/a.md#L3\n", web.uri());
    let dir = tree(&[("a.md", &source)]);
    let report = run(dir.path(), options.clone()).await.unwrap();
    assert!(fix::changes(&report).is_empty());
    let [finding] = &report.findings[..] else {
        panic!("{:?}", report.findings)
    };
    assert!(
        matches!(&finding.verdict, Verdict::Broken(why) if why.contains("/new/kit/blob/main/a.md#L3")),
        "{finding:?}"
    );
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
    assert!(same_page(get("/a").await, get("/b").await).await.is_some());
    assert!(same_page(get("/a").await, get("/c").await).await.is_none());
    assert!(
        same_page(get("/empty").await, get("/empty").await)
            .await
            .is_none()
    );
    // Two requests ending at one plain-http address prove nothing about https.
    assert!(same_page(get("/a").await, get("/a").await).await.is_none());
}

// Use a private trust root for this one request. The production client and
// the host's trust store must never trust a test certificate.
async fn tls_page(body: &'static str) -> Chain {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio_rustls::{TlsAcceptor, rustls};

    let key = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let cert = key.cert.der().clone();
    let private = rustls::pki_types::PrivatePkcs8KeyDer::from(key.signing_key.serialize_der());
    let config = rustls::ServerConfig::builder()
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
        .expect("matching bodies prove the upgrade");
    assert!(
        evidence.contains("identical bodies (4 bytes)"),
        "{evidence}"
    );
    assert!(
        same_page(get("/doc").await, tls_page("diff").await)
            .await
            .is_none()
    );
    assert!(
        same_page(get("/empty").await, tls_page("").await)
            .await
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
    assert!(text.contains("2 fixable, 3 broken, 2 unverified"), "{text}");

    let changes = fix::changes(&report);
    let diff = fix::diff(&changes);
    assert!(
        diff.contains("+[a](docs/guide.md#getting-started) [b](#nope)"),
        "{diff}"
    );
    fix::write(dir.path(), &changes).unwrap();
    let after = fs::read_to_string(dir.path().join("README.md")).unwrap();
    let expected = readme
        .replace("#Getting_Started", "#getting-started")
        .replace("guide.html#INSTALL", "guide.html#install");
    assert_eq!(after, expected);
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

/// An edit in a file that a tool writes is lost the next time.
#[tokio::test]
async fn generated_files_are_reported_and_not_edited() {
    let s = MockServer::start().await;
    reply(&s, "/x", moved(301, "/x/")).await;
    reply(&s, "/x/", ok()).await;
    let body = format!("{OWN}\n[y]({}/x)\n", s.uri());
    for (top, generated) in [
        ("<!-- Code generated by tool. DO NOT EDIT. -->\n\n", true),
        ("---\n# Auto-generated, do not edit\ntitle: a\n---\n", true),
        (
            "<!--\n  This file is automatically\n  generated: do not edit it.\n-->\n",
            true,
        ),
        ("<!-- @generated by tool -->\r\n", true),
        (
            "# CLI\n\n> This page was generated from the code. Do not modify it.\n\n",
            true,
        ),
        ("<!--@generated-->\n", true),
        ("<!-- Generated by tool.  Don\u{2019}t  edit. -->\n", true),
        (
            "<!-- Generated with Stardoc: http://skydoc.bazel.build -->\n\n",
            true,
        ),
        (
            "---\n# generated by https://github.com/hashicorp/terraform-plugin-docs\n---\n",
            true,
        ),
        // These say nothing about the file.
        (
            "<!-- START doctoc generated TOC please keep comment here to allow auto update -->\n<!-- DON'T EDIT THIS SECTION, INSTEAD RE-RUN doctoc TO UPDATE -->\n\n<!-- END doctoc -->\n\n",
            false,
        ),
        (
            "<!-- BEGIN options: generated, do not edit -->\n<!-- END options -->\n\n",
            false,
        ),
        (
            "The site is generated.\n\nDo not modify the licence.\n\n",
            false,
        ),
        ("The mark `@generated` is for tools.\n\n", false),
        (
            "# Rules\n\nDo not edit a line that you did not write.\n\n",
            false,
        ),
        (
            "# Report\n\nThe report is generated every night.\n\n",
            false,
        ),
        ("Mail bot@generated.example\n\n", false),
        (
            "1\n\n2\n\n3\n\n4\n\n5\n\n6\n\n<!-- @generated -->\n\n",
            false,
        ),
    ] {
        let dir = tree(&[("a.md", &format!("{top}{body}"))]);
        let report = run(dir.path(), options()).await.unwrap();
        assert_eq!(report.findings.len(), 2, "{top}");
        let changes = fix::changes(&report);
        assert_eq!(changes.is_empty(), generated, "{top}");
        let told = |f: &provenfix::Finding| matches!(&f.verdict, Verdict::Notice(why) | Verdict::Broken(why) if why.contains("repair its source"));
        assert_eq!(report.findings.iter().all(told), generated, "{top}");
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
    let link = "[x](<b.md?\u{1b}[31m#One_Two>)\n";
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
        why.starts_with("a.md: the target of b.md??[31m#One_Two changed"),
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
        // Content of another file.
        (none, page("-8<- \"p.md\"", "#gone"), "unverified"),
        (none, page("::include{file=p.md}", "#gone"), "unverified"),
        (
            none,
            page("{%-\n  include-markdown \"p.md\"\n%}", "#gone"),
            "unverified",
        ),
        (none, page("We include tests.", "#gone"), "broken"),
        (none, page("{!parts/p.md!}", "#gone"), "unverified"),
        (none, page("::: tool.runner", "#gone"), "unverified"),
        (none, page("::: tip\nText\n:::", "#gone"), "broken"),
        (none, page("{{% part \"p.md\" %}}", "#gone"), "unverified"),
        (
            none,
            page("import {\n  P,\n} from './p.md'", "#gone"),
            "unverified",
        ),
        // Words of an include in prose.
        (none, page("Taken from [this](a.md).", "#gone"), "broken"),
        (none, page("`include` is an option.", "#gone"), "broken"),
        // Settings that change nothing, or belong to another program.
        (
            ("_config.yml", "title_separator: \"|\"\n"),
            page("## Set up", "#gone"),
            "broken",
        ),
        (
            ("config.yaml", "export:\n  separator: \"|\"\n"),
            page("## Vue.js", "#Vue_js"),
            "other",
        ),
        (
            ("mkdocs.yml", "# slugify: other\n"),
            page("## Set up", "#gone"),
            "broken",
        ),
        // Settings in one line, or in another file.
        (
            (
                "mkdocs.yml",
                "markdown_extensions: [{toc: {separator: _}}]\n",
            ),
            page("## Set up", "#set_up"),
            "unverified",
        ),
        (
            ("mkdocs.yml", "INHERIT: base.yml\n"),
            page("## Set up", "#set_up"),
            "unverified",
        ),
        (
            ("conf.py", "myst_heading_slug_func = other\n"),
            page("## Set up", "#SET-UP"),
            "unverified",
        ),
        (
            ("hugo.toml", "[parser]\nautoHeadingID = false\n"),
            page("## Set up", "#Set_up"),
            "unverified",
        ),
        // Sphinx finds the targets of all pages.
        (
            ("conf.py", "project = 'x'\n"),
            page("## Set up", "#gone"),
            "unverified",
        ),
        // Quarto keeps periods, and Jekyll fills in templates.
        (
            ("_quarto.yml", "project: x\n"),
            page("## Node.js 1.0", "#node.js-1.0"),
            "fine",
        ),
        (none, page("## For {{ site.name }}", "#for-x"), "unverified"),
        // A route of an application.
        (none, page("## Guide", "#/guide"), "fine"),
        (none, page("## Guide", "#!/guide"), "fine"),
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
async fn settings_are_looked_for_up_to_the_top_of_the_repository() {
    let settings = ("mkdocs.yml", "- toc:\n    separator: \"_\"\n");
    let link = "## Set up\n\n[x](#Set_up)\n";
    // The settings are two folders above the scanned one.
    for (git, fixed) in [(".git/HEAD", false), ("docs/en/.git/HEAD", true)] {
        let dir = tree(&[settings, (git, ""), ("docs/en/a.md", link)]);
        let report = run(&dir.path().join("docs/en"), options()).await.unwrap();
        assert_eq!(report.findings.len(), 1, "{git}");
        let fix = matches!(report.findings[0].verdict, Verdict::Fix { .. });
        assert_eq!(fix, fixed, "{git}: {:?}", report.findings);
    }
}

#[tokio::test]
async fn the_page_of_a_section_is_not_a_part() {
    for (name, fixed) in [("_index.md", true), ("_part.md", false)] {
        let dir = tree(&[(name, "## Set up\n\n[x](#Set_up)\n")]);
        let report = run(dir.path(), options()).await.unwrap();
        let fix = matches!(report.findings[0].verdict, Verdict::Fix { .. });
        assert_eq!(fix, fixed, "{name}: {:?}", report.findings);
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
    let dir = tree(&[(
        "a.md",
        "[a](out/secret.md#Secret_Heading) [b](s.md#secret)\n",
    )]);
    symlink(outside.path(), dir.path().join("out")).unwrap();
    symlink(outside.path().join("secret.md"), dir.path().join("s.md")).unwrap();
    let report = run(dir.path(), options()).await.unwrap();
    assert_eq!(report.files, 1);
    assert!(report.findings.is_empty(), "{}", report.render());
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
async fn addresses_of_a_local_network_are_not_checked() {
    let source = "Open http://myserver:PORT/ui or http://jenkins/ or <http://nas:8080/x>.\n";
    let report = run(tree(&[("a.md", source)]).path(), options())
        .await
        .unwrap();
    assert_eq!(
        (report.findings.len(), report.external),
        (0, 0),
        "{:?}",
        report.findings
    );
    // Written twice, the scheme is taken for a host.
    let source = "[x](https://https://a.b/c)\n";
    let report = run(tree(&[("a.md", source)]).path(), Options::default())
        .await
        .unwrap();
    assert_eq!(report.external, 1);
    // An address with dots is checked, also one that is a number.
    let source = "http://1.2.3:PORT/x <http://[::1]/>\n";
    let report = run(tree(&[("a.md", source)]).path(), Options::default())
        .await
        .unwrap();
    assert_eq!(report.findings.len(), 2, "{:?}", report.findings);
}

/// A site may set a cookie and send the visitor to the same address.
#[tokio::test]
async fn a_redirect_loop_may_need_a_cookie() {
    let s = MockServer::start().await;
    reply(
        &s,
        "/a",
        moved(302, "/a").insert_header("set-cookie", "x=1"),
    )
    .await;
    let verdict = check_one(options(), &format!("{}/a", s.uri())).await;
    assert!(matches!(verdict, Verdict::Unverified(_)), "{verdict:?}");
}

/// `Retry-After` may hold a date instead of seconds.
#[tokio::test]
async fn a_date_to_come_back_is_respected() {
    let s = MockServer::start().await;
    let wait =
        ResponseTemplate::new(503).insert_header("retry-after", "Fri, 31 Dec 2100 23:59:59 GMT");
    reply(&s, "/a", wait).await;
    let verdict = check_one(options(), &format!("{}/a", s.uri())).await;
    assert!(matches!(verdict, Verdict::Unverified(_)), "{verdict:?}");
    assert_eq!(s.received_requests().await.unwrap().len(), 1);
}
