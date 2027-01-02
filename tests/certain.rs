//! A repair is made only where nothing is unknown. Everything else is reported.

use provenfix::{Options, Report, Verdict, fix, run};
use std::fs;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn tree(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (name, content) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    dir
}

async fn check(files: &[(&str, &str)]) -> Report {
    run(tree(files).path(), Options::default()).await.unwrap()
}

fn labels(report: &Report) -> Vec<&'static str> {
    let label = |f: &provenfix::Finding| match f.verdict {
        Verdict::Fix { .. } => "FIX",
        Verdict::Broken(_) => "BROKEN",
        Verdict::Uncertain(_) => "UNCERTAIN",
        Verdict::Unverified(_) => "UNVERIFIED",
        _ => "OTHER",
    };
    report.findings.iter().map(label).collect()
}

const HEADING: &str = "\n\n## Set up\n";

/// The link is the same in every page, and so is the heading.
#[tokio::test]
async fn unknown_text_before_a_link_leaves_it_alone() {
    let mut edited = Vec::new();
    for before in [
        "/// code\n\n",
        "::: example\n\n",
        ":::\n\n",
        "!!! example\n\n    ",
        "??? note\n\n",
        "{% codeblock %}\n",
        "{{< code >}}\n\n",
        "{`\n\n",
        "1. {% highlight md %}\n   ",
        "<Example>\n\n",
        "<!-- toc -->\n\n",
        "%% comment\n\n",
        "$$\n\n",
        "+++ x\n\n",
        "=== \"Tab\"\n\n",
        "--8<-- \"x\"\n\n",
        "@include x\n\n",
        "import Steps from './Steps'\n\n",
        "export const x = `\n\n",
        "include-markdown \"x.md\"\n\n",
        "from './x.md'\n\n",
        "export const a = [\n\n",
        "{!part.md!}\n\n",
        "{% comment %}\n\n",
        "\ttext\n\n",
        "(other)=\n",
        "[[toc]]\n\n",
        "[!INCLUDE [y](https://a.example/)]\n\n",
        "> [!NOTE]\n> Text.\n\n",
        "```{include} x\n```\n\n",
        "``` {include} x\n```\n\n",
        "```eval_rst\n.. _x:\n```\n\n",
        "---\ntitle\n---\n\n",
        "+++\ntitle = 1\n+++\n\n",
        "{\"title\": 1}\n\n",
        "Costs $5, see ",
        "A \\\\ sign, see ",
        "An open ` sign, see ",
        // A line that may be the start of a sample.
        "BEGIN-SAMPLE\n\n",
        "[code]\n\n",
        "Text.\n\nSTART OF SAMPLE\n\n",
        // Readers may not see the page, or a footnote.
        "---\ntitle: a\ndraft: true\n---\n\n",
        "---\nPublished: \"false\"\n---\n\n",
        "[^1]: ",
        "[^1]: Text.\n\n    ",
    ] {
        for name in ["a.md", "a.mdx"] {
            // One link to its own page, and one to a page that is plain.
            for link in ["[x](#Set_up)", "[x](b.md#Set_up)"] {
                let page = format!("{before}{link} here.{HEADING}");
                let report = check(&[(name, &page), ("b.md", HEADING)]).await;
                if labels(&report).contains(&"FIX") {
                    edited.push((name, page));
                }
            }
        }
    }
    assert!(edited.is_empty(), "{edited:#?}");
}

#[tokio::test]
async fn a_rule_that_might_open_front_matter_keeps_the_finding() {
    for page in [
        "\n---\n\ndescription: '[x](b.md#Set_up)'\n---\n",
        "\u{feff}  \r\n\r\n---\r\n\r\ndescription: '[x](b.md#Set_up)'\r\n---\r\n",
        "---\n\n[x](b.md#Set_up)\n",
    ] {
        let report = check(&[("a.md", page), ("b.md", HEADING)]).await;
        assert_eq!(labels(&report), ["UNCERTAIN"], "{page:?}");
    }
}

#[tokio::test]
async fn only_clear_publication_settings_allow_repairs() {
    for (setting, expected) in [
        ("draft: !!bool true", "UNCERTAIN"),
        ("draft:\ttrue", "UNCERTAIN"),
        ("draft: false#suffix", "UNCERTAIN"),
        ("draft: false\u{a0}", "UNCERTAIN"),
        ("draft: false\n  continued", "UNCERTAIN"),
        ("draft: \"false'", "UNCERTAIN"),
        ("unlisted: *flag", "UNCERTAIN"),
        ("hidden:", "UNCERTAIN"),
        ("private: true # internal", "UNCERTAIN"),
        ("published: !!bool false", "UNCERTAIN"),
        ("draft: false\npublish:\tfalse", "UNCERTAIN"),
        ("draft: false # public\rhidden: true", "UNCERTAIN"),
        ("draft: \"false\"", "FIX"),
        ("draft:\tfalse\t# public", "FIX"),
        ("draft: false\n  # public\ntags:\n  - docs", "FIX"),
        ("'DRAFT'\t:\tFalse", "FIX"),
        ("unlisted: false\nhidden: 'false'\nprivate: false", "FIX"),
        ("\"Published\": true # public\npublish: true", "FIX"),
    ] {
        let page = format!("---\n{setting}\n---\n\n[x](b.md#Set_up)\n");
        let report = check(&[("a.md", &page), ("b.md", HEADING)]).await;
        assert_eq!(labels(&report), [expected], "{setting:?}");
    }
}

#[tokio::test]
async fn plain_pages_are_repaired() {
    let mut left = Vec::new();
    for before in [
        "",
        "\u{feff}",
        "# Tool\n\nSome text, with (signs) & \"more\".\n\n",
        "- one\n- ",
        "* one\n  1. two\n     ",
        "- [ ] ",
        "> Quote, ",
        ":warning: This is beta.\n\n",
        "---\n\"title\": a\n\nb: c\n---\n\n",
        "```sh\nx ${A} <b>\n```\n\n",
        "See:\n```rust,ignore\n{}\n```\n",
        "~~~\n{{ x }}\n~~~\n",
        "---\ntitle: a\ntags:\n  - b\n---\n\n",
        "Title\n=====\n\n",
        "***\n\n",
        "Run `x` and see ",
        "[![CI](https://a.example/b.svg)](https://a.example/)\n\n",
        "![shot](https://a.example/b.png)\n\n",
        "[![CI][badge]][ci]\n\n",
        "Imported from\nfrom here.\n\n",
        "- costs $5\n- ",
        "\u{1f680} Start: ",
        "Texto en espa\u{f1}ol, ",
        "---\ndraft: false\n---\n\n",
        "\u{4f7f}\u{7528}\u{65b9}\u{6cd5}\n\n",
        "[site](https://a.example/)\n\n",
        "First\n\n",
        "Example:\n\n",
        "# API\n\nTEXT IN\ntwo lines.\n\n",
        "[^1]: Text.\n\nMore, ",
    ] {
        for link in ["[x](#Set_up)", "[x](b.md#Set_up)", "[a\nb](#Set_up)"] {
            let page = format!("{before}{link} here.{HEADING}");
            let report = check(&[("a.md", &page), ("b.md", HEADING)]).await;
            if labels(&report) != ["FIX"] {
                left.push(format!("{page}\n{}", report.render()));
            }
        }
    }
    let page = format!("| a | b |\n|---|:-:|\n| c | [x](#Set_up) |{HEADING}");
    if labels(&check(&[("a.md", &page)]).await) != ["FIX"] {
        left.push(page);
    }
    let page = format!("[x][y]\n\n[y]: #Set_up \"Title\"{HEADING}");
    if labels(&check(&[("a.md", &page)]).await) != ["FIX"] {
        left.push(page);
    }
    // What comes after the paragraph does not change it.
    let after = "[x](b.md#Set_up)\n\n<details>\n\nx\n\n</details>\n";
    if labels(&check(&[("a.md", after), ("b.md", HEADING)]).await) != ["FIX"] {
        left.push(after.into());
    }
    assert!(left.is_empty(), "{}", left.join("\n----\n"));
}

#[tokio::test]
async fn a_link_that_readers_do_not_see_is_not_changed() {
    for page in [
        "[](#Set_up)",
        "[ ](#Set_up)",
        "See [][y]\n\n[y]: #Set_up",
        "Some text.[^1]\n\n[^1]: See [x][y].\n\n[y]: #Set_up",
    ] {
        let report = check(&[("a.md", &format!("{page}{HEADING}"))]).await;
        assert_eq!(labels(&report), ["UNCERTAIN"], "{page}");
    }
}

/// The anchor may be in a page that includes this one, or that this one includes.
#[tokio::test]
async fn a_page_that_may_be_joined_with_another_is_not_changed() {
    let link = format!("[x](#Set_up){HEADING}");
    for name in [
        "includes/a.md",
        "docs/_partials/a.md",
        "docs/_reusables/a.md",
        "Snippets/b/a.md",
    ] {
        let report = check(&[(name, &link)]).await;
        assert_eq!(labels(&report), ["UNVERIFIED"], "{name}");
        let other = format!("[x]({name}#Set_up)\n");
        let report = check(&[("b.md", &other), (name, HEADING)]).await;
        assert_eq!(labels(&report), ["UNCERTAIN"], "{name}");
    }
    let page = format!("[p](p.md ':type=markdown :include')\n\n{link}");
    let report = check(&[("a.md", &page), ("p.md", "x\n")]).await;
    assert_eq!(labels(&report), ["UNVERIFIED"]);
    let report = check(&[("docs/includes.md", &link)]).await;
    assert_eq!(labels(&report), ["FIX"]);
    let code = "Uses `std::include_str!` here.\n\n[x](#gone)\n";
    assert_eq!(labels(&check(&[("a.md", code)]).await), ["BROKEN"]);
}

/// The place is plain, but the anchor may not be the right one.
#[tokio::test]
async fn an_anchor_needs_one_plain_heading_in_a_plain_page() {
    let mut wrong = Vec::new();
    for (link, page) in [
        ("#Set-up", "## Set up\n"),
        ("#Set_up", "## Set up\n\n<a id=\"other\"></a>\n"),
        ("#Set_up", "## Set up\n\n{{ include }}\n"),
        ("#Set_up", "## Set up\n\nSee Set_up.\n"),
        ("#Set_up", "## Set up?\n"),
        ("#Set_up", "## Set  up\n"),
        ("#1_Set", "## 1 Set\n"),
        ("#caf\u{e9}_x", "## Caf\u{e9} x\n"),
        ("#Set_up", "## Set `up`\n"),
        ("#1-0-release", "## 1.0 Release\n"),
        ("#v1-0", "## v1.0\n"),
        // The number sign is part of the text.
        ("#Learn_C", "## Learn C#\n"),
        ("#Learn_C", "## Learn C# ##\n"),
        ("#Learn_C", "Learn C #\n---\n"),
    ] {
        let report = check(&[("a.md", &format!("[x](b.md{link})\n")), ("b.md", page)]).await;
        if labels(&report).contains(&"FIX") {
            wrong.push((link, page));
        }
    }
    // Here it only closes the heading.
    for page in ["## Set up ##\n", "## Set up #  \n"] {
        let report = check(&[("a.md", "[x](b.md#Set_up)\n"), ("b.md", page)]).await;
        if labels(&report) != ["FIX"] {
            wrong.push(("#Set_up", page));
        }
    }
    // A link that may start at another folder, and a part of other pages.
    for (link, name) in [("/b.md#Set_up", "b.md"), ("_b.md#Set_up", "_b.md")] {
        let files = [("a.md", format!("[x]({link})\n")), (name, HEADING.into())];
        let files = files.each_ref().map(|(n, t)| (*n, t.as_str()));
        let dir = tree(&files);
        fs::create_dir(dir.path().join(".git")).unwrap();
        let report = run(dir.path(), Options::default()).await.unwrap();
        if labels(&report) != ["UNCERTAIN"] {
            wrong.push((link, name));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    for (config, expected) in [
        ("theme: landscape\n", "UNCERTAIN"),
        ("remote_theme: a/b\n", "FIX"),
    ] {
        let page = format!("[x](#Set_up){HEADING}");
        let report = check(&[("_config.yml", config), ("a.md", &page)]).await;
        assert_eq!(labels(&report), [expected], "{config}");
    }
    let index = [("a.md", "[x](_index.md#Set_up)\n"), ("_index.md", HEADING)];
    assert_eq!(labels(&check(&index).await), ["FIX"]);
}

/// Sphinx finds `(set_up)=` in any page, so the link works.
#[tokio::test]
async fn sphinx_targets_may_be_in_another_page() {
    let page = format!("[x](#set_up){HEADING}");
    let files = [
        ("conf.py", "extensions = ['myst_parser']\n"),
        ("a.md", page.as_str()),
        ("b.md", "(set_up)=\n## Other\n"),
    ];
    assert_eq!(labels(&check(&files).await), ["UNCERTAIN"]);
}

/// A doubt takes away the repair, but never the line of the report.
#[tokio::test]
async fn a_refused_repair_is_reported_with_its_reason() {
    let page = format!("<br>\n\n[x](#Set_up) [y](#gone) [z](gone.md){HEADING}");
    let report = check(&[("a.md", &page)]).await;
    assert_eq!(labels(&report), ["UNCERTAIN", "BROKEN", "BROKEN"]);
    let Verdict::Uncertain(why) = &report.findings[0].verdict else {
        panic!("{:?}", report.findings[0]);
    };
    assert!(
        why.contains("#set-up may be right, but the page has"),
        "{why}"
    );
    assert!(fix::changes(&report).is_empty());
}

/// Upper case is right on a Hexo site, and Sphinx finds the targets of all
/// pages, so the link may work also when it is never edited.
#[tokio::test]
async fn a_link_that_may_work_is_not_called_broken() {
    for (config, content) in [
        ("_config.yml", "theme: landscape\n"),
        ("conf.py", "extensions = ['myst_parser']\n"),
    ] {
        let page = "<a href=#Set-Up>x</a>\n\n## Set Up\n";
        let report = check(&[(config, content), ("a.md", page)]).await;
        assert_eq!(labels(&report), ["UNCERTAIN"], "{config}");
    }
}

/// The path may start at another folder, also when it can mean two files.
#[tokio::test]
async fn a_path_from_the_root_to_two_files_is_not_called_broken() {
    let dir = tree(&[
        (".git/HEAD", ""),
        ("a.md", "[x](/guide#Set_up) [y](/guide#gone)\n"),
        ("guide.md", HEADING),
        ("guide.mdx", HEADING),
    ]);
    let report = run(dir.path(), Options::default()).await.unwrap();
    assert_eq!(labels(&report), ["UNVERIFIED", "BROKEN"]);
}

/// There is no edit to refuse here, so a missing anchor stays broken.
#[tokio::test]
async fn a_link_that_is_never_edited_stays_broken() {
    let escaped = format!("[x](#Set\\_up){HEADING}");
    let unquoted = format!("<a href=#Set_up>x</a>{HEADING}");
    for page in [&escaped, &unquoted] {
        let report = check(&[("a.md", page)]).await;
        assert_eq!(labels(&report), ["BROKEN"], "{page}");
    }
    // Two files can be the target, and the page is not plain in either.
    let page = "<br>\n\n## Set up\n";
    let files = [("a.md", "[x](b#Set_up)\n"), ("b.md", page), ("b.mdx", page)];
    let report = check(&files).await;
    assert_eq!(labels(&report), ["BROKEN"], "{}", report.render());
}

#[test]
fn a_check_never_hides_that_links_were_not_verified() {
    let provenfix = |dir: &TempDir, args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_provenfix"))
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let last = text.lines().next_back().unwrap_or_default().to_owned();
        (output.status.code(), text, last)
    };
    let page = format!("<br>\n\n[x](#Set_up) [y](api.html){HEADING}");
    let dir = tree(&[("a.md", &page)]);
    let (code, text, last) = provenfix(&dir, &["check"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("UNVERIFIED a.md:3"), "{text}");
    assert!(
        last.contains("2 unverified (1 uncertain repairs)"),
        "{last}"
    );
    assert!(last.contains("check --strict"), "{last}");
    let (code, text, last) = provenfix(&dir, &["check", "--strict"]);
    assert_eq!(code, Some(3), "{text}");
    assert!(last.contains("2 unverified"), "{last}");
    // Without any, the line has the same form.
    let dir = tree(&[("a.md", "# Fine\n")]);
    let (code, _, last) = provenfix(&dir, &["check"]);
    assert_eq!(code, Some(0));
    assert!(
        last.contains("0 unverified (0 uncertain repairs)"),
        "{last}"
    );
}

#[tokio::test]
async fn moved_web_addresses_are_changed_only_in_plain_text() {
    let server = MockServer::start().await;
    let base = server.uri();
    let to = format!("{base}/a/");
    Mock::given(wiremock::matchers::path("/a"))
        .respond_with(ResponseTemplate::new(301).insert_header("location", to.as_str()))
        .mount(&server)
        .await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let mut wrong = Vec::new();
    for (name, expected, page) in [
        ("a.md", "FIX", "See [x](URL) here.\n"),
        ("a.md", "FIX", "[x][y]\n\n[y]: URL\n"),
        ("a.md", "UNCERTAIN", "Text.\n\n[y]: URL\n"),
        ("a.md", "UNCERTAIN", "![x][y]\n\n[y]: URL\n"),
        (
            "a.rst",
            "UNCERTAIN",
            ".. default-role:: code\n\nRun `curl URL` here.\n",
        ),
        ("a.rst", "UNCERTAIN", "See `guide <\nURL\nbc\nd>`_.\n"),
        ("a.rst", "UNCERTAIN", "Run :code:`curl URL` now.\n"),
        ("a.rst", "UNCERTAIN", "Run `curl URL -o y`:code: now.\n"),
        ("a.rst", "UNCERTAIN", "Run `curl URL`:custom: now.\n"),
        ("a.rst", "UNCERTAIN", "Run `curl URL `x y` here.\n"),
        ("a.rst", "UNCERTAIN", "Run `a`b curl URL` here.\n"),
        (
            "a.rst",
            "FIX UNCERTAIN",
            "A stray ` near URL. Run `curl URL` here.\n",
        ),
        ("a.rst", "UNCERTAIN FIX", "Run `curl\nURL` or see URL.\n"),
        ("a.rst", "FIX", "Use `one`, see URL (`two`).\n"),
        ("a.rst", "FIX", "A stray `mark.\n\nSee URL here.\n"),
        ("a.rst", "FIX", "A literal \\`.\n\nSee URL here.\n"),
        ("a.rst", "FIX", "See `guide <URL>`__ here.\n"),
        // A name with two addresses breaks every link that uses it, so all its
        // links change, or none.
        (
            "a.rst",
            "UNCERTAIN UNCERTAIN",
            "See `guide <URL>`_ first.\n\n- `guide <URL>`_\n\nAgain `guide`_.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN UNCERTAIN",
            "- `guide <URL>`_\n\n.. _guide: URL\n\nAgain `guide`_.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN UNCERTAIN",
            "See `guide <URL>`_ first.\n\n.. _guide:\n   URL\n\nAgain `guide`_.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN UNCERTAIN",
            "See `guide <URL>`_ first.\n\n- .. _guide: URL\n\nAgain `guide`_.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN UNCERTAIN",
            "..  _guide: URL\n\n- `guide <URL>`_\n\nAgain `guide`_.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN UNCERTAIN",
            ".. _guide:\n   URL\n\n- `guide <URL>`_\n\nAgain `guide`_.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN UNCERTAIN",
            "\u{feff}.. _guide: URL\n\n- `guide <URL>`_\n\nAgain `guide`_.\n",
        ),
        (
            "a.rst",
            "FIX UNCERTAIN",
            "See x__.\n\n.. __: URL\n\n- `guide <URL>`_\n",
        ),
        // An address over two lines is not read as a link, but it has the name too.
        (
            "a.rst",
            "UNCERTAIN",
            "See `guide <URL>`_ first.\n\n.. _guide: BASE/\n   a\n\nAgain `guide`_.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `My guide <URL>`_ first.\n\n..  _`my  Guide`:\n   BASE/\n   a\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `guide <URL>`_ first.\n\nThen `guide\n<BASE/\na>`_ again.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `guide <URL>`_ first.\n\nThen see:`guide <BASE/\na>`_ again.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `part: one <URL>`_ first.\n\n.. _`part: one`: BASE/\n   a\n",
        ),
        // The place of the name is seen, but the name cannot be read with certainty.
        (
            "a.rst",
            "UNCERTAIN",
            "See `list <t> <URL>`_ first.\n\nThen `list <t> <BASE/\na>`_ again.\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `part: one <URL>`_ first.\n\n.. _part\\: one: BASE/\n   a\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `my guide <URL>`_ first.\n\n.. _my \\guide: BASE/\n   a\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `my guide <URL>`_ first.\n\n+------+---+\n| `my  | x |\n| guide <BASE/ | |\n| a>`_ |   |\n+------+---+\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `guide : x <URL>`_ first.\n\n.. _guide : x: BASE/\n   a\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `my guide <URL>`_ first.\n\n======  =\n`my     x\nguide   y\n<BASE/  z\na>`_    w\n======  =\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            "See `my guide <URL>`_ first.\n\n===  ======\nx    `my\n`y`  guide <BASE/\nz    a>`_\n===  ======\n",
        ),
        (
            "a.rst",
            "FIX",
            "See `my guide <URL>`_ first.\n\n===  =====\nx    `b <BASE/b>`_\n===  =====\n",
        ),
        ("a.rst", "FIX", "See `part: one <URL>`_ here.\n"),
        // A link without text shows its address, and is one place for a name.
        ("a.rst", "UNCERTAIN", "See `<URL>`_ here.\n"),
        ("a.rst", "FIX", "See `<BASE/b>`_ and `guide <URL>`_ here.\n"),
        (
            "a.rst",
            "FIX",
            "See `guide <URL>`_ here.\n\nSee :ref:`guide <x>`.\n\n.. _other: BASE/\n   a\n",
        ),
        (
            "a.rst",
            "FIX FIX",
            "See `guide <URL>`_ first.\n\nThen `guide <URL>`_.\n",
        ),
        (
            "a.rst",
            "FIX UNCERTAIN",
            "See `guide <URL>`__ first.\n\n- `guide <URL>`__\n",
        ),
        ("a.rst", "FIX UNCERTAIN", "See URL first.\n\n- URL\n"),
        ("a.rst", "UNCERTAIN", "Use foo`bar and (`curl URL`) now.\n"),
        ("a.rst", "UNCERTAIN", "Run `curl <URL>` here.\n"),
        ("a.rst", "UNCERTAIN", "Run `curl <URL>`_suffix here.\n"),
        // The definition is not used by a link that readers see.
        (
            "a.md",
            "UNCERTAIN",
            "[y]: URL\n\nText.\n\n<!-- [x][y] -->\n",
        ),
        ("a.md", "UNCERTAIN", "[y]: URL\n\nWrite `[x][y]` here.\n"),
        ("a.md", "UNCERTAIN", "[y]: URL\n\n![see [x][y]](a.md)\n"),
        ("a.md", "UNVERIFIED", "![see [x](URL)](a.md)\n"),
        ("a.md", "FIX", "[y]: URL\n\n![see](a.md) and [x][y].\n"),
        (
            "a.md",
            "UNCERTAIN",
            "[y]: URL\n\nWrite ``a ` [x][y]`` here.\n",
        ),
        ("a.md", "UNCERTAIN", "[y]: URL\n\nWrite `a\n[x][y]` here.\n"),
        (
            "a.md",
            "UNCERTAIN",
            "[y]: URL\n\nWrite ``a\n[x][y]\nb`` here.\n",
        ),
        ("a.md", "UNCERTAIN", "[y]: URL\n\n    [x][y]\n"),
        (
            "a.md",
            "UNCERTAIN",
            "[y]: URL\n\nSee [y](mailto:x@a.example).\n",
        ),
        ("a.md", "UNCERTAIN", "[y]: URL\n[z]: /\n\nSee [y][z].\n"),
        ("a.md", "UNCERTAIN", "[y]: URL\n\n>     [x][y]\n"),
        // Below text, a line like a definition is text.
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\nMore text\n[y]: URL\n\n[y]: mailto:a\n",
        ),
        (
            "a.md",
            "FIX",
            "See [x][y].\n\n# Links\n[z]: mailto:a \"A title\"\n[y]: URL\n",
        ),
        ("a.md", "FIX", "See [x][y].\n\nLinks\n=====\n[y]: URL\n"),
        ("a.md", "FIX", "See [x][y].\n\nText.\n\n---\n[y]: URL\n"),
        ("a.md", "FIX", "See [x][y].\n\nText.\n\n***\n[y]: URL\n"),
        ("a.md", "FIX", "See [x][y].\n\nLinks\n---  \n[y]: URL\n"),
        ("a.md", "FIX", "See [x][y].\n\nLinks\n--\n[y]: URL\n"),
        ("a.md", "FIX", "See [x][y].\n\nText.\n\n* * *\n[y]: URL\n"),
        (
            "a.md",
            "FIX",
            "See [x][y].\n\nFirst\nSecond\n---\n[y]: URL\n",
        ),
        // Of two definitions with one name only the first counts.
        ("a.md", "FIX", "See [x][y].\n\n[y]: URL\n\n[y]: mailto:a\n"),
        ("a.md", "", "See [x][y].\n\n[y]: mailto:a\n\n[y]: URL\n"),
        // A definition has a name, so the line above is text.
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n[]: /\n[y]: URL\n\n[y]: mailto:a\n",
        ),
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n***\n===\n[y]: URL\n\n[y]: mailto:a\n",
        ),
        // GitHub needs a space after an empty task, so this is text.
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n- [ ]\n[y]: URL\n\n[y]: mailto:a\n",
        ),
        // With no text above it, `---` is text on GitHub.
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n[z]: mailto:a\n---\n[y]: URL\n\n[y]: mailto:a\n",
        ),
        // The lines above a table are text on GitHub.
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n[y]: URL\n| a | b |\n|---|---|\n\n[y]: mailto:a\n",
        ),
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n[y]: URL\n:--\n\n[y]: mailto:a\n",
        ),
        ("a.md", "UNCERTAIN", "Head\n:--\n[x\ny](URL)\n"),
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n[a\nb]: mailto:a\n---\n[y]: URL\n\n[y]: mailto:a\n",
        ),
        // The line above is text, because an address has no spaces.
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n[z]: some words \"here\"\n[y]: URL\n\n[y]: mailto:a\n",
        ),
        // Without a text above it, `===` is text.
        (
            "a.md",
            "UNCERTAIN",
            "See [x][y].\n\n===\n[y]: URL\n\n[y]: mailto:a\n",
        ),
        // Without a `|` at the ends, each line is a row too.
        ("a.md", "UNCERTAIN", "a | b\n--|--\n[x\ny](URL) | d\n"),
        (
            "a.md",
            "UNCERTAIN",
            "a | b\n--|--\nc | [x](URL\n\"title\") | d\n",
        ),
        ("a.md", "FIX", "a | b\n--|--\nc | [x](URL)\n"),
        ("a.md", "UNCERTAIN", "> See [x][y].\n>\n> [y]: URL\n"),
        ("a.md", "UNCERTAIN", "[y]: URL\n\nCosts $5, see [x][y].\n"),
        ("a.md", "FIX", "[y]: URL\n\nRun `x`, see [x][y].\n"),
        ("a.md", "FIX", "[y  Z]: URL\n\n- See [Y z][].\n"),
        ("a.md", "UNCERTAIN", "<br>\n\nSee [x](URL) here.\n"),
        ("a.md", "UNCERTAIN", "See URL here.\n"),
        ("a.md", "UNCERTAIN", "See <URL> here.\n"),
        ("a.md", "UNCERTAIN", "![x](URL)\n"),
        ("a.mdx", "UNCERTAIN", "export const x = {\n\n[x](URL)\n"),
        (
            "a.mdx",
            "UNVERIFIED",
            "```a```\n\nexport const a = \"[x](URL)\"\n",
        ),
        ("a.rst", "FIX", "See URL here.\n"),
        ("a.rst", "FIX", "See `x <URL>`_ here.\n"),
        ("a.rst", "FIX", ".. _x: URL\n"),
        ("a.rst", "UNCERTAIN", ".. plot::\n\n   get(\"URL\")\n"),
        ("a.rst", "UNCERTAIN", "..  plot:: x\n\n    get(\"URL\")\n"),
        (
            "a.rst",
            "UNCERTAIN",
            "a. .. plot:: x\n\n      get(\"URL\")\n",
        ),
        ("a.rst", "UNCERTAIN", "* Item\n\n\tSee URL here.\n"),
        (
            "a.rst",
            "UNCERTAIN",
            "\u{2022} .. plot:: x\n\n     get(\"URL\")\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            ".. note:: .. plot:: x\n\n      get(\"URL\")\n",
        ),
        ("a.rst", "UNCERTAIN", "{% raw %} See URL here.\n"),
        ("a.rst", "", "a. .. note:: Run::\n\n         curl URL\n"),
        (
            "a.rst",
            "UNCERTAIN",
            "--plot  .. plot:: x\n\n           get(\"URL\")\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            ".. [1] .. plot:: x\n\n         get(\"URL\")\n",
        ),
        (
            "a.rst",
            "UNCERTAIN",
            ".. |x|  plot:: x\n\n   get(\"URL\")\n",
        ),
        ("a.rst", "", "Run::\n\n`get` URL\n"),
    ] {
        let page = page
            .replace("URL", &format!("{base}/a"))
            .replace("BASE", &base);
        let options = Options {
            allow_loopback_for_tests: true,
            backoff: Duration::from_millis(1),
            host_interval: Duration::ZERO,
            ..Options::default()
        };
        let dir = tree(&[(name, &page)]);
        let report = run(dir.path(), options).await.unwrap();
        if labels(&report).join(" ") != expected {
            wrong.push(format!("{expected}: {page}{}", report.render()));
        }
        let quoted = page.starts_with("> See [x][y]");
        if quoted && !report.render().contains("not at the start of its line") {
            wrong.push(report.render());
        }
    }
    // Many links on one line are an ordinary list.
    let dir = tree(&[(
        "a.md",
        &format!("{}\n", format!("[a]({base}/a) ").repeat(40)),
    )]);
    let options = Options {
        allow_loopback_for_tests: true,
        host_interval: Duration::ZERO,
        ..Options::default()
    };
    let report = run(dir.path(), options).await.unwrap();
    assert_eq!(labels(&report), ["FIX"; 40]);
    assert!(wrong.is_empty(), "{}", wrong.join("\n----\n"));
}

/// The first line of each address moved, but the address goes on below it. The
/// last page has a whole address, so the repair does run.
#[tokio::test]
async fn half_an_address_is_never_written() {
    let server = MockServer::start().await;
    let half = format!("{}/a", server.uri());
    Mock::given(wiremock::matchers::path("/a"))
        .respond_with(ResponseTemplate::new(301).insert_header("location", format!("{half}/")))
        .mount(&server)
        .await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let pages: Vec<_> = [
        ".. _x: URL\n   :8080/path:\n",
        ".. _x: URL\n   /d\n",
        ".. _x:\n   URL\n   /d\n",
        ".. _x:\n   /go?to=\n   URL\n",
        "__ URL\n   /d\n",
        "a. __ URL\n      /d\n",
        "a. __\n   URL\n   /d\n",
        ".. image:: URL\n   /d.png\n",
        ".. image :: URL\n   /d.png\n",
        ".. |x|  image :: URL\n   /d.png\n",
        ".. |x|\n   image:: URL\n   /d.png\n",
        ".. figure::\n   URL\n   /d.png\n",
        ".. subfigure::\n   URL\n   /d.png\n",
        "\u{2022} .. image:: URL\n     /d.png\n",
        ".. image:: x.png\n   :target: URL\n      /d\n",
        ".. image:: x.png\n   :target:\n      URL\n      /d\n",
        ".. _x: URL\n",
    ]
    .iter()
    .enumerate()
    .map(|(n, page)| (format!("{n}.rst"), page.replace("URL", &half)))
    .collect();
    let files: Vec<_> = pages.iter().map(|(n, p)| (&**n, &**p)).collect();
    let dir = tree(&files);
    let options = Options {
        allow_loopback_for_tests: true,
        backoff: Duration::from_millis(1),
        host_interval: Duration::ZERO,
        ..Options::default()
    };
    let report = run(dir.path(), options).await.unwrap();
    fix::write(dir.path(), &fix::changes(&report)).unwrap();
    let read = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
    let ((whole, page), halves) = pages.split_last().unwrap();
    assert_eq!(read(whole), page.replace(&half, &format!("{half}/")));
    for (name, page) in halves {
        assert_eq!(&read(name), page, "{}", report.render());
    }
}

/// A page is read once for all of its repairs.
#[tokio::test]
async fn many_repairs_are_judged_in_linear_time() {
    let links = "[x](#Set_up) ".repeat(20_000);
    let lines = "[x](#Set_up)\n\n".repeat(20_000);
    let brackets = "[".repeat(200_000);
    for page in [links, lines, brackets] {
        let page = format!("{page}{HEADING}");
        let start = std::time::Instant::now();
        check(&[("a.md", &page)]).await;
        assert!(start.elapsed() < Duration::from_secs(30));
    }
}
