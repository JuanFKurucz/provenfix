//! Source positions, exact repairs and the scanned tree boundary.

use linkmender::net::Options;
use linkmender::{Verdict, fix, run};
use std::fs;
use tempfile::tempdir;
use wiremock::MockServer;

#[tokio::test]
async fn allow_matches_the_written_destination_before_any_request() {
    let server = MockServer::start().await;
    let written = format!("{}/a(b)?x=1&amp;y=2", server.uri());
    let options = Options {
        allow_loopback_for_tests: true,
        allow: vec![written.clone()],
        ..Options::default()
    };
    let dir = tempdir().unwrap();
    let source = format!(
        "[a]({written} \"title\") [b](<{written}>) [c][ref]\n\n\
         [ref]: {written}\n\n<a href=\"{written}\">d</a>\n"
    );
    fs::write(dir.path().join("a.md"), source).unwrap();
    let report = run(dir.path(), options).await.unwrap();
    assert_eq!(report.links, 4);
    assert_eq!(report.external, 0);
    assert!(report.findings.is_empty(), "{}", report.render());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn fix_preserves_titles_and_other_attributes_byte_for_byte() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("a.md");
    let page = |fragment: &str| {
        format!(
            "\u{feff}# One Two\r\n\r\n\
             [a]({fragment} \"see ](#One_Two)\")\r\n\
             <a title=\"x href='#One_Two'\" href='{fragment}'>b</a>\r\n"
        )
    };
    fs::write(&file, page("#One_Two")).unwrap();
    let report = run(dir.path(), Options::default()).await.unwrap();
    assert_eq!(report.links, 2);
    fix::write(dir.path(), &fix::changes(&report)).unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), page("#one-two"));
    let again = run(dir.path(), Options::default()).await.unwrap();
    assert!(again.findings.is_empty(), "{}", again.render());
}

#[tokio::test]
async fn links_leaving_the_root_are_unverified_but_missing_files_inside_are_broken() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("docs")).unwrap();
    fs::write(
        dir.path().join("docs/a.md"),
        "[s](../../book/x.md) [m](../missing.md)\n",
    )
    .unwrap();
    let report = run(dir.path(), Options::default()).await.unwrap();
    assert_eq!(report.findings.len(), 2);
    assert!(matches!(report.findings[0].verdict, Verdict::Unverified(_)));
    assert!(matches!(report.findings[1].verdict, Verdict::Broken(_)));
    assert!(fix::changes(&report).is_empty());
}
