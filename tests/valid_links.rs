//! A repair must never touch a link that already works, nor text that only
//! looks like a link: HTML attributes, raw text elements and MDX comments.

use provenfix::extract::mdx;
use provenfix::{Report, Verdict, fix, run};
use std::fs;
use std::process::Command;
use tempfile::TempDir;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const HEADING: &str = "# Getting Started\n\n";
const LINK: &str = "[go](#Getting_Started)\n";

async fn scan(files: &[(&str, &str)]) -> Report {
    let dir = TempDir::new().unwrap();
    for (name, content) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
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
            Verdict::Unverified(_) => "UNVERIFIED",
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
        assert!(found[0].starts_with("BROKEN"), "{found:?}");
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
        assert_unedited("a.md", &source, &["UNVERIFIED 5 #Getting_Started"]).await;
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
    assert_unedited("a.md", &source, &["BROKEN 3 #Getting_Started"]).await;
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
        assert_unedited("a.md", &source, &["BROKEN 5 #Getting_Started"]).await;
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
async fn comment_signs_in_strings_and_code_hide_nothing() {
    let page = |open: &str, close: &str| {
        format!(
            "{open}\n\n<a id=\"Getting_Started\"></a>\n\n[gone](gone.md)\n\n{close}\n\n{HEADING}{LINK}"
        )
    };
    let list = "- Press ` to open the console.\n- Open a comment with `{/*`.";
    for source in [
        page("<Code open=\"{/*\" />", "<Code close=\"*/}\" />"),
        page("<Code open=\"a {/*\" />", "<Code close=\"*/}\" />"),
        page("<Code open='{/*' />", "<Code close='*/}' />"),
        page("---\nglob: \"{/*.md,x}\"\n---", "Files: `docs/**/*.md`"),
        page("---\nglob: {/*.md,x}\n---", "It ends with `*/}`."),
        page(
            "export const pages = glob('{/*,/docs/*}.md')",
            "Then `glob('**/*.md')`.",
        ),
        page(list, "- Close it with `*/}`."),
    ] {
        let (found, diff) = outcome("a.mdx", &source).await;
        assert_eq!(found.len(), 1, "{source}\n{found:?}");
        assert!(found[0].ends_with(" gone.md"), "{found:?}");
        assert!(found[0].starts_with("BROKEN "), "{found:?}");
        assert_eq!(diff, "", "{source}");
    }
}

/// Text that looks like the start of a comment, with a real comment after it.
#[tokio::test]
async fn a_false_comment_start_gives_no_edit() {
    for open in [
        "<Files globs={['a', '{/*.md,x}']} />",
        "<Files options={{ glob: '{/*.md,x}' }} />",
        "<Files options={{\n  glob: '{/*.md,x}'\n}} />",
        "<Files glob={all ? '{/*.md,x}' : 'a'} />",
        "export const globs = [\n  'a',\n\n  '{/*.md,x}',\n]",
        "## Pages\nexport const pages = '{/*.md,x}'",
        "{/* c */}\nexport const pages = '{/*.md,x}'",
        "<Code code=\"\nsrc/{/*.md,x}\n\" />",
        "<Files glob={\"\\\"{/*.md,x}\\\"\"} />",
        "- Press `` to open.\n- Then ``{/*``",
        "| Key | Use |\n|---|---|\n| `` | ``{/*`` |",
        "- Press ` to open.\n- Then `{/*` and `a\n  b`",
    ] {
        let page = format!(
            "{open}\n\n<a id=\"Getting_Started\"></a>\n\n[gone](gone.md)\n\n{{/* real */}}\n\n{HEADING}"
        );
        let (found, diff) = outcome("a.mdx", &format!("{page}{LINK}")).await;
        assert_eq!(found.len(), 1, "{open}: {found:?}");
        assert!(found[0].ends_with(" gone.md"), "{open}: {found:?}");
        assert_eq!(diff, "", "{open}");
        // The same page, seen from another file.
        let report = scan(&[("a.mdx", &page), ("b.md", "[x](a.mdx#Getting_Started)\n")]).await;
        assert_eq!(report.findings.len(), 1, "{open}: {}", report.render());
        assert!(fix::changes(&report).is_empty(), "{open}");
    }
}

#[tokio::test]
async fn code_samples_in_mdx_are_not_edited() {
    for name in ["Pre", "Script", "Style", "TextArea"] {
        let source =
            format!("{HEADING}<{name} lang=\"md\">{{`\nfirst line\n\n{LINK}`}}</{name}>\n");
        let (_, diff) = outcome("a.mdx", &source).await;
        assert_eq!(diff, "", "{source}");
    }
    // What looks like a comment here hides the start of the code block.
    for open in [
        "<Files title=\"the users' files\" glob='{/*.md,x}' />",
        "<Files root=\"C:\\\" glob=\"{/*.md,x}\" />",
        "<Files root={\"C:\\\\\"} glob=\"{/*.md,x}\" />",
        "export const a = [\"users' files\", '{/*.md,x}']",
        "export const r = /[{/*]/",
        "<Code code=\"\n\n{/*.md,x}\n\" />",
    ] {
        let source = format!("{HEADING}{open}\n\n```mdx\n{{/* a comment */}}\n{LINK}```\n");
        let (_, diff) = outcome("a.mdx", &source).await;
        assert_eq!(diff, "", "{source}");
    }
}

/// MDX reads the lines below a tag as Markdown, also without an empty line.
#[tokio::test]
async fn code_right_below_a_tag_in_mdx_is_not_edited() {
    let link = "<a href=\"#Getting_Started\">x</a>";
    for source in [
        format!("<TabItem value=\"html\">\n```html\n{link}\n```\n</TabItem>\n"),
        format!(
            "<Tabs>\n<TabItem\n  value=\"a\">\n  ~~~~html\n  {link}\n  ~~~~\n</TabItem>\n</Tabs>\n"
        ),
        format!("<Tip>\nRead this:\n```html\n<b>\n\n{link}\n```\n</Tip>\n"),
        format!("> <Tip>\n> ```html\n> {link}\n> ```\n> </Tip>\n"),
        format!("{{ /* a\n```html\n{link}\n```\n*/ x}}\n<Tip>\n```html\n{link}\n```\n</Tip>\n"),
    ] {
        let (_, diff) = outcome("a.mdx", &format!("{HEADING}{source}")).await;
        assert_eq!(diff, "", "{source}");
    }
    // Beside the sample, and on GitHub, it is a link.
    let after = format!("<Tip>\n```html\n<b>\n```\n{link}\n</Tip>\n\n{link}\n");
    let (found, _) = outcome("a.mdx", &format!("{HEADING}{after}")).await;
    assert_eq!(found, ["FIX 7 #Getting_Started", "FIX 10 #Getting_Started"]);
    let github = format!("{HEADING}<details>\n```html\n{link}\n```\n</details>\n");
    let (found, _) = outcome("a.md", &github).await;
    assert_eq!(found, ["FIX 5 #Getting_Started"]);
}

/// MyST shows the text of these directives as it is written:
/// <https://mystmd.org/guide/directives>. A block ends at a line with at least as
/// many colons: <https://myst-parser.readthedocs.io/en/latest/syntax/optional.html>.
#[tokio::test]
async fn code_between_colons_is_not_edited() {
    let link = "[x](#Getting_Started)";
    for source in [
        format!(":::{{code-block}} md\n{link}\n:::\n"),
        format!(":::{{code}} md\n:caption: One\n\n{link}\n\n{link}\n:::\n"),
        format!("::::{{sourcecode}} md\n:::{{note}}\n{link}\n:::\n{link}\n::::\n"),
        format!("::::{{note}}\n:::{{code-cell}} md\n{link}\n```\n:::\n::::\n"),
        format!("- One\n\n  :::{{code-block}} md\n  {link}\n  :::\n"),
        format!("> :::{{code-block}} md\n> {link}\n> :::\n"),
        format!(":::{{code-block}} md\r\n{link}\r\n:::\r\n"),
        format!(":::{{parsed-literal}}\n{link}\n:::\n"),
        format!(":::{{Code-Block}} md\n{link}\n:::\n"),
        // Without an end, it goes on to the end of the page.
        format!(":::{{code-block}} md\n\n{link}\n"),
    ] {
        for name in ["a.md", "a.mdx"] {
            let (found, diff) = outcome(name, &format!("{HEADING}{source}")).await;
            assert_eq!(diff, "", "{source}");
            assert!(!found.is_empty(), "{source}");
        }
    }
    // The text of other blocks is Markdown, and so is what follows a sample.
    for (source, line) in [
        (format!(":::{{note}}\n{link}\n:::\n"), 4),
        (format!("::: code-group\n{link}\n:::\n"), 4),
        (format!("::: {{.code}}\n{link}\n:::\n"), 4),
        (format!(":::{{code}} md\na\n::::\n\n{link}\n"), 7),
        (format!("```md\n:::{{code}} md\n```\n\n{link}\n"), 7),
        (format!("Write `:::{{code}}` first.\n\n{link}\n"), 5),
    ] {
        let (found, diff) = outcome("a.md", &format!("{HEADING}{source}")).await;
        assert_eq!(found, [format!("FIX {line} #Getting_Started")], "{source}");
        assert_ne!(diff, "", "{source}");
    }
    // A heading in a sample is no proof.
    let source = ":::{code-block} md\n# One Two\n:::\n\n[x](#One_Two)\n";
    let (_, diff) = outcome("a.md", source).await;
    assert_eq!(diff, "", "{source}");
}

/// Obsidian finds a heading by its text and a block by its name:
/// <https://obsidian.md/help/links>.
#[tokio::test]
async fn links_of_obsidian_are_not_edited() {
    let source = format!(
        "{HEADING}Text. ^getting-started\n\n[a](#Getting%20Started) [b](#^getting-started)\n\n\
         [c](#Gone%20Part) [d](#Getting_Started)\n"
    );
    let (found, diff) = outcome("a.md", &source).await;
    let expected = [
        "UNVERIFIED 5 #Getting%20Started",
        "UNVERIFIED 5 #^getting-started",
        "BROKEN 7 #Gone%20Part",
        "FIX 7 #Getting_Started",
    ];
    assert_eq!(found, expected);
    assert!(!diff.contains("+[a]"), "{diff}");
}

/// Docusaurus reads a path without an extension from the address of the page, not
/// from its folder: <https://docusaurus.io/docs/markdown-features/links>.
#[tokio::test]
async fn a_route_of_a_site_is_not_taken_for_a_file() {
    for (page, link, other, label) in [
        ("docs/a/x.md", "../b#Foo_Bar", "docs/a/b.md", "UNVERIFIED"),
        ("docs/a/x.mdx", "../b#Foo_Bar", "docs/a/b.mdx", "UNVERIFIED"),
        ("docs/a/README.md", "../b#Foo_Bar", "b.md", "UNVERIFIED"),
        (
            "docs/a/x.md",
            "../b#Foo_Bar",
            "docs/a/b/index.md",
            "UNVERIFIED",
        ),
        ("docs/a/x.md", "../b.md#Foo_Bar", "docs/a/b.md", "FIX"),
        ("docs/a/x.md", "../b#Foo_Bar", "docs/a/c.md", "FIX"),
    ] {
        let source = format!("[x]({link})\n");
        let files = [
            (page, &*source),
            ("docs/b.md", "# Foo Bar\n"),
            (other, "Text.\n"),
        ];
        let report = scan(&files).await;
        let [finding] = &report.findings[..] else {
            panic!("{page} {link}: {:?}", report.findings)
        };
        let found = match finding.verdict {
            Verdict::Fix { .. } => "FIX",
            Verdict::Unverified(_) => "UNVERIFIED",
            _ => "wrong",
        };
        assert_eq!(found, label, "{page} {link}");
    }
}

/// The second of two headings with one anchor gets a number.
#[tokio::test]
async fn different_headings_with_one_anchor_prove_nothing() {
    // markdown-it-anchor keeps the signs, so `#foo()` may work on some site.
    for (first, second, link, label) in [
        ("foo", "foo()", "#foo()", "UNVERIFIED"),
        ("-f", "-F", "#-F", "BROKEN"),
    ] {
        let source = format!("### `{first}`\n\n### `{second}`\n\n[x]({link})\n");
        assert_unedited("a.md", &source, &[&format!("{label} 5 {link}")]).await;
    }
    // The same heading twice is one text, and a link means the first.
    let source = "## Part One\n\n## Part One\n\n[x](#Part_One)\n";
    let (found, _) = outcome("a.md", source).await;
    assert_eq!(found, ["FIX 5 #Part_One"]);
}

/// A heading or id that only a code sample holds is no proof.
#[tokio::test]
async fn anchors_in_mdx_code_samples_are_never_proposed() {
    let mut samples = Vec::new();
    for name in ["Pre", "Script", "Style", "TextArea"] {
        for blank in ["", "\n"] {
            samples.push(format!("<{name} code={{`\nnpm i\n{blank}{HEADING}`}} />"));
            samples.push(format!("<{name}>{{`\nnpm i\n{blank}{HEADING}`}}</{name}>"));
        }
    }
    for open in [
        "<F title=\"the users' files\" glob='{/*.md,x}' />",
        "export const r = /[{/*]/",
    ] {
        samples.push(format!("{open}\n\n```md\n{{/* note */}}\n{HEADING}```"));
    }
    samples.push("<Code code={'<a id=getting-started></a>'} />".into());
    for sample in samples {
        let (found, diff) = outcome("a.mdx", &format!("{LINK}\n{sample}\n")).await;
        assert_eq!(found, ["BROKEN 1 #Getting_Started"], "{sample}");
        assert_eq!(diff, "", "{sample}");
        // The same page, seen from another file.
        let report = scan(&[("a.mdx", &sample), ("b.md", "[x](a.mdx#Getting_Started)\n")]).await;
        assert!(fix::changes(&report).is_empty(), "{sample}");
    }
}

/// Text that ends the reading of the block, inside an element that is skipped.
#[tokio::test]
async fn code_after_a_raw_text_element_is_not_edited() {
    for element in [
        "<title>{\"<!--\"}</title>",
        "<style>{\"/* <!-- */\"}</style>",
        "<script>{\"<!--\"}</script>",
        "<script>{'<a t=\"'}</script>",
    ] {
        for file in ["a.mdx", "a.md"] {
            let code = "<Code v={`<a href=\"#Getting_Started\">x</a>`} />";
            let source = format!("{HEADING}<div>\n{element}\n{code}\n</div>\n");
            let (_, diff) = outcome(file, &source).await;
            assert_eq!(diff, "", "{source}");
            let code = "<Code v={`<a id=\"getting-started\">x</a>`} />";
            let source = format!("{LINK}\n<div>\n{element}\n{code}\n</div>\n");
            assert_unedited(file, &source, &["BROKEN 1 #Getting_Started"]).await;
            let link = format!("[x]({file}#Getting_Started)\n");
            let report = scan(&[(file, &source), ("b.md", &link)]).await;
            assert!(fix::changes(&report).is_empty(), "{source}");
        }
    }
    // Other generators give this heading the anchor of the link.
    let source = "<a id=\"foo--bar\"></a>\n\n<F title=\"the users' files\" glob='{/*.md,x}' />\n\n\
                  # Foo & Bar\n\n{/* c */}\n\n[x](#foo-bar)\n";
    let (_, diff) = outcome("a.mdx", source).await;
    assert_eq!(diff, "");
}

#[tokio::test]
async fn definitions_and_comments_that_are_not_shown_are_not_edited() {
    let definition = "[ref]: #Getting_Started\n";
    for name in ["title", "script", "style", "textarea"] {
        let source = format!("{HEADING}<{name}>\n\n{definition}\n</{name}>\n");
        for file in ["a.md", "a.mdx"] {
            assert_unedited(file, &source, &[]).await;
        }
        let after = format!("{source}\n[x][after]\n\n[after]: #Getting_Started\n");
        let (found, diff) = outcome("a.md", &after).await;
        assert_eq!(
            (found.len(), diff.matches("\n+").count()),
            (1, 2),
            "{after}"
        );
    }
    let hidden = "[go](#Getting_Started)";
    for comment in [
        format!("{{// {hidden}\n}}"),
        format!("{{ // {hidden} /* {hidden}\n}}"),
        format!("{{/* {hidden} */}}"),
        format!("{{// a\n// {hidden}\n}}"),
        format!("{{/* a */ // {hidden}\n}}"),
        format!("{{// a\n/* b */ /* {hidden}\n{hidden} */}}"),
    ] {
        let source = format!("{HEADING}Users' guide {comment} [x](gone.md)\n");
        let (found, diff) = outcome("a.mdx", &source).await;
        assert!(found.iter().any(|f| f.ends_with("gone.md")), "{source}");
        assert_eq!(diff, "", "{source}");
    }
}

/// Even where a string is not recognised, no valid link is edited.
#[tokio::test]
async fn an_anchor_that_may_be_in_a_comment_prevents_a_repair() {
    let id = "<a id=\"Getting_Started\"></a>";
    for before in [
        format!("<Code open=\"{{/*\" />\n\n{id}\n\n{{/* real */}}"),
        format!("<Code code=\"\n\n{{/*.md,x}}\n\" />\n\n{id}\n\n{{/* real */}}"),
        format!("{{/* {id} */}}"),
        format!("---\nglob: \"{{/*.md,x}}\"\n---\n\n{id}\n\n{{/* real */}}"),
    ] {
        for link in ["#GettingStarted", "#getting_started"] {
            let source = format!("{before}\n\n{HEADING}[go]({link})\n");
            let line = source.lines().count();
            assert_unedited("a.mdx", &source, &[&format!("BROKEN {line} {link}")]).await;
        }
    }
}

/// What was taken for a comment may be text, so a link to it is not broken.
#[tokio::test]
async fn an_exact_anchor_in_a_possible_comment_is_not_called_broken() {
    for open in [
        "export const start = /[{/*]/",
        "<Files title=\"the pages' list\" glob='{/*.md,x}' />",
        "{/* a real comment",
    ] {
        let source = format!(
            "{open}\n\n{HEADING}<a id=\"help\"></a>\n\n{{/* real */}}\n\n\
             [a](#getting-started) [b](#help) [c](#gone)\n"
        );
        let (found, diff) = outcome("a.mdx", &source).await;
        let line = source.lines().count();
        let expected = [
            format!("UNVERIFIED {line} #getting-started"),
            format!("UNVERIFIED {line} #help"),
            format!("BROKEN {line} #gone"),
        ];
        assert_eq!(found, expected, "{source}");
        assert_eq!(diff, "", "{source}");
    }
}

#[tokio::test]
async fn a_link_to_a_folder_named_like_a_tag_is_no_tag() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("Style")).unwrap();
    fs::write(dir.path().join("Style/a b.md"), "").unwrap();
    let source = "[x](<Style/a b.md>) [y][z] [u][v]\n\n[z]: <Style/a b.md>\n[v]:\n<Style/a b.md>\n";
    fs::write(dir.path().join("a.mdx"), source).unwrap();
    let report = run(dir.path(), provenfix::Options::default())
        .await
        .unwrap();
    assert!(report.findings.is_empty(), "{}", report.render());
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

#[tokio::test]
async fn a_raw_text_tag_in_prose_or_code_hides_no_link() {
    for name in ["script", "style", "textarea", "title"] {
        for (before, after) in [
            (
                format!("<Tip>\nUse the `<{name}>` tag.\n</Tip>"),
                format!("```html\n<{name}></{name}>\n```"),
            ),
            (
                format!("<details>\nUse the <{name}> tag.\n</details>"),
                format!("Close it with `</{name}>`."),
            ),
            (format!("Add a <{name}> tag."), format!("`</{name}>`")),
            (
                format!("Add a <{name}> tag."),
                format!("<!-- </{name}> -->"),
            ),
            (format!("Add a <{name}> tag."), format!("Then </{name}>.")),
            (
                format!("Add a <{name}> tag."),
                format!("<{name}>\nx\n</{name}>"),
            ),
        ] {
            for file in ["a.md", "a.mdx"] {
                let source = format!("{before}\n\n[gone](gone.md)\n\n{after}\n");
                let expected = format!("BROKEN {} gone.md", before.lines().count() + 2);
                assert_unedited(file, &source, &[&expected]).await;
                // The end is in doubt, so a repair is only reported.
                let source = format!("{HEADING}{before}\n\n{LINK}\n{after}\n");
                let expected = format!("BROKEN {} #Getting_Started", before.lines().count() + 4);
                assert_unedited(file, &source, &[&expected]).await;
            }
        }
    }
}

#[tokio::test]
async fn capitalised_mdx_tags_are_components() {
    for name in ["Title", "Style", "Script", "TextArea"] {
        let anchor = "<a href=\"gone.md\">gone</a>";
        let source = format!("<{name}>\n\n{anchor}\n\n</{name}>\n");
        assert_unedited("a.mdx", &source, &["BROKEN 3 gone.md"]).await;
        // Reported, but the element could hold a code sample.
        let source = format!("{HEADING}<{name}>\n\n{LINK}\n</{name}>\n");
        assert_unedited("a.mdx", &source, &["BROKEN 5 #Getting_Started"]).await;
        let source = format!("{HEADING}<{name} />\n\n{LINK}");
        let (found, _) = outcome("a.mdx", &source).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].ends_with(" 5 #Getting_Started"), "{found:?}");
        // Lower-case names are the HTML elements, and `/>` closes them in JSX.
        let html = name.to_lowercase();
        let source = format!("<{html}>\n\n[gone](gone.md)\n\n</{html}>\n");
        assert_unedited("a.mdx", &source, &[]).await;
        let source = format!("{HEADING}a <{html} class=\"c\" />\n\n{LINK}");
        let (found, _) = outcome("a.mdx", &source).await;
        assert_eq!(found, ["FIX 5 #Getting_Started"], "{source}");
    }
}

#[tokio::test]
async fn markdown_links_in_a_title_component_are_reported() {
    let source = "<Title>\n\n[gone](gone.md)\n\n</Title>\n";
    assert_unedited("a.mdx", source, &["BROKEN 3 gone.md"]).await;
}

#[tokio::test]
async fn ids_the_html_scanner_cannot_read_give_no_edit() {
    for tag in [
        "<a id={\"Getting_Started\"}></a>",
        "<a id={'Getting_Started'}></a>",
        "<Anchor id={'Getting_Started'} />",
        "<div onClick={() => go()} id=\"Getting_Started\"></div>",
        "<a style={{color: \"red\"}} id=\"Getting_Started\"></a>",
        "<a style={{color: \"red\"}}\n   name = 'Getting_Started'></a>",
        "- item\n\n      <a id={\"Getting_Started\"}></a>",
    ] {
        let source = format!("{tag}\n\n{HEADING}{LINK}");
        let expected = format!("UNVERIFIED {} #Getting_Started", source.lines().count());
        assert_unedited("a.mdx", &source, &[&expected]).await;
        // Some generators read `.md` files as MDX.
        assert_unedited("a.md", &source, &[&expected]).await;
    }
    // Code, other attributes and queries are no obstacle.
    for text in [
        "`<a id={x}>`",
        "```jsx\n<a id={x} style={{}}>\n```",
        "<Foo data-id={x} grid={y} />",
        "[q](?id=1&name=2)",
    ] {
        let source = format!("{text}\n\n{HEADING}{LINK}");
        let (found, _) = outcome("a.mdx", &source).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].starts_with("FIX"), "{source}: {found:?}");
    }
}

#[tokio::test]
async fn a_tag_closed_on_the_next_line_gives_no_edit() {
    for id in ["\"Getting_Started\"", "Getting_Started"] {
        let source = format!("<a id={id}\n></a>\n\n{HEADING}{LINK}");
        let (_, diff) = outcome("a.md", &source).await;
        assert_eq!(diff, "", "{source}");
    }
}

#[tokio::test]
async fn other_mdx_comment_forms_are_not_edited() {
    for comment in [
        "{// [go](#Getting_Started)\n}",
        "{/* #[go](#Getting_Started) */}",
        "{/* a */ /* [go](#Getting_Started) */}",
        "{/* it's \"open */} {/* [go](#Getting_Started) */}",
    ] {
        assert_unedited("a.mdx", &format!("{HEADING}{comment}\n"), &[]).await;
    }
    // A comment after other code is not recognised for certain.
    let source = format!("{HEADING}{{x /* [go](#Getting_Started) */}}\n");
    assert_unedited("a.mdx", &source, &["BROKEN 3 #Getting_Started"]).await;
    let source = format!("{HEADING}{{x /* a */}}\n\n{LINK}");
    let (found, _) = outcome("a.mdx", &source).await;
    assert_eq!(found, ["FIX 5 #Getting_Started"]);
    let source = format!("{{x /*\n{HEADING}*/}}\n\n{LINK}");
    assert_unedited("a.mdx", &source, &["BROKEN 6 #Getting_Started"]).await;
}

/// Without the comment the address has other text, which is not in the file.
#[test]
fn a_comment_in_an_address_gives_no_edit() {
    for source in [
        "[(]: {/*\r\n*/}",
        "[r]: https://a.example/{/* x */}",
        "[r]: https://a.example/{/*x*/}",
        "[r]: https://a.example/{/*\n*/}",
        "[x](https://a.example/{/* x */})",
        "[x](https://a.example/{/*x*/})",
        "<https://a.example/{/*x*/}>",
    ] {
        let links = mdx(source);
        assert_eq!(links.len(), 1, "{source:?}");
        assert!(!links[0].editable, "{source:?}: {links:?}");
    }
}

/// The server moves every address to the same one with a slash at the end.
#[tokio::test]
async fn a_redirected_address_with_a_comment_gives_no_edit() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| {
            let path = request.url.path();
            if path.ends_with('/') {
                ResponseTemplate::new(200)
            } else {
                ResponseTemplate::new(301).insert_header("location", format!("{path}/"))
            }
        })
        .mount(&server)
        .await;
    let at = server.uri();
    let options = || provenfix::Options {
        allow_loopback_for_tests: true,
        ..provenfix::Options::default()
    };
    let mut edits = Vec::new();
    for address in ["guide", "{/*x*/}", "guide{/*x*/}", "{/*\n*/}"] {
        for source in [
            format!("[x]({at}/{address})\n"),
            format!("[r]: {at}/{address}\n"),
            format!("<{at}/{address}>\n"),
        ] {
            let dir = TempDir::new().unwrap();
            fs::write(dir.path().join("a.mdx"), &source).unwrap();
            let report = run(dir.path(), options()).await.unwrap();
            if !fix::diff(&fix::changes(&report)).is_empty() {
                edits.push(source.replace(&at, ""));
            }
        }
    }
    // Without a comment the same redirect is repaired.
    assert_eq!(edits, ["[x](/guide)\n", "[r]: /guide\n", "</guide>\n"]);
}

/// The address that a reader gets is not known, so none is requested.
#[tokio::test]
async fn an_address_with_a_comment_is_not_called_broken() {
    let server = MockServer::start().await;
    let at = server.uri();
    for source in [
        format!("[r]: {at}/{{/* x */}}\n"),
        format!("[r]: {at}/{{/*\n*/}}\n"),
        format!("[x]({at}/guide{{/*x*/}})\n"),
        format!("<{at}/{{/*x*/}}>\n"),
    ] {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.mdx"), &source).unwrap();
        let options = provenfix::Options {
            allow_loopback_for_tests: true,
            ..provenfix::Options::default()
        };
        let report = run(dir.path(), options).await.unwrap();
        // Read as a template it is not a link, and otherwise it is not requested.
        let verdict = report.findings.first().map(|f| &f.verdict);
        assert!(
            matches!(verdict, None | Some(Verdict::Unverified(_))),
            "{source}: {verdict:?}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// The link is broken for readers, so `check` must fail even without a repair.
#[test]
fn a_proven_repair_left_to_the_author_fails_the_check() {
    for link in ["[x](#One\\_Two)", "<a href=#One_Two>x</a>"] {
        let source = format!("# One Two\n\n{link}\n");
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("a.md");
        fs::write(&file, &source).unwrap();
        let go = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_provenfix"))
                .args(args)
                .arg(dir.path())
                .output()
                .unwrap()
        };
        let check = go(&["check"]);
        assert_eq!(check.status.code(), Some(1), "{link}");
        let text = String::from_utf8(check.stdout).unwrap();
        assert!(text.contains("BROKEN a.md:3"), "{text}");
        assert!(text.contains("should be #one-two"), "{text}");
        assert!(go(&["fix", "--dry-run"]).stdout.is_empty());
        assert_eq!(go(&["fix", "--write"]).status.code(), Some(0));
        assert_eq!(fs::read_to_string(&file).unwrap(), source);
    }
}

/// A statement of MDX goes on after an empty line, and so does an expression.
#[test]
fn addresses_in_strings_of_mdx_are_not_edited() {
    let source = "export const demo = {\n  a: 1,\n\n  url: \"http://a.b/one\",\n  b: 'http://a.b/two'\n}\n\n\
                  {fetch(`http://a.b/three`)}\n\nSee http://a.b/four and \"http://a.b/five\".\n";
    let editable: Vec<_> = mdx(source).into_iter().filter(|l| l.editable).collect();
    let urls: Vec<_> = editable.iter().map(|l| l.url.as_str()).collect();
    assert_eq!(urls, ["http://a.b/four"]);
    for source in [
        "export const url=\"http://a.b/x\"\n",
        "{x==\"http://a.b/x\"}\n",
        "{t(\"Visit http://a.b/x\")}\n",
        "export const s = `Intro\n\nhttp://a.b/x`\n",
        "export const a = {\n\n  text: `See\n  http://a.b/x`\n}\n",
    ] {
        let links = mdx(source);
        assert!(links.iter().all(|l| !l.editable), "{source}: {links:?}");
    }
    let source =
        "\"A\" and [x](http://a.b/1) <a href = \"http://a.b/2\">x</a>\n\nDon't use http://a.b/3\n";
    assert_eq!(mdx(source).iter().filter(|l| l.editable).count(), 3);
}

/// <https://docs.github.com/en/get-started/writing-on-github/working-with-advanced-formatting/writing-mathematical-expressions>
#[tokio::test]
async fn formulas_hold_no_links() {
    let source = "The mean $E[X](t)$ grows.\n\n$$\nf[n](x) = 1\n$$\n";
    let (found, _) = outcome("a.md", source).await;
    assert_eq!(found, [""; 0]);
    // A price is no formula.
    let source = "From $5 [x](y) to $6, or $5 [x](z).\n";
    let (found, _) = outcome("a.md", source).await;
    assert_eq!(found, ["BROKEN 1 y", "BROKEN 1 z"]);
    // Neither are names and prices that only the parser takes for one.
    for source in [
        "[$emit](gone.md) and [$on](a.md)\n",
        "It costs $5 ([x](gone.md)) or ($6).\n",
        "Set $HOME, see [x](gone.md) ($PATH).\n",
        "From $5, see [x](gone.md), was US$8.\n",
    ] {
        let (found, _) = outcome("a.md", source).await;
        assert_eq!(found, ["BROKEN 1 gone.md"], "{source}");
    }
}

#[test]
fn many_tags_on_one_line_are_fast() {
    let source = "x {% highlight %} ".repeat(110_000);
    let start = std::time::Instant::now();
    assert_eq!(mdx(&source).len(), 0);
    let time = start.elapsed();
    assert!(time.as_secs() < 5, "{time:?}");
}

/// The verdicts for one page of a site, without the web.
async fn labels(files: &[(&str, &str)]) -> Vec<&'static str> {
    let report = scan(files).await;
    let label = |f: &provenfix::Finding| match f.verdict {
        Verdict::Fix { .. } => "FIX",
        Verdict::Broken(_) => "BROKEN",
        Verdict::Unverified(_) => "UNVERIFIED",
        _ => "OTHER",
    };
    report.findings.iter().map(label).collect()
}

/// Hexo keeps the case of a heading unless `modifyAnchors` is set:
/// <https://github.com/hexojs/hexo-renderer-marked>. It has the settings file
/// that Jekyll has.
#[tokio::test]
async fn hexo_keeps_the_case_of_anchors() {
    let page = "[x](#Getting-Started)\n\n## Getting Started\n";
    let hexo = [
        ("_config.yml", "title: Blog\ntheme: landscape\n"),
        ("source/_posts/a.md", page),
        ("source/b.md", "[x](#gone)\n\n## Getting Started\n"),
    ];
    assert_eq!(labels(&hexo).await, ["UNVERIFIED", "BROKEN"]);
    for jekyll in [
        "theme: jekyll-theme-cayman\n",
        "baseurl: /x\n",
        "markdown: kramdown\n",
    ] {
        let files = [("_config.yml", jekyll), ("a.md", page)];
        assert_eq!(labels(&files).await, ["FIX"], "{jekyll}");
    }
}

/// markdown-it-anchor keeps every sign and only encodes it:
/// <https://github.com/valeriangalliat/markdown-it-anchor/blob/master/index.js>.
#[tokio::test]
async fn anchors_that_keep_their_signs_are_not_edited() {
    let page = "[x](#setup-(linux)) [y](#what%27s-new%3F) [z](#Setup_Linux)\n\n\
                ## Setup (Linux)\n\n## What's  new?\n";
    assert_eq!(
        labels(&[("a.md", page)]).await,
        ["UNVERIFIED", "UNVERIFIED", "FIX"]
    );
}

/// Zola writes the letters of an anchor in ASCII:
/// <https://www.getzola.org/documentation/getting-started/configuration/>.
#[tokio::test]
async fn zola_is_a_generator() {
    for name in ["config.toml", "zola.toml"] {
        let files = [
            (name, "base_url = \"https://a.b\"\n"),
            ("content/a.md", "[x](#cafe)\n\n## Café\n"),
        ];
        assert_eq!(labels(&files).await, ["UNVERIFIED"], "{name}");
    }
    // Also after a byte order mark.
    let files = [
        ("config.toml", "\u{feff}baseURL = \"https://a.b\"\n"),
        ("content/a.md", "[x](#cafe)\n\n## Café\n"),
    ];
    assert_eq!(labels(&files).await, ["UNVERIFIED"]);
    // The settings of a program are none of a site.
    let files = [
        ("config.yaml", "api_base_url: https://a.b\n"),
        ("a.md", "[x](#cafe)\n\n## Café\n"),
    ];
    assert_eq!(labels(&files).await, ["BROKEN"]);
}

/// A site publishes `b.md` as `/b/`, and Docusaurus drops the number of
/// `01-intro.md`: <https://docusaurus.io/docs/sidebar/autogenerated>.
#[tokio::test]
async fn an_address_of_a_site_is_not_called_broken() {
    for (config, page, link, other) in [
        ("mkdocs.yml", "docs/a.md", "../b/", "docs/b.md"),
        (
            "docusaurus.config.js",
            "docs/02-next.md",
            "./intro",
            "docs/01-intro.md",
        ),
        ("astro.config.mjs", "docs/a.md", "../b/", "docs/b.md"),
        ("eleventy.config.js", "docs/a.md", "../b/", "docs/b.md"),
    ] {
        let source = format!("[x]({link}) [y](gone.md)\n");
        let files = [(config, ""), (page, &*source), (other, "Text.\n")];
        assert_eq!(labels(&files).await, ["UNVERIFIED", "BROKEN"], "{config}");
    }
    let plain = [("a.md", "[x](../b/) [y](b)\n")];
    assert_eq!(labels(&plain).await, ["UNVERIFIED", "BROKEN"]);
}

/// `BROKEN` findings of a tree.
async fn broken(files: &[(&str, &str)]) -> Vec<String> {
    let report = scan(files).await;
    let broken = report.findings.into_iter();
    broken
        .filter(|f| matches!(f.verdict, Verdict::Broken(_) | Verdict::Fix { .. }))
        .map(|f| f.url)
        .collect()
}

/// `@site` is the folder of a Docusaurus site:
/// <https://docusaurus.io/docs/markdown-features/links>.
#[tokio::test]
async fn paths_with_an_alias_are_not_files() {
    let page = "![l](@site/static/l.png) [a](@/b.md) [b](~@/b.md) [c](~/b.md) [d](@gone/b.md)\n";
    assert_eq!(broken(&[("docs/a.md", page)]).await, ["@gone/b.md"]);
}

/// GitHub shows a template at the address of an issue or a pull request.
#[tokio::test]
async fn links_of_templates_do_not_start_at_their_file() {
    for name in [
        ".github/PULL_REQUEST_TEMPLATE.md",
        ".github/ISSUE_TEMPLATE/bug.md",
        "docs/pull_request_template.md",
        "PULL_REQUEST_TEMPLATE/one.md",
        "issue_template.md",
    ] {
        let page = "[a](../blob/main/CONTRIBUTING.md) [b](../issues) [c](#Gone)\n";
        assert_eq!(broken(&[(name, page)]).await, ["#Gone"], "{name}");
    }
    let page = "[a](../blob/main/CONTRIBUTING.md)\n";
    assert_eq!(broken(&[(".github/README.md", page)]).await.len(), 1);
    // The folder of the templates may be scanned alone, but one above it says nothing.
    let dir = TempDir::new().unwrap();
    let folder = dir.path().join("ISSUE_TEMPLATE");
    fs::create_dir_all(folder.join("docs")).unwrap();
    fs::write(folder.join("docs/a.md"), "[a](gone.md)\n").unwrap();
    for (root, count) in [(folder.clone(), 0), (folder.join("docs"), 1)] {
        let report = run(&root, provenfix::Options::default()).await.unwrap();
        let broken = report.findings.iter();
        let broken = broken.filter(|f| matches!(f.verdict, Verdict::Broken(_)));
        assert_eq!(broken.count(), count, "{root:?}");
    }
}

#[tokio::test]
async fn a_path_may_leave_out_every_markdown_extension() {
    let files = [
        ("a.md", "[g](guide) [h](guide.html)\n"),
        ("guide.markdown", "Text.\n"),
    ];
    assert_eq!(broken(&files).await, [""; 0]);
}

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#scrolling-to-a-fragment>
#[tokio::test]
async fn the_top_of_a_page_has_no_case() {
    assert_eq!(
        broken(&[("a.md", "[a](#Top) [b](#TOP) [c](#top)\n")]).await,
        [""; 0]
    );
}

/// The files of a submodule are often not there.
#[tokio::test]
async fn a_submodule_that_is_not_checked_out_is_not_broken() {
    let modules = "[submodule \"lib\"]\n\tpath = libs/one\n\turl = https://a.b/c\n";
    let page = "[a](libs/one/README.md) [b](libs/onetwo/README.md)\n";
    let files = [(".gitmodules", modules), ("a.md", page)];
    assert_eq!(broken(&files).await, ["libs/onetwo/README.md"]);
    // With its files there, a missing one is broken.
    let files = [files[0], files[1], ("libs/one/LICENSE", "")];
    let both = ["libs/one/README.md", "libs/onetwo/README.md"];
    assert_eq!(broken(&files).await, both);
}
