//! Behaviour of whole runs against local mock servers and temporary trees.

use linkmender::net::{Failure, Net, Options};
use linkmender::prove::{judge_target, same_page};
use linkmender::{Report, Verdict, fix, run};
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
    reply(&s, "/old", moved(301, "/middle")).await;
    reply(&s, "/middle", moved(308, "/new")).await;
    reply(&s, "/new", ok()).await;
    reply(&s, "/temp", moved(302, "/new")).await;
    reply(&s, "/mixed", moved(301, "/temp")).await;
    reply(&s, "/to-root", moved(301, "/")).await;
    reply(&s, "/", ok()).await;
    reply(&s, "/docs/gone", moved(301, "/docs")).await;
    reply(&s, "/docs", ok()).await;
    reply(&s, "/private", moved(301, "/login?next=private")).await;
    reply(&s, "/login", ok()).await;
    reply(&s, "/tracked", moved(301, "/new?session=1")).await;
    reply(&s, "/dead", moved(301, "/nowhere")).await;
    reply(&s, "/inject", moved(301, "/new)%20[x](javascript:1")).await;
    let base = s.uri();

    match check_one(options(), &format!("{base}/old")).await {
        Verdict::Fix { new, evidence } => {
            assert_eq!(new, format!("{base}/new"));
            assert!(evidence.contains("301") && evidence.contains("308"));
        }
        other => panic!("{other:?}"),
    }
    for fine in ["/new", "/temp", "/mixed"] {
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
        "/old#part",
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

#[test]
fn redirect_destinations() {
    let judge = |from: &str, to: &str| {
        let (from, to) = (Url::parse(from).unwrap(), Url::parse(to).unwrap());
        judge_target(&from, &to, std::iter::once(&to))
    };
    assert!(judge("https://a.test/x", "http://a.test/y").is_err());
    assert!(judge("https://a.test/x", "https://login.a.test/x").is_err());
    assert!(judge("https://a.test/x", "https://a.test/errors/404.html").is_err());
    assert!(judge("https://a.test/auth/x", "https://a.test/auth/y").is_ok());
    assert!(judge("http://a.test/x", "https://b.test/y").is_ok());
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
    assert!(matches!(check("/loop").await, Verdict::Broken(_)));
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
        let verdict = check_one(strict(), &url).await;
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
    assert!(text.contains("2 fixable, 3 broken, 1 unverified"), "{text}");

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
    let bin = env!("CARGO_BIN_EXE_linkmender");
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
    assert_eq!(go(&["fix"]).status.code(), Some(0));
    assert_eq!(go(&["check"]).status.code(), Some(0));
    assert_eq!(go(&["check", "no-such-dir"]).status.code(), Some(2));
    assert_eq!(go(&["check", "--allow", ""]).status.code(), Some(2));
}

#[test]
fn hostile_text_is_neutralised_in_reports() {
    let dir = tree(&[("a.md", "[x](<gone\u{1b}[31m`.md>)\n")]);
    let out = Command::new(env!("CARGO_BIN_EXE_linkmender"))
        .arg("check")
        .arg(dir.path())
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("BROKEN"), "{text}");
    assert!(!text.contains('\u{1b}') && !text.contains('`'), "{text}");
}
