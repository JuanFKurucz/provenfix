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

/// The opening and the closing tag of elements that open an HTML block.
const AROUND: [(&str, &str); 3] = [
    ("<Note>", "</Note>"),
    ("<TabItem value=\"x\">", "</TabItem>"),
    ("<div>", "</div>"),
];

#[tokio::test]
async fn markdown_between_component_tags_is_read() {
    for (open, close) in AROUND {
        let source = format!("{open}\nSee [guide](./gone.md).\n{close}\n");
        for source in [source.clone(), source.replace('\n', "\r\n")] {
            assert_unedited("a.mdx", &source, &["BROKEN 2 ./gone.md"]).await;
            // Markdown has no components.
            assert_unedited("a.md", &source, &[]).await;
        }
        let page = format!("{open}\n## Setup\n{close}\n\n## Setup\n");
        let links = "[a](b.mdx#setup) [b](b.mdx#setup-1) [c](b.mdx#setup-2)\n";
        let report = scan(&[("a.mdx", links), ("b.mdx", &page)]).await;
        let found: Vec<_> = report.findings.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(found, ["b.mdx#setup-2"], "{page}");
    }
    for (source, line) in [
        ("<div\n  title=\"a\"\n  open>\n[x](gone.md)\n</div>", 4),
        ("<div>See [x](gone.md)</div>", 1),
        ("<div>\ntext <b>bold</b>\n- a [x](gone.md)\n</div>", 3),
        (
            "<div>\n| A | B |\n|---|---|\n| a<br/> | [x](gone.md) |\n</div>",
            4,
        ),
        // What is outside the blocks is certain.
        (
            "import { A } from \"a\"\n\n{/* a */}\n\nUse `{}`.\n\n```js\nf(`{\n```\n\n<div>\n[x](gone.md)\n</div>",
            12,
        ),
        ("<Tabs>\n  <Tab>\n  [x](gone.md)\n  </Tab>\n</Tabs>", 3),
        ("- <div>\n  [x](gone.md)\n  </div>", 2),
        ("<div>\n[x][r]\n\n</div>\n\n<div>\n[r]: gone.md\n</div>", 7),
    ] {
        let expected = format!("BROKEN {line} gone.md");
        assert_unedited("a.mdx", source, &[&expected]).await;
    }
}

#[tokio::test]
async fn attributes_of_component_tags_are_still_read() {
    for (open, close) in [
        ("<Card href=\"one.md\">", "</Card>"),
        ("<TabItem value=\"x\" href=\"one.md\">", "</TabItem>"),
        ("<div href=\"one.md\">", "</div>"),
    ] {
        let source = format!("{open}\n<img src=\"two.png\" />\n[x](three.md)\n{close}\n");
        let expected = ["BROKEN 1 one.md", "BROKEN 2 two.png", "BROKEN 3 three.md"];
        assert_unedited("a.mdx", &source, &expected).await;
    }
}

/// Forms in which more reading could take code for a link or a heading.
#[tokio::test]
async fn code_between_component_tags_is_not_read() {
    let mut samples = Vec::new();
    for name in ["pre", "code", "script", "style", "textarea", "Code", "Pre"] {
        samples.push(format!("<{name}>\nTEXT\n</{name}>"));
        samples.push(format!("<{name}>\na\n\n<p>\nTEXT\n</p>\n</{name}>"));
    }
    for sample in [
        "```md\nTEXT\n```",
        "~~~md\nTEXT\n~~~",
        "````md\n```\nTEXT\n```\n````",
        "```md\na\n\n<p>\nTEXT\n</p>\n```",
        "text\n    ```md\n    TEXT\n\n    a\n    ```",
        // Expressions.
        "{show(`\nTEXT\n`)}",
        "{open && (\n  <p>\nTEXT\n</p>\n)}",
        "{[x](gone.md)}",
        "{show('}', `\nTEXT\n`)}",
        // Attributes over several lines.
        "<p\n  title=\"\nTEXT\n\">a</p>",
        // A `>` at the start of a line may be the mark of a quote.
        "<p\n  label=\"\nTEXT\n\"\n>a</p>",
        "<p title={`\nTEXT\n`}>a</p>",
        "<p title={f('}', `\nTEXT\n`)}>a</p>",
        // Comments.
        "<!--\nTEXT\n-->",
        "{/*\nTEXT\n*/}",
        // Statements of a program.
        "export const a = `\nTEXT\n`",
        "import a from '[x](gone.md)'",
        // Indented code, which only some versions of MDX have.
        "    TEXT",
    ] {
        samples.push(sample.to_owned());
    }
    for (open, close) in AROUND {
        for sample in &samples {
            let page = |text: &str| format!("{open}\n{}\n{close}\n", sample.replace("TEXT", text));
            let source = page("[x](gone.md)");
            assert_unedited("a.mdx", &source, &[]).await;
            // A heading there may be one, unless it is in a comment or a string.
            if sample.contains("\nTEXT\n") {
                let source = page("## Setup");
                let known = sample.starts_with("{/*") || sample.contains("title=\"");
                let label = if known { "BROKEN" } else { "UNVERIFIED" };
                let line = source.lines().count() + 2;
                let source = format!("{source}\n[x](#setup)\n");
                assert_unedited("a.mdx", &source, &[&format!("{label} {line} #setup")]).await;
            }
        }
    }
    let quoted = "> <div\n> title=\"[x](gone.md)\"\n> >\n> a\n> </div>\n";
    assert_unedited("a.mdx", quoted, &[]).await;
    // What a paragraph opens can go on after an empty line.
    for (open, close) in [
        ("{show(`", "`)}"),
        ("{show('}', x,", ")}"),
        ("{open && (", ")}"),
        ("export const a = {\n  b: 1,", "}"),
        ("export const a = `", "`"),
        ("<Code text=\"", "\" />"),
        ("<code lang={\"a b\"}>", "</code>"),
    ] {
        let source = format!("{open}\n\n<div>\n[x](gone.md)\n</div>\n\n{close}\n");
        assert_unedited("a.mdx", &source, &[]).await;
    }
}

/// After the first block that is not certain, no other one is read.
#[tokio::test]
async fn headings_in_blocks_that_are_not_read_are_unverified() {
    let after = "\n\n<div>\n[x](gone.md)\n</div>";
    for (page, expected) in [
        (
            "<div>\n{a.b}\n## Setup\n</div>",
            ["UNVERIFIED #setup", "BROKEN #setup-1", "BROKEN #setup-2"],
        ),
        (
            "<div>\n```js\na\n```\n## Setup\n</div>\n\n## Setup",
            ["", "UNVERIFIED #setup-1", "BROKEN #setup-2"],
        ),
        (
            "> <div>\n> ## Setup\n> </div>",
            ["UNVERIFIED #setup", "BROKEN #setup-1", "BROKEN #setup-2"],
        ),
        // Four spaces make it code in some versions of MDX.
        (
            "<Tabs>\n  <Tab>\n    ## Setup\n  </Tab>\n</Tabs>",
            ["UNVERIFIED #setup", "BROKEN #setup-1", "BROKEN #setup-2"],
        ),
    ] {
        let tail = if page.starts_with("<Tabs>") {
            ""
        } else {
            after
        };
        let source = format!("{page}{tail}\n\n[a](#setup) [b](#setup-1) [c](#setup-2)\n");
        let line = source.lines().count();
        let expected = expected.iter().filter(|e| !e.is_empty());
        let expected: Vec<_> = expected
            .map(|e| e.replace(' ', &format!(" {line} ")))
            .collect();
        let expected: Vec<_> = expected.iter().map(String::as_str).collect();
        assert_unedited("a.mdx", &source, &expected).await;
    }
}

#[tokio::test]
async fn a_page_with_component_tags_gets_no_new_repair() {
    for (open, close) in AROUND {
        let source = format!("{HEADING}{open}\n{LINK}{close}\n");
        assert_unedited("a.mdx", &source, &["BROKEN 4 #Getting_Started"]).await;
        let target = format!("{open}\n{HEADING}{close}\n");
        let source = format!("{LINK}\n{target}");
        assert_unedited("a.mdx", &source, &["BROKEN 1 #Getting_Started"]).await;
        let report = scan(&[("a.md", "[x](b.mdx#Getting_Started)\n"), ("b.mdx", &target)]).await;
        assert!(report.has_problems(), "{}", report.render());
        assert!(fix::changes(&report).is_empty(), "{}", report.render());
    }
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
