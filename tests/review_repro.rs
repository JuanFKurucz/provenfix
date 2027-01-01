//! Reproduces the findings of a review. Each test states what should happen.

use provenfix::{Options, Report, Verdict, fix, run};
use std::fs;
use std::time::Instant;
use tempfile::TempDir;
use wiremock::matchers::{any, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn scan(files: &[(&str, &str)]) -> Report {
    let dir = TempDir::new().unwrap();
    for (name, text) in files {
        fs::write(dir.path().join(name), text).unwrap();
    }
    run(dir.path(), Options::default()).await.unwrap()
}

fn found(report: &Report) -> Vec<String> {
    let label = |v: &Verdict| match v {
        Verdict::Fix { .. } => "FIX",
        Verdict::Broken(_) => "BROKEN",
        Verdict::Uncertain(_) => "UNCERTAIN",
        Verdict::Unverified(_) => "UNVERIFIED",
        _ => "OTHER",
    };
    let line = |f: &provenfix::Finding| format!("{} {} {}", label(&f.verdict), f.line, f.url);
    report.findings.iter().map(line).collect()
}

#[tokio::test]
async fn rst_links_with_one_name_are_changed_together_or_not_at_all() {
    let server = MockServer::start().await;
    let old = format!("{}/a", server.uri());
    let moved = ResponseTemplate::new(301).insert_header("location", format!("{old}/"));
    Mock::given(path("/a"))
        .respond_with(moved)
        .mount(&server)
        .await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let page = format!("See `guide <{old}>`_ first.\n\n- `guide <{old}>`_\n\nAgain `guide`_.\n");
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.rst"), &page).unwrap();
    let options = Options {
        allow_loopback_for_tests: true,
        ..Options::default()
    };
    let report = run(dir.path(), options).await.unwrap();
    println!("{:?}", found(&report));
    let diff = fix::diff(&fix::changes(&report));
    println!("{diff}");
    let changed = diff
        .lines()
        .filter(|l| l.starts_with("+") && l.contains("/a/>"))
        .count();
    assert!(changed == 2, "{changed} of 2 links changed");
}

#[tokio::test]
async fn mdx_link_between_component_tags_is_reported() {
    for tag in ["Note", "TabItem", "div"] {
        let page = format!("<{tag}>\nSee [guide](./gone.md).\n</{tag}>\n");
        assert_eq!(
            found(&scan(&[("a.mdx", &page)]).await),
            ["BROKEN 2 ./gone.md"],
            "{tag}"
        );
    }
}

#[tokio::test]
async fn mdx_heading_between_component_tags_is_an_anchor() {
    let other = "<Note>\n## Setup\n</Note>\n";
    let report = scan(&[("a.mdx", "[go](b.mdx#setup)\n"), ("b.mdx", other)]).await;
    assert_eq!(found(&report), [""; 0]);
}

#[tokio::test]
async fn link_without_a_scheme_is_listed() {
    let report = scan(&[("a.md", "[x](//gone.invalid-host.dev/page)\n")]).await;
    assert_eq!(report.findings.len(), 1, "{:?}", found(&report));
}

#[tokio::test]
async fn many_broken_anchors_stay_fast() {
    for n in [2000, 4000] {
        let headings: String = (0..n).map(|i| format!("## h{i}\n\n")).collect();
        let links: String = (0..n).map(|i| format!("[x](big.md#zz{i})\n\n")).collect();
        let start = Instant::now();
        scan(&[("big.md", &headings), ("a.md", &links)]).await;
        println!("{n} headings and {n} broken anchors: {:?}", start.elapsed());
    }
    panic!("only to print the times");
}
