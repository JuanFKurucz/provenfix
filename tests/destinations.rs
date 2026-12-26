//! Source positions, exact repairs and the scanned tree boundary.

use provenfix::net::Options;
use provenfix::{Verdict, fix, run};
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
            "\u{feff}[a](b.md{fragment} \"see ](#One_Two)\")\r\n\r\n\
             <a title=\"x href='#One_Two'\" href='b.md#One_Two'>b</a>\r\n"
        )
    };
    let before = page("#One_Two");
    fs::write(&file, &before).unwrap();
    fs::write(dir.path().join("b.md"), "# One Two\n").unwrap();
    let report = run(dir.path(), Options::default()).await.unwrap();
    assert_eq!(report.links, 2);
    fix::write(dir.path(), &fix::changes(&report)).unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), page("#one-two"));
    // An HTML link is found at its address, but a tag gets no repair.
    let html = &report.findings[1];
    assert!(matches!(html.verdict, Verdict::Uncertain(_)), "{html:?}");
    assert_eq!(html.range.start, before.rfind("b.md#One_Two").unwrap());
    let again = run(dir.path(), Options::default()).await.unwrap();
    assert_eq!(again.findings.len(), 1, "{}", again.render());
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

#[tokio::test]
async fn mixed_findings_keep_file_order_and_exact_crlf_edits() {
    let dir = tempdir().unwrap();
    let page = "# One Two\r\n\r\n[x](#One_Two) [missing](x.md) [y](#One_Two)\r\n";
    for name in ["z.md", "a.md"] {
        fs::write(dir.path().join(name), page).unwrap();
    }
    fs::write(dir.path().join("b.md"), "[missing](x.md)").unwrap();
    let report = run(dir.path(), Options::default()).await.unwrap();
    let changes = fix::changes(&report);
    assert_eq!(changes.len(), 2);
    let expected = page.replace("#One_Two", "#one-two");
    for (change, name) in changes.iter().zip(["a.md", "z.md"]) {
        assert_eq!(change.file, std::path::Path::new(name));
        assert_eq!(change.before, page);
        assert_eq!(change.after, expected);
    }
}

#[tokio::test]
async fn html_tags_split_across_blockquote_lines_are_checked() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("a.md");
    // Inline, block, nested and CRLF forms; the last pair splits the anchor tag.
    let page = {
        let link = "#H_H";
        format!(
            "# H H\n\n> <a\n> href=\"{link}\">x</a>\n\n\
             > > see <a\r\n> > href=\"{link}\">y</a>\r\n\n\
             > <div>\n> <a\n> href=\"{link}\">z</a>\n> </div>\n\n\
             > <a\n> id=\"here\"></a>\n\n[w](#here)\n"
        )
    };
    fs::write(&file, &page).unwrap();
    let report = run(dir.path(), Options::default()).await.unwrap();
    assert_eq!(
        (report.links, report.findings.len()),
        (4, 3),
        "{}",
        report.render()
    );
    // Each is found at its own bytes, but a page with a tag gets no repair.
    let found: Vec<_> = report.findings.iter().map(|f| f.range.clone()).collect();
    let written: Vec<_> = page
        .match_indices("#H_H")
        .map(|(at, link)| at..at + link.len())
        .collect();
    assert_eq!(found, written);
    assert!(fix::changes(&report).is_empty());
}
