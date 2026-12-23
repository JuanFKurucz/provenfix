//! A repair must never touch a link that already works, nor text that only
//! looks like a link: HTML attributes, raw text elements and MDX comments.

use provenfix::{Report, Verdict, fix, run};
use std::fs;
use tempfile::TempDir;

const HEADING: &str = "# Getting Started\n\n";
const LINK: &str = "[go](#Getting_Started)\n";

async fn scan(files: &[(&str, &str)]) -> Report {
    let dir = TempDir::new().unwrap();
    for (name, content) in files {
        fs::write(dir.path().join(name), content).unwrap();
    }
    run(dir.path(), provenfix::Options::default())
        .await
        .unwrap()
}

/// The findings as `LABEL line url`, and the patch.
async fn outcome(name: &str, source: &str) -> (Vec<String>, String) {
    let report = scan(&[(name, source)]).await;
    let found = report.findings.iter().map(|f| {
        let label = match f.verdict {
            Verdict::Fix { .. } => "FIX",
            Verdict::Broken(_) => "BROKEN",
            Verdict::Notice(_) => "NOTE",
            _ => "OTHER",
        };
        format!("{label} {} {}", f.line, f.url)
    });
    (found.collect(), fix::diff(&fix::changes(&report)))
}

async fn assert_unedited(name: &str, source: &str, findings: &[&str]) {
    let (found, diff) = outcome(name, source).await;
    assert_eq!(found, findings, "{source}");
    assert_eq!(diff, "", "{source}");
}

#[tokio::test]
async fn quoted_and_unquoted_attributes_are_read_alike() {
    let report = scan(&[
        ("a.md", "<a id=help></a>\n[go](#help)\n"),
        ("b.md", "<a id=\"help\"></a>\n[go](#help)\n"),
        ("c.md", "<a href=gone.md>go</a>\n"),
        ("d.md", "<a href=\"gone.md\">go</a>\n"),
        ("e.md", "<a name=help></a>\n[go](#help)\n"),
        ("f.md", "<a name=\"help\"></a>\n[go](#help)\n"),
        ("g.md", "<a data-id=help></a>\n[go](#help)\n"),
        ("h.md", "<a id=help></a>\n[go](#other)\n"),
        ("i.md", "<a id=help></a>\n# HELP\n[go](#help)\n"),
        (
            "j.md",
            "<a id=Getting_Started></a>\n\n# Getting Started\n[go](#Getting_Started)\n",
        ),
        (
            "k.md",
            "<a id=\"Getting_Started\"></a>\n\n# Getting Started\n[go](#Getting_Started)\n",
        ),
    ])
    .await;
    let broken: Vec<_> = report
        .findings
        .iter()
        .map(|f| (f.file.to_str().unwrap(), f.url.as_str()))
        .collect();
    assert_eq!(
        broken,
        [
            ("c.md", "gone.md"),
            ("d.md", "gone.md"),
            ("g.md", "#help"),
            ("h.md", "#other"),
        ],
        "{}",
        report.render()
    );
    assert!(
        report
            .findings
            .iter()
            .all(|f| matches!(f.verdict, Verdict::Broken(_)))
    );
    assert_eq!(report.links, 11);
}

#[tokio::test]
async fn unquoted_links_are_checked_but_never_edited() {
    for tag in [
        "<a href=#Getting_Started>x</a>",
        "<img src=#Getting_Started>",
        "<div>\n<A HREF = #Getting_Started class=x>x</A></div>",
    ] {
        let source = format!("{HEADING}{tag}\n");
        let (found, diff) = outcome("a.md", &source).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].starts_with("NOTE"), "{found:?}");
        assert_eq!(diff, "");
    }
    // The slash belongs to the value.
    assert_unedited("a.md", "<img src=gone.png/>\n", &["BROKEN 1 gone.png/"]).await;
}

#[tokio::test]
async fn ambiguous_ids_give_no_edit() {
    for id in [
        "id={\"Getting_Started\"}",
        "id={`Getting_Started`}",
        "name={anchor}",
        "id=Getting_\"Started",
        "id=x=Getting_Started",
        "id=\"caf&eacute\"",
        "id=\"a&#150;b\"",
    ] {
        let source = format!("{HEADING}<div {id}></div>\n\n{LINK}");
        assert_unedited("a.md", &source, &["BROKEN 5 #Getting_Started"]).await;
    }
    // Other attributes, and an `&` that starts no reference, are no obstacle.
    for tag in ["<div class={x}></div>", "<a name=\"Q&A\"></a>"] {
        let (found, _) = outcome("a.md", &format!("{HEADING}{tag}\n\n{LINK}")).await;
        assert_eq!(found, ["FIX 5 #Getting_Started"], "{tag}");
    }
}

#[tokio::test]
async fn character_references_are_decoded_to_compare() {
    for id in [
        "id=\"Getting&#95;Started\"",
        "id=\"Getting&#x5F;Started\"",
        "id=\"Getting&#95Started\"",
        "id=\"Getting&lowbar;Started\"",
        "id=Getting&#95;Started",
        "name='Getting&#0000095;Started'",
    ] {
        assert_unedited("a.md", &format!("{HEADING}<a {id}></a>\n\n{LINK}"), &[]).await;
    }
    // Decoded once only: this id is the text `Getting&#95;Started`.
    let source = format!("{HEADING}<a id=\"Getting&amp;#95;Started\"></a>\n\n{LINK}");
    let (found, _) = outcome("a.md", &source).await;
    assert_eq!(found, ["FIX 5 #Getting_Started"]);

    // A link written with a reference is understood, and its bytes are kept.
    let source = format!("{HEADING}<a href=\"#Getting&#95;Started\">x</a>\n");
    assert_unedited("a.md", &source, &["NOTE 3 #Getting_Started"]).await;
    let source = format!("{HEADING}<a href=\"#getting&#45;started\">x</a>\n");
    assert_unedited("a.md", &source, &[]).await;
}

#[tokio::test]
async fn raw_text_elements_hold_no_links() {
    let anchor = "<a href=\"#Getting_Started\">x</a>";
    for name in ["script", "style", "textarea", "title", "TextArea"] {
        for source in [
            format!("<{name}>{anchor}</{name}>\n"),
            format!("<{name}>\n{anchor}\n</{name}>\n"),
            format!("<{name} class=\"a\">\nconst x = '{anchor}';\n</{name} >\n"),
            format!("<{name}>\n\n{LINK}\n{anchor}\n\n</{name}>\n"),
            format!("text <{name}>{anchor} {LINK}</{name}> text\n"),
            format!("> <{name}>\n> {anchor}\n> </{name}>\n"),
        ] {
            assert_unedited("a.md", &format!("{HEADING}{source}"), &[]).await;
        }
    }
    // Content after the element, in the same block or not, is read again.
    for source in [
        format!("<div>\n{anchor}\n</div>\n"),
        format!("<div><title>\"it's</title>\n{anchor}\n</div>\n"),
        format!("<style>\na {{}}\n</style>\n{LINK}"),
        format!("`<title>` is code\n\n{LINK}"),
        format!("<!-- <title> -->\n\n{LINK}\n`</title>`\n"),
    ] {
        let (found, diff) = outcome("a.md", &format!("{HEADING}{source}")).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].starts_with("FIX"), "{source}: {found:?}");
        assert!(diff.contains("#getting-started"), "{diff}");
    }
}

#[tokio::test]
async fn attributes_of_raw_text_tags_still_count() {
    assert_unedited(
        "a.md",
        "<script src=\"gone.js\">\nlet a = '<a href=\"no.md\">';\n</script>\n\n\
         <textarea id=\"One_Two\"></textarea>\n\n# One Two\n\n[x](#One_Two)\n",
        &["BROKEN 1 gone.js"],
    )
    .await;
}

#[tokio::test]
async fn raw_text_without_a_certain_end_gives_no_edit() {
    // JSX closes the second element at once, HTML at the end tag.
    for (tag, tail) in [
        ("the <title> tag", ""),
        ("a <script src=\"#\"/>", "\nb </script>\n"),
    ] {
        let source = format!("{HEADING}{tag}\n\n{LINK}{tail}");
        assert_unedited("a.md", &source, &["NOTE 5 #Getting_Started"]).await;
        // What comes before it is certain.
        let (found, _) = outcome("a.md", &format!("{HEADING}{LINK}\n{tag}\n{tail}")).await;
        assert_eq!(found, ["FIX 3 #Getting_Started"]);
    }
}

#[tokio::test]
async fn anchors_in_raw_text_are_accepted_but_prove_nothing() {
    // GitHub escapes the tag, so the anchor exists there.
    let source = format!("{HEADING}<title><a id=\"Getting_Started\"></a></title>\n\n{LINK}");
    assert_unedited("a.md", &source, &[]).await;
    // Elsewhere the heading does not exist, so it is no evidence.
    let source = format!("<title>\n\n{HEADING}</title>\n\n{LINK}");
    assert_unedited("a.md", &source, &["BROKEN 7 #Getting_Started"]).await;
}

#[tokio::test]
async fn mdx_comments_hold_no_links() {
    let source = "# One\n\n{/* [a](gone1.md) */} [b](gone2.md) {/* <a href=\"gone3.md\"> */}\n\n\
                  {/*\n  [c](gone4.md) é\n\n    https://no.invalid/ */} [d](gone5.md)\n\n\
                  - item\n\n  { /* [e](gone6.md)\n\n  ``` */ }\n\n  [f](gone7.md)\n\n\
                  > {/* a ` b\n> [g](gone8.md) */}\n> [h](gone9.md) `x`\n";
    for source in [source.to_owned(), source.replace('\n', "\r\n")] {
        let report = scan(&[("a.mdx", &source)]).await;
        let found: Vec<_> = report
            .findings
            .iter()
            .map(|f| (f.line, f.range.start, f.url.as_str()))
            .collect();
        let at = |url: &str| source.find(url).unwrap();
        assert_eq!(
            found,
            [
                (3, at("gone2.md"), "gone2.md"),
                (8, at("gone5.md"), "gone5.md"),
                (16, at("gone7.md"), "gone7.md"),
                (20, at("gone9.md"), "gone9.md"),
            ]
        );
        assert_eq!(report.links, 4);
    }
}

#[tokio::test]
async fn mdx_comments_prove_nothing() {
    for comment in [
        "{/*\n# Getting Started\n*/}\n",
        "{/* <a id=\"getting-started\"></a> */}\n\n",
        "> ```\n> code\n\n{/*\n# Getting Started\n*/}\n",
        "a ` b\n\n{/*\n# Getting Started\n*/}\n\nc ` d\n\n",
    ] {
        let source = format!("{comment}{LINK}");
        let (found, diff) = outcome("a.mdx", &source).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].starts_with("BROKEN"), "{source}: {found:?}");
        assert_eq!(diff, "");
    }
    // The same rule for a target in another file.
    let report = scan(&[
        ("a.md", "[x](b.mdx#Getting_Started)\n"),
        ("b.mdx", "{/*\n# Getting Started\n*/}\n"),
    ])
    .await;
    assert!(matches!(report.findings[0].verdict, Verdict::Broken(_)));
}

#[tokio::test]
async fn mdx_comments_do_not_hide_visible_content() {
    // Comment syntax in code or escaped, an unclosed comment, and Markdown.
    for (name, before) in [
        ("a.mdx", "```\n{/*\n```\n\n"),
        ("a.mdx", "~~~js\n{/*\n```\n~~~\n\n"),
        ("a.mdx", "- ```\n  {/*\n  ```\n\n"),
        ("a.mdx", "`{/*` and ``a ` {/*``\n\n"),
        ("a.mdx", "\\{/* text\n\n"),
        ("a.md", "{/* text\n\n"),
    ] {
        let source = format!("{HEADING}{before}{LINK}\n`*/`\n");
        let (found, _) = outcome(name, &source).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].starts_with("FIX"), "{source}: {found:?}");
    }
    let (found, _) = outcome("a.mdx", &format!("{HEADING}{{/* open\n\n{LINK}")).await;
    assert_eq!(found, ["FIX 5 #Getting_Started"]);
}

#[tokio::test]
async fn headings_keep_their_anchor_beside_an_mdx_comment() {
    for (heading, anchor) in [
        ("# One Two {/* note */}", "one-two"),
        ("# One {/* note */} Two", "one--two"),
        // Docusaurus reads this comment as the heading's id.
        ("# One Two {/* #One_Two */}", "One_Two"),
    ] {
        assert_unedited("a.mdx", &format!("{heading}\n\n[x](#{anchor})\n"), &[]).await;
    }
}
