//! A repair must never touch a link that already works, nor text that only
//! looks like a link: HTML attributes, raw text elements and MDX comments.

use provenfix::extract::mdx;
use provenfix::{Report, Verdict, fix, run};
use std::fs;
use std::process::Command;
use tempfile::TempDir;
use wiremock::matchers::{any, path};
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
            Verdict::Uncertain(_) => "UNCERTAIN",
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
    // Other attributes, and an `&` that starts no reference, do not hide the
    // anchor. The repair is refused, as any page with an HTML tag.
    for tag in ["<div class={x}></div>", "<a name=\"Q&A\"></a>"] {
        let (found, _) = outcome("a.md", &format!("{HEADING}{tag}\n\n{LINK}")).await;
        assert_eq!(found, ["UNCERTAIN 5 #Getting_Started"], "{tag}");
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
    assert_eq!(found, ["UNCERTAIN 5 #Getting_Started"]);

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
    // Content after the element, in the same block or not, is read again. A page
    // with a tag gets no repair, so the link is only reported.
    for source in [
        format!("<div>\n{anchor}\n</div>\n"),
        format!("<div><title>\"it's</title>\n{anchor}\n</div>\n"),
        format!("<style>\na {{}}\n</style>\n{LINK}"),
        format!("`<title>` is code\n\n{LINK}"),
        format!("<!-- <title> -->\n\n{LINK}\n`</title>`\n"),
    ] {
        let (found, diff) = outcome("a.md", &format!("{HEADING}{source}")).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].starts_with("UNCERTAIN"), "{source}: {found:?}");
        assert_eq!(diff, "", "{source}");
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
        // What comes before it is a link for certain, but the page of the anchor
        // has a tag, so the repair is refused.
        let (found, _) = outcome("a.md", &format!("{HEADING}{LINK}\n{tag}\n{tail}")).await;
        assert_eq!(found, ["UNCERTAIN 3 #Getting_Started"]);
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
        // The used one is found, but a page with a tag gets no repair.
        let line = after.lines().count();
        let expected = format!("UNCERTAIN {line} #Getting_Started");
        assert_unedited("a.md", &after, &[&expected]).await;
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
    // Outside a code block, a brace leaves the repair to the author.
    for (name, before, label) in [
        ("a.mdx", "```\n{/*\n```\n\n", "FIX"),
        ("a.mdx", "~~~js\n{/*\n```\n~~~\n\n", "FIX"),
        ("a.mdx", "- ```\n  {/*\n  ```\n\n", "FIX"),
        ("a.mdx", "`{/*` and ``a ` {/*``\n\n", "UNCERTAIN"),
        ("a.mdx", "\\{/* text\n\n", "UNCERTAIN"),
        ("a.md", "{/* text\n\n", "UNCERTAIN"),
    ] {
        let source = format!("{HEADING}{before}{LINK}\n`*/`\n");
        let (found, _) = outcome(name, &source).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].starts_with(label), "{source}: {found:?}");
    }
    let (found, _) = outcome("a.mdx", &format!("{HEADING}{{/* open\n\n{LINK}")).await;
    assert_eq!(found, ["UNCERTAIN 5 #Getting_Started"]);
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
        // Visible, but a page with a tag gets no repair.
        assert_eq!(found, ["UNCERTAIN 5 #Getting_Started"], "{source}");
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
    // Code, other attributes and queries do not hide the anchor. A sign that may
    // open something still leaves the repair to the author.
    for (text, label) in [
        ("`<a id={x}>`", "UNCERTAIN"),
        ("```jsx\n<a id={x} style={{}}>\n```", "FIX"),
        ("<Foo data-id={x} grid={y} />", "UNCERTAIN"),
        ("[q](?id=1&name=2)", "FIX"),
    ] {
        let source = format!("{text}\n\n{HEADING}{LINK}");
        let (found, _) = outcome("a.mdx", &source).await;
        assert_eq!(found.len(), 1, "{source}");
        assert!(found[0].starts_with(label), "{source}: {found:?}");
    }
}

/// Marks that open no code there must not hide an id from the scan.
#[tokio::test]
async fn an_id_after_marks_that_open_no_code_makes_its_page_unverified() {
    let forms = [
        ("heading", "## A ` b\nText ID and ` c"),
        ("list item", "- a ` b\n- ID and ` c"),
        ("table cells", "| a ` | b |\n|---|---|\n| ID | ` |"),
        ("fence in an item", "- ```js\n  a\n\nID\n\n```js\nb\n```"),
        ("unclosed fence in an item", "- a\n\n  ```js\n  b\n- ID"),
        ("prose", "2026 ``` is a mark\n\nID\n\n```js\nb\n```"),
        (
            "fence after an unpaired mark",
            "a ` b\n```js\nc ` d\n\ne\n```\n\nID\n\n```js\nf\n```",
        ),
        ("quote", "> text <Foo\n>id={VALUE} />"),
        ("tag", "<Foo<T>id={VALUE} />"),
    ];
    let mut wrong = Vec::new();
    for (form, text) in forms {
        for value in ["\"Getting_Started\"", "ids[\"x\"]"] {
            let id = text.replace("ID", "<Foo id={VALUE} />");
            let id = id.replace("VALUE", value);
            let source = format!("{id}\n\n{HEADING}{LINK}\n[x](#setup)\n");
            let last = source.lines().count();
            let expected = [
                format!("UNVERIFIED {} #Getting_Started", last - 2),
                format!("UNVERIFIED {last} #setup"),
            ];
            for file in ["a.mdx", "a.md"] {
                let (found, diff) = outcome(file, &source).await;
                if found != expected || !diff.is_empty() {
                    wrong.push(format!("{file}, {form}, {value}: {found:?} {diff}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A sample that is surely closed says nothing about the ids of its page.
#[tokio::test]
async fn an_id_in_a_closed_sample_leaves_the_page_as_it_is() {
    for sample in [
        "```toml\nname = \"x\"\n```",
        "- ```toml\n  name = \"x\"\n  ```",
        "1. a\n\n   ```toml\n   name = \"x\"\n   ```",
        "<Tab>\n    ```toml\n    name = \"x\"\n    ```\n</Tab>",
        "> ```toml\n> name = \"x\"\n> ```",
        "a ` b\n\n`name = x`",
        "a `b\nname = x` c",
    ] {
        let source = format!("<b>a</b>\n\n{sample}\n\n[x](#setup)\n");
        let expected = format!("BROKEN {} #setup", source.lines().count());
        for file in ["a.mdx", "a.md"] {
            assert_unedited(file, &source, &[&expected]).await;
        }
    }
    // Known limits: the backticks are in strings or in raw HTML, and the id is real.
    for text in [
        "<Foo a=\"`\" id={ids[\"x\"]} b=\"`\" />",
        "<pre>\n```\n</pre>\n\n<Foo id={ids[\"x\"]} />\n\n```js\nb\n```",
    ] {
        let source = format!("{text}\n\n{HEADING}{LINK}\n[x](#setup)\n");
        let last = source.lines().count();
        let start = format!("UNCERTAIN {} #Getting_Started", last - 2);
        let setup = format!("BROKEN {last} #setup");
        for file in ["a.mdx", "a.md"] {
            assert_unedited(file, &source, &[&start, &setup]).await;
        }
    }
    // Without a tag in the text the repair stays too.
    let source = format!("- ```toml\n  name = \"x\"\n  ```\n\n{HEADING}{LINK}");
    let (found, diff) = outcome("a.mdx", &source).await;
    assert_eq!(found, ["FIX 7 #Getting_Started"]);
    assert!(!diff.is_empty());
}

#[tokio::test]
async fn a_self_closing_tag_in_mdx_hides_nothing_after_it() {
    for name in ["script", "style", "textarea", "pre"] {
        for (tag, line) in [
            (format!("<{name} src=\"x.js\" />"), 3),
            (format!("<{name}\n  src=\"x.js\"\n/>"), 4),
        ] {
            let source = format!("{HEADING}{tag}\n\n{LINK}\n[gone](gone.md)\n");
            let last = source.lines().count();
            let expected = [
                &format!("BROKEN {line} x.js")[..],
                // Another reading hides it, so it is not edited.
                &format!("BROKEN {} #Getting_Started", last - 2),
                &format!("BROKEN {last} gone.md"),
            ];
            assert_unedited("a.mdx", &source, &expected).await;
            // In HTML the element goes on.
            assert_unedited("a.md", &source, &expected[..1]).await;
            let source = format!("[x](#setup)\n\n{tag}\n\n## Setup\n");
            let expected = format!("BROKEN {line} x.js");
            assert_unedited("a.mdx", &source, &[&expected]).await;
        }
        // These are open.
        for tag in [
            format!("<{name} title=\"/>\">"),
            format!("<{name}>{{\"<b />\"}}"),
        ] {
            let source = format!("{tag}\n\n[x](gone.md)\n\n</{name}>\n");
            assert_unedited("a.mdx", &source, &[]).await;
        }
    }
}

#[tokio::test]
async fn an_id_in_spread_properties_gives_no_edit() {
    for id in [
        "<a {...{id: \"Getting_Started\"}}></a>",
        "<a {...{ 'id': 'Getting_Started' }} />",
        "<Anchor\n  {...{id: \"Getting_Started\"}}\n/>",
    ] {
        for page in [
            format!("{id}\n\n{HEADING}"),
            format!("{HEADING}{id}\n\n"),
            format!("{HEADING}<div>\n{id}\n</div>\n\n"),
        ] {
            let (_, diff) = outcome("a.mdx", &format!("{page}{LINK}")).await;
            assert_eq!(diff, "", "{page}");
            // The link may come first, or be in another file.
            let (_, diff) = outcome("a.mdx", &format!("{LINK}\n{page}")).await;
            assert_eq!(diff, "", "{page}");
            let report = scan(&[("a.mdx", &page), ("b.md", "[x](a.mdx#Getting_Started)\n")]).await;
            assert!(fix::changes(&report).is_empty(), "{page}");
        }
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
    assert_eq!(found, ["UNCERTAIN 5 #Getting_Started"]);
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
async fn redirect_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| {
            let path = request.url.path();
            if path.ends_with('/') {
                ResponseTemplate::new(200)
            } else {
                let query = &request.url[url::Position::AfterPath..];
                ResponseTemplate::new(301).insert_header("location", format!("{path}/{query}"))
            }
        })
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn a_redirected_address_with_a_comment_gives_no_edit() {
    let server = redirect_server().await;
    let at = server.uri();
    let options = || provenfix::Options {
        allow_loopback_for_tests: true,
        ..provenfix::Options::default()
    };
    let mut edits = Vec::new();
    for address in ["guide", "{/*x*/}", "guide{/*x*/}", "{/*\n*/}"] {
        for source in [
            format!("[x]({at}/{address})\n"),
            format!("[x][r]\n\n[r]: {at}/{address}\n"),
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
    // Without a comment the same redirect is repaired. An address in `<>` is also
    // the text that readers see, so it stays.
    assert_eq!(edits, ["[x](/guide)\n", "[x][r]\n\n[r]: /guide\n"]);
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
        assert_eq!(report.findings.len(), 1, "{source}");
        let verdict = &report.findings[0].verdict;
        assert!(
            matches!(verdict, Verdict::Unverified(_)),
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

/// <https://docs.github.com/en/get-started/writing-on-github/working-with-advanced-formatting/writing-mathematical-expressions>
#[tokio::test]
async fn a_link_in_a_formula_is_not_called_broken() {
    for (source, expected) in [
        ("The mean $E[X](t)$ grows.\n", "UNVERIFIED 1 t"),
        ("$$\nf[n](t) = 1\n$$\n", "UNVERIFIED 2 t"),
        ("|a|\n|-|\n|$E[X](t)$|\n", "UNVERIFIED 3 t"),
        (">$f[n](t)$ grows.\n", "UNVERIFIED 1 t"),
        ("**$f[n](t)$**\n", "UNVERIFIED 1 t"),
        // A repair is not suggested either.
        ("$f[n](#Set_up)$\n\n## Set up\n", "UNVERIFIED 1 #Set_up"),
        // A price is no formula, and neither is a name.
        ("From $5 [x](t) to $6.\n", "BROKEN 1 t"),
        ("[$emit](t) and [$on](https://a.example)\n", "BROKEN 1 t"),
        ("It costs $5 ([x](t)) or ($6).\n", "BROKEN 1 t"),
        ("Set $HOME, see [x](t) ($PATH).\n", "BROKEN 1 t"),
        ("Set $HOME, see [x](t) (${PATH}).\n", "BROKEN 1 t"),
        ("Set $x, see [x](t) ($_GET).\n", "BROKEN 1 t"),
        ("Use $$HOME, see [x](t), and $$PATH.\n", "BROKEN 1 t"),
        ("From $5, see [x](t), was US$8.\n", "BROKEN 1 t"),
        // Known limits: a price can hide a formula, and a later `$` makes one.
        ("It costs $5 ($f[n](t)$ in the paper).\n", "BROKEN 1 t"),
        ("It costs $5 ([x](t)), paid in US$.\n", "UNVERIFIED 1 t"),
        // What comes after a formula is text again.
        ("The mean $E$ is in [x](t).\n", "BROKEN 1 t"),
    ] {
        assert_unedited("a.md", source, &[expected]).await;
    }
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
async fn paths_with_an_alias_may_start_at_the_site() {
    let page = "![l](@site/static/l.png) [a](@/b.md) [b](~@/b.md) [c](~/b.md) [d](@gone/b.md)\n";
    let (found, _) = outcome("a.md", page).await;
    let lines = ["@site/static/l.png", "@/b.md", "~@/b.md", "~/b.md"];
    let mut expected: Vec<_> = lines
        .iter()
        .map(|url| format!("UNVERIFIED 1 {url}"))
        .collect();
    expected.push("BROKEN 1 @gone/b.md".into());
    assert_eq!(found, expected);
}

/// GitHub shows a template at the address of an issue or a pull request.
#[tokio::test]
async fn links_of_templates_do_not_start_at_their_file() {
    let page = "[a](../blob/main/CONTRIBUTING.md) [b](gone.md) [c](#Gone)\n";
    for name in [
        ".github/PULL_REQUEST_TEMPLATE.md",
        ".github/ISSUE_TEMPLATE/bug.md",
        "docs/pull_request_template.md",
        "PULL_REQUEST_TEMPLATE/one.md",
        "issue_template.md",
    ] {
        let report = scan(&[(name, page)]).await;
        assert_eq!(report.findings.len(), 3, "{name}: {}", report.render());
        assert_eq!(broken(&[(name, page)]).await, ["#Gone"], "{name}");
    }
    // GitHub takes no template from these.
    for name in [
        ".github/README.md",
        "packages/issue_template/README.md",
        "ISSUE_TEMPLATE/docs/a.md",
        "issue_template.github.io/a.md",
        "docs/issue_template.notes.md",
    ] {
        assert!(
            broken(&[(name, page)]).await.contains(&"gone.md".into()),
            "{name}"
        );
    }
    // No repair is suggested, not even one that is not sure.
    for top in ["", "<br>\n\n"] {
        let target = format!("{top}## Set up\n");
        let files = [
            (".github/issue_template.md", "[a](../a.md#Set_up)\n"),
            ("a.md", target.as_str()),
        ];
        let text = scan(&files).await.render();
        assert!(text.contains("UNVERIFIED"), "{text}");
        assert!(!text.contains("#set-up"), "{text}");
    }
    // The name of the scanned folder says nothing.
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("issue_template");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.md"), "[a](gone.md)\n").unwrap();
    let report = run(&root, provenfix::Options::default()).await.unwrap();
    assert!(matches!(report.findings[0].verdict, Verdict::Broken(_)));
}

#[tokio::test]
async fn a_path_may_leave_out_every_markdown_extension() {
    let files = [("a.md", "[g](guide)\n"), ("guide.markdown", "Text.\n")];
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

/// Only the scanned folder says whether something in it is a submodule.
#[cfg(unix)]
#[tokio::test]
async fn an_empty_folder_outside_the_root_is_no_submodule() {
    let dir = TempDir::new().unwrap();
    let (root, outside) = (dir.path().join("root"), dir.path().join("outside"));
    fs::create_dir_all(root.join("empty")).unwrap();
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("out")).unwrap();
    // A page name that is only guessed gets the same answer.
    let page = dir.path().join("c.markdown");
    fs::write(&page, "").unwrap();
    std::os::unix::fs::symlink(&page, root.join("c.markdown")).unwrap();
    fs::write(
        root.join("a.md"),
        "[a](out/gone.md) [b](empty/gone.md) [c](c)\n",
    )
    .unwrap();
    let (above, modules) = (dir.path().join(".gitmodules"), root.join(".gitmodules"));
    fs::write(&above, "").unwrap();
    for (own, expected) in [
        ("none", ["UNVERIFIED", "BROKEN", "UNVERIFIED"]),
        ("symlink", ["UNVERIFIED", "BROKEN", "UNVERIFIED"]),
        ("file", ["UNVERIFIED", "UNVERIFIED", "UNVERIFIED"]),
    ] {
        match own {
            "symlink" => std::os::unix::fs::symlink(&above, &modules).unwrap(),
            "file" => {
                fs::remove_file(&modules).unwrap();
                fs::write(&modules, "").unwrap();
            }
            _ => {}
        }
        let report = run(&root, provenfix::Options::default()).await.unwrap();
        let labels = report.findings.iter().map(|f| match f.verdict {
            Verdict::Broken(_) => "BROKEN",
            Verdict::Unverified(_) => "UNVERIFIED",
            _ => "OTHER",
        });
        assert_eq!(labels.collect::<Vec<_>>(), expected, "{own}");
    }
}

/// The files of a submodule are often not there.
#[tokio::test]
async fn a_submodule_that_is_not_checked_out_is_not_broken() {
    let page = "[a](libs/one/docs/README.md) [b](libs/two.md)\n";
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("libs/one")).unwrap();
    fs::write(dir.path().join("a.md"), page).unwrap();
    fs::write(dir.path().join("libs/three.md"), "Text.\n").unwrap();
    let both = ["libs/one/docs/README.md", "libs/two.md"];
    // An empty folder says nothing in a repository without submodules.
    for (file, expected) in [
        ("b.md", &both[..]),
        (".gitmodules", &both[1..]),
        ("libs/one/LICENSE", &both[..]),
    ] {
        fs::write(dir.path().join(file), "").unwrap();
        let report = run(dir.path(), provenfix::Options::default())
            .await
            .unwrap();
        let broken = report
            .findings
            .iter()
            .filter(|f| matches!(f.verdict, Verdict::Broken(_)));
        let broken: Vec<_> = broken.map(|f| f.url.as_str()).collect();
        assert_eq!(broken, expected, "{file}");
        assert_eq!(report.findings.len(), 2);
    }
}

/// A link in the code of a page is a value of the program, not text.
#[tokio::test]
async fn links_in_mdx_expressions_are_not_edited() {
    let heading = "## Getting Started\n\n";
    let mut edited = Vec::new();
    for code in [
        "export const a = {\n  b: 1,\n\n  tip: \"[go](#Getting_Started)\"\n}\n",
        "export const a = `\nSee\n\n[go](#Getting_Started)\n`\n",
        "{show(\"[go](#Getting_Started)\")}\n",
        "<Tip text={\"[go](#Getting_Started)\"} />\n",
        "Text {show(\"[go](#Getting_Started)\")} text.\n",
        "import '[go](#Getting_Started)'\n",
        "{show('![icon](#Getting_Started)')}\n",
        "{show(`first\n\n[r]: #Getting_Started\n\nlast`)}\n\n[go][r]\n",
        "{open && <a href=\"#Getting_Started\">go</a>}\n",
        "{open && <Tip>[go](#Getting_Started)</Tip>}\n",
        "{show({s: '}', tip: '[go](#Getting_Started)'})}\n",
        "{x /* } */ && '[go](#Getting_Started)'}\n",
        "{x // }\n && '[go](#Getting_Started)'}\n",
        "{/[}]/.test(x) && '[go](#Getting_Started)'}\n",
        "{show(`${`}`}\n\n[go](#Getting_Started)\n`)}\n",
        "{open &&\n\n[go](#Getting_Started)\n",
    ] {
        let (_, diff) = outcome("a.mdx", &format!("{heading}{code}")).await;
        if !diff.is_empty() {
            edited.push(code);
        }
    }
    assert!(edited.is_empty(), "edited: {edited:#?}");
    // Outside of an expression it is repaired.
    let (_, diff) = outcome("a.mdx", &format!("{heading}[go](#Getting_Started)\n")).await;
    assert!(diff.contains("+[go](#getting-started)"), "{diff}");
}

#[tokio::test]
async fn a_site_may_give_a_link_another_meaning() {
    let plain = format!("{HEADING}{LINK}");
    let mut missing = Vec::new();
    // Neither '&' in an anchor nor a leading slash can get FIX even in plain text.
    for (file, page, expected) in [
        ("a.md", plain.as_str(), "FIX 3 #Getting_Started"),
        ("a.mdx", plain.as_str(), "FIX 3 #Getting_Started"),
        (
            "a.md",
            "## Salt pepper\n\n[go](#Salt_pepper)\n",
            "FIX 3 #Salt_pepper",
        ),
    ] {
        let (found, _) = outcome(file, page).await;
        if found != [expected] {
            missing.push((file, expected, found));
        }
    }
    let relative = scan(&[
        ("docs/index.md", "[go](../guide.md#Getting_Started)\n"),
        ("guide.md", HEADING),
    ])
    .await;
    if !relative
        .findings
        .iter()
        .any(|f| matches!(f.verdict, Verdict::Fix { .. }))
    {
        missing.push((
            "docs/index.md",
            "FIX 1 ../guide.md#Getting_Started",
            vec![relative.render()],
        ));
    }

    let tagged = |open: &str, close: &str| format!("{HEADING}{open}\n{LINK}{close}\n");
    let codeblock = tagged("{% codeblock %}", "{% endcodeblock %}");
    let shortcode = tagged("{{< code >}}", "{{< /code >}}");
    let component = format!("import Steps from './Steps'\n\n{HEADING}<Steps />\n\n{LINK}");
    let include = format!("{HEADING}[!INCLUDE [steps](steps.md)]\n\n{LINK}");
    let mut edited = Vec::new();
    for (name, files) in [
        ("codeblock", vec![("a.md", codeblock.as_str())]),
        ("code shortcode", vec![("a.md", shortcode.as_str())]),
        (
            "unknown generator",
            vec![("a.md", "## Salt & pepper\n\n[go](#Salt_&_pepper)\n")],
        ),
        ("imported component", vec![("a.mdx", component.as_str())]),
        (
            "included anchor",
            vec![
                ("a.md", include.as_str()),
                ("steps.md", "<a id=\"Getting_Started\"></a>\n"),
            ],
        ),
        (
            "anchor in parent",
            vec![
                (
                    "a.md",
                    "<a id=\"Getting_Started\"></a>\n\n[!INCLUDE [steps](includes/steps.md)]\n",
                ),
                ("includes/steps.md", plain.as_str()),
            ],
        ),
        (
            "site root under docs",
            vec![
                (".git/HEAD", ""),
                ("docs/index.md", "[go](/guide.md#Getting_Started)\n"),
                ("guide.md", HEADING),
                (
                    "docs/guide.md",
                    "# Setup\n\n<a id=\"Getting_Started\"></a>\n",
                ),
            ],
        ),
    ] {
        let report = scan(&files).await;
        if !fix::diff(&fix::changes(&report)).is_empty() {
            edited.push(name);
        }
    }
    assert!(
        edited.is_empty() && missing.is_empty(),
        "edited: {edited:?}, missing FIX: {missing:?}"
    );
}

#[tokio::test]
async fn local_links_that_show_their_destination_still_fail_the_check() {
    for path in ["", "Guide.md"] {
        let url = format!("{path}#Getting_Started");
        let page = format!("{HEADING}[{url}]({url})\n");
        let report = scan(&[("a.md", &page), ("Guide.md", HEADING)]).await;
        assert!(report.has_problems(), "{page}");
        assert!(matches!(
            &report.findings[0].verdict,
            Verdict::Fix { new, .. } if *new == format!("{path}#getting-started")
        ));
    }
    let report = scan(&[("a.md", "[guide.md](Guide.md)\n")]).await;
    assert!(report.has_problems());
    assert!(matches!(report.findings[0].verdict, Verdict::Broken(_)));
}

#[tokio::test]
async fn a_file_named_version_is_checked() {
    let server = redirect_server().await;
    let url = format!("{}/org/repo/v1/VERSION", server.uri());
    let dir = TempDir::new().unwrap();
    let page = format!("[file]({url}) [folder]({url}/) [example]({url}/guide)\n");
    fs::write(dir.path().join("a.md"), page).unwrap();
    let options = provenfix::Options {
        allow_loopback_for_tests: true,
        host_interval: std::time::Duration::ZERO,
        ..provenfix::Options::default()
    };
    let report = run(dir.path(), options).await.unwrap();
    assert_eq!(report.external, 1);
    assert_eq!(report.findings[0].url, url);
    assert!(matches!(report.findings[0].verdict, Verdict::Fix { .. }));
}

#[tokio::test]
async fn old_addresses_and_examples_are_left_alone() {
    let mut edited = Vec::new();
    let mut requested = Vec::new();
    let mut missing = Vec::new();
    for (name, path, page) in [
        ("old address", "old", "This page used to be at URL\n"),
        ("old link", "old", "This page used to be at [URL](URL)\n"),
        ("version address", "VERSION/guide", "URL\n"),
        ("version link", "VERSION/guide", "Example: [guide](URL)\n"),
        ("account", "users/YOUR_NAME", "[profile](URL)\n"),
        ("project", "org/YOUR-PROJECT/docs", "[docs](URL)\n"),
    ] {
        let server = redirect_server().await;
        let url = format!("{}/{path}", server.uri());
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("a.md");
        let options = || provenfix::Options {
            allow_loopback_for_tests: true,
            host_interval: std::time::Duration::ZERO,
            ..provenfix::Options::default()
        };
        fs::write(&file, page.replace("URL", &url)).unwrap();
        let report = run(dir.path(), options()).await.unwrap();
        if name == "old link" {
            assert_eq!(report.findings.len(), 1);
            assert_eq!(report.findings[0].url, url);
            assert!(matches!(report.findings[0].verdict, Verdict::Uncertain(_)));
        }
        if !fix::diff(&fix::changes(&report)).is_empty() {
            edited.push(name);
        }
        if path != "old" && !server.received_requests().await.unwrap().is_empty() {
            requested.push(name);
        }
        // The same old address with other words, or a real lower-case path.
        let url = url.to_ascii_lowercase();
        fs::write(&file, format!("[guide]({url})\n")).unwrap();
        let control = run(dir.path(), options()).await.unwrap();
        if !control
            .findings
            .iter()
            .any(|f| matches!(f.verdict, Verdict::Fix { .. }))
        {
            missing.push(name);
        }
    }
    assert!(
        edited.is_empty() && requested.is_empty() && missing.is_empty(),
        "edited: {edited:?}, requested: {requested:?}, missing FIX: {missing:?}"
    );
}

#[tokio::test]
async fn only_a_markdown_destination_can_be_repaired_after_a_bracket() {
    let server = redirect_server().await;
    let url = format!("{}/old", server.uri());
    let plain = "the address after ]( is plain text";
    for name in ["a.md", "a.mdx"] {
        for (page, reason) in [
            ("See [manual][r](URL)\n\n[r]: b.md\n", Some(plain)),
            ("See [outer [inner](b.md) `[` tail](URL)\n", Some(plain)),
            (
                "See URL here.\n",
                Some("it is not written as a plain Markdown link"),
            ),
            (
                "See <URL> here.\n",
                Some("the text of the link shows the old address"),
            ),
            ("See [manual](URL)\n", None),
            ("See [manual][r]\n\n[r]: URL\n", None),
        ] {
            let dir = TempDir::new().unwrap();
            fs::write(dir.path().join(name), page.replace("URL", &url)).unwrap();
            fs::write(dir.path().join("b.md"), "Manual\n").unwrap();
            let options = provenfix::Options {
                allow_loopback_for_tests: true,
                host_interval: std::time::Duration::ZERO,
                ..provenfix::Options::default()
            };
            let report = run(dir.path(), options).await.unwrap();
            assert_eq!(
                report.findings.len(),
                1,
                "{name}: {page}{}",
                report.render()
            );
            let finding = &report.findings[0];
            assert_eq!(finding.url, url);
            match reason {
                Some(reason) => assert!(
                    matches!(&finding.verdict, Verdict::Uncertain(why) if why.contains(reason)),
                    "{name}: {page}{}",
                    report.render()
                ),
                None => assert!(
                    matches!(finding.verdict, Verdict::Fix { .. }),
                    "{name}: {page}"
                ),
            }
        }
    }
}

#[tokio::test]
async fn a_link_that_shows_the_old_address_keeps_its_destination() {
    let server = redirect_server().await;
    let url = format!("{}/old", server.uri());
    let short = url.strip_prefix("http://").unwrap();
    let root = MockServer::start().await;
    Mock::given(path("/"))
        .respond_with(ResponseTemplate::new(301).insert_header("location", "/index.html"))
        .mount(&root)
        .await;
    Mock::given(path("/index.html"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&root)
        .await;
    let site = root.uri();
    let host = site.strip_prefix("http://").unwrap();
    for (name, page, refused, repairs) in [
        ("a.md", "[https://SHORT](URL) [guide](URL)\n", 1, 1),
        ("a.md", "[Docs (URL)](URL) [guide](URL)\n", 1, 1),
        ("a.mdx", "[Docs (URL)][r]\n\n[r]: URL\n", 1, 0),
        ("a.md", "[Docs (URL/other)](URL)\n", 0, 1),
        ("a.md", "[Docs (URLer)](URL)\n", 0, 1),
        ("a.md", "[**URL**](URL) [guide](URL)\n", 1, 1),
        ("a.mdx", "[`SHORT/`](URL) [guide](URL)\n", 1, 1),
        (
            "a.md",
            "[guide][r] [*SHORT*][r] [guide][s]\n\n[r]: URL\n[s]: URL\n",
            1,
            1,
        ),
        ("a.rst", "See [manual](URL) here.\n", 0, 1),
        ("a.rst", "See `URL <URL>`_ and `guide <URL>`_.\n", 3, 0),
        ("a.rst", "See `SHORT/?lang=en <URL?lang=en>`_.\n", 1, 0),
        (
            "a.rst",
            "See `URL?url=https://data.example/a <URL?url=https://data.example/a>`_.\n",
            2,
            0,
        ),
        (
            "a.rst",
            "See `SHORT\\_v1 <guide_>`_.\n\n.. _guide: URL_v1\n",
            1,
            0,
        ),
        (
            "a.rst",
            "See `URL`_.\n\n.. _`URL`: URL\n\n.. _guide: URL\n",
            4,
            0,
        ),
        ("a.rst", "See `URL!`_.\n\n.. _`URL!`: URL!\n", 3, 0),
        ("a.rst", "See HOST__.\n\n.. __: SITE/\n", 1, 0),
        ("a.rst", "See “HOST__”.\n\n.. __: SITE/\n", 1, 0),
        ("a.rst", "See `<URL>`__.\n", 1, 0),
        ("a.rst", "See `URL`_.\n\n.. _URL: URL\n", 3, 0),
        ("a.rst", ".. _`guide: one`: URL\n", 0, 1),
        ("a.rst", "See `SHORT`_.\n\n.. _`UPPER`: URL\n", 1, 0),
        ("a.rst", "See `SHORT <guide_>`_.\n\n.. _guide: URL\n", 1, 0),
        ("a.rst", "See UPPER/.\n\n.. _guide: URL\n", 1, 0),
        (
            "a.rst",
            "See `guide`__ and `SHORT`__.\n\n.. __: URL\n\n__ URL\n\n.. _guide: URL\n",
            3,
            0,
        ),
        (
            "a.rst",
            "See `SHORT`_.\n\n.. _`SHORT`: URL\n\nThis page used to be at URL.\n",
            1,
            1,
        ),
        ("a.rst", "See SHORT-guide.\n\n.. _guide: URL\n", 0, 1),
        ("a.rst", ".. _guide: URL\n", 0, 1),
        ("a.rst", "See `x <URL>`_.\n\n.. _guide: URL\n", 0, 2),
        ("a.rst", "See URL.\n\n.. _guide: URL\n", 0, 2),
    ] {
        let dir = TempDir::new().unwrap();
        let source = page
            .replace("URL", &url)
            .replace("SHORT", short)
            .replace("UPPER", &short.to_ascii_uppercase())
            .replace("HOST", host)
            .replace("SITE", &site);
        fs::write(dir.path().join(name), source).unwrap();
        let options = provenfix::Options {
            allow_loopback_for_tests: true,
            host_interval: std::time::Duration::ZERO,
            ..provenfix::Options::default()
        };
        let report = run(dir.path(), options).await.unwrap();
        assert_eq!(report.findings.len(), refused + repairs, "{page}");
        let (protected, controls) = report.findings.split_at(refused);
        for (i, finding) in protected.iter().enumerate() {
            let reason =
                if page.ends_with("URL!\n") && i == 2 || page.contains(".. _URL:") && i == 1 {
                    "the address is only part of the target"
                } else {
                    "the text of the link shows the old address"
                };
            assert!(
                matches!(&finding.verdict, Verdict::Uncertain(why) if why.contains(reason)),
                "{page}{}",
                report.render()
            );
        }
        for control in controls {
            assert!(matches!(control.verdict, Verdict::Fix { .. }), "{page}");
        }
        assert_eq!(
            report.render().contains("UNVERIFIED"),
            refused > 0,
            "{page}"
        );
    }
}

/// A component from another file may show headings that the page does not have
/// in its own text.
#[tokio::test]
async fn an_anchor_is_unverified_where_an_imported_component_may_bring_it() {
    let links = "## Set up\n\n[a](#missing)\n[b](#Set_up)\n";
    for (imports, shown) in [
        ("import Api from '@site/src/components/Api';", "<Api />"),
        ("import {One, Two as Api} from './parts';", "<Api/>"),
        (
            "import {\n  Api,\n} from './parts';",
            "<Api\n  id-of=\"x\"\n/>",
        ),
        (
            "import * as Lib from './lib';",
            "<Lib.Item data={[1, 2]} />",
        ),
        (
            "import Tabs from '@theme/Tabs';\nimport Api from './Api';",
            "<Tabs>\n<Api />\n</Tabs>",
        ),
    ] {
        for name in ["a.md", "a.mdx"] {
            let page = format!("{imports}\n\n{shown}\n\n{links}");
            let report = scan(&[(name, &page)]).await;
            assert_eq!(report.findings.len(), 2, "{page}{}", report.render());
            for finding in &report.findings {
                assert!(
                    matches!(&finding.verdict, Verdict::Unverified(why)
                        if why.contains("uses an imported component")),
                    "{name}: {page}{}",
                    report.render()
                );
            }
        }
    }
}

/// A file that `.gitignore` excludes is not in a fresh checkout, and a build may
/// make it.
#[tokio::test]
async fn a_missing_file_that_gitignore_excludes_is_unverified() {
    let page = "[a](../dist/out.js)\n[b](x.gen.md#a)\n[c](api/ref.md)\n[d](../dist/)\n\
                [e](missing.md)\n[f](keep.gen.md)\n[g](scratch.md)\n";
    let rules = [
        (".gitignore", "dist/\n*.gen.md\n!keep.gen.md\n"),
        ("docs/.gitignore", "api/\n"),
        // A rule for search tools, not for what is built.
        (".ignore", "scratch.md\n"),
        ("docs/a.md", page),
    ];
    let mut files = rules.to_vec();
    files.push((".git/HEAD", ""));
    let report = scan(&files).await;
    let text = report.render();
    for (line, unverified) in [true, true, true, true, false, false, false]
        .into_iter()
        .enumerate()
    {
        let finding = &report.findings[line];
        assert_eq!(finding.line, line + 1, "{text}");
        match &finding.verdict {
            Verdict::Unverified(why) => {
                assert!(unverified && why.contains(".gitignore excludes"), "{text}");
            }
            Verdict::Broken(_) => assert!(!unverified, "{text}"),
            _ => panic!("{text}"),
        }
    }
    // Without a repository, Git has no rules.
    let report = scan(&rules).await;
    assert_eq!(report.findings.len(), 7, "{}", report.render());
    assert!(
        report
            .findings
            .iter()
            .all(|f| matches!(f.verdict, Verdict::Broken(_))),
        "{}",
        report.render()
    );
}

#[tokio::test]
async fn an_ignore_file_over_2_mib_is_not_used_and_is_listed() {
    let rules = format!("dist/\n#{}\n", "x".repeat(2 * 1024 * 1024));
    let report = scan(&[
        (".git/HEAD", ""),
        (".gitignore", &rules),
        ("a.md", "[a](dist/out.js)\n"),
    ])
    .await;
    let text = report.render();
    assert!(
        matches!(report.findings[0].verdict, Verdict::Broken(_)),
        "{text}"
    );
    assert!(
        text.contains("SKIPPED .gitignore\n  larger than 2 MiB"),
        "{text}"
    );
}

#[tokio::test]
async fn an_import_that_brings_no_headings_hides_no_broken_anchor() {
    for before in [
        "import './style.css';",
        "import styles from './page.module.css';\n\n<div className={styles.x}>x</div>",
        "import Logo from './logo.svg';\n\n<Logo />",
        "import Tabs from '@theme/Tabs';\nimport TabItem from '@theme/TabItem';\n\n\
         <Tabs>\n<TabItem value=\"a\">A</TabItem>\n</Tabs>",
        "import {Card, Aside} from '@astrojs/starlight/components';\n\n<Card>x</Card>",
        "import Api from './Api';\n\nNot shown: `<Api />`.\n\n```jsx\n<Api />\n```",
        "import Api from './Api';\n\n<ApiList />",
        "```js\nimport Api from './Api';\n```\n\n<Api />",
    ] {
        for name in ["a.md", "a.mdx"] {
            let page = format!("{before}\n\n[a](#missing)\n");
            let (found, _) = outcome(name, &page).await;
            assert_eq!(found.len(), 1, "{name}: {page}{found:?}");
            assert!(found[0].starts_with("BROKEN "), "{name}: {page}{found:?}");
        }
    }
    let page = "import Api from './Api';\n\n{/* <Api /> */}\n\n[a](#missing)\n";
    let (found, _) = outcome("a.mdx", page).await;
    assert_eq!(found, ["BROKEN 5 #missing"]);
}

#[tokio::test]
async fn only_numbers_after_l_name_lines_of_a_file() {
    let page = "## L2 cache\n\n[a](#L2)\n[b](#L2-L8)\n[c](#L2-cache)\n[d](#L2-missing)\n\
                [e](#L2missing)\n[f](#L1-not-an-anchor)\n";
    // `#L2-cache` differs from the heading in case only, so it is not edited.
    let expected = [
        "UNCERTAIN 5 #L2-cache",
        "BROKEN 6 #L2-missing",
        "BROKEN 7 #L2missing",
        "BROKEN 8 #L1-not-an-anchor",
    ];
    assert_unedited("a.md", page, &expected).await;
}

#[tokio::test]
async fn an_anchor_keeps_its_emoji_selector_and_combining_accent() {
    let page = "## \u{26a0}\u{fe0f} Warning\n\n## Cafe\u{301} menu\n\n## Set up\n\n\
                [a](#%EF%B8%8F-warning)\n[b](#cafe%CC%81-menu)\n[c](#Set_up)\n";
    let report = scan(&[("a.md", page)]).await;
    assert_eq!(report.findings.len(), 1, "{}", report.render());
    let changes = fix::changes(&report);
    assert_eq!(changes[0].after, page.replace("#Set_up", "#set-up"));
}

/// A heading does not prove that an image loads, and nobody follows a definition
/// that no link uses.
#[tokio::test]
async fn an_anchor_repairs_links_but_no_image_or_unused_definition() {
    let page = "# Getting Started\n\n![image](#Getting_Started)\n\n[go](#Getting_Started)\n\n\
                [guide][used]\n\n[used]: #Getting_Started\n\n[unused]: #Getting_Started\n";
    let (found, _) = outcome("a.md", page).await;
    let expected = [
        "BROKEN 3 #Getting_Started",
        "FIX 5 #Getting_Started",
        "FIX 9 #Getting_Started",
    ];
    assert_eq!(found, expected);
    let report = scan(&[("a.md", page)]).await;
    let repaired = page
        .replace("[go](#Getting_Started)", "[go](#getting-started)")
        .replace("[used]: #Getting_Started", "[used]: #getting-started");
    assert_eq!(fix::changes(&report)[0].after, repaired);
}
