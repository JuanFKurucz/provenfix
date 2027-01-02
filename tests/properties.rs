//! Property tests for the parsers and the pure security predicates.

use proptest::prelude::*;
use provenfix::anchors::Anchors;
use provenfix::extract::{Link, markdown, mdx, rst};
use provenfix::fix::apply;
use provenfix::net::is_public;
use provenfix::prove::is_safe_url;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Documents assembled from syntax fragments, plus raw noise.
fn document() -> impl Strategy<Value = String> {
    let token = prop_oneof![
        Just("[".to_owned()),
        Just("]".to_owned()),
        Just("(".to_owned()),
        Just(")".to_owned()),
        Just("<".to_owned()),
        Just(">".to_owned()),
        Just("`".to_owned()),
        Just("``".to_owned()),
        Just("```\n".to_owned()),
        Just("]: ".to_owned()),
        Just("](".to_owned()),
        Just("# ".to_owned()),
        Just("::\n\n   ".to_owned()),
        Just("<!--".to_owned()),
        Just("-->".to_owned()),
        Just("{/*".to_owned()),
        Just("*/}".to_owned()),
        Just("<title>".to_owned()),
        Just("</title>".to_owned()),
        Just("<div>\n".to_owned()),
        Just("</div>".to_owned()),
        Just("{".to_owned()),
        Just("<a href=".to_owned()),
        Just("&#95;".to_owned()),
        Just("<a href=\"".to_owned()),
        Just("\"".to_owned()),
        Just("'".to_owned()),
        Just("http://".to_owned()),
        Just("https://a.test/p_q(1)".to_owned()),
        Just("\u{feff}".to_owned()),
        Just("é".to_owned()),
        Just("&amp;".to_owned()),
        Just("\\".to_owned()),
        Just("\r\n".to_owned()),
        Just("\n".to_owned()),
        Just("> ".to_owned()),
        Just("|".to_owned()),
        Just(" ".to_owned()),
        "\\PC{0,6}",
    ];
    prop::collection::vec(token, 0..60).prop_map(|t| t.concat())
}

fn assert_positions(source: &str, links: &[Link]) -> Result<(), TestCaseError> {
    let mut end = 0;
    for link in links {
        prop_assert!(link.range.start >= end, "overlap in {source:?}");
        let found = source.get(link.range.clone());
        prop_assert!(found.is_some(), "bad range in {source:?}");
        if link.editable {
            prop_assert_eq!(found, Some(link.url.as_str()));
        }
        end = link.range.end;
    }
    Ok(())
}

fn rewrite_link(source: &str) -> Option<String> {
    markdown(source)
        .into_iter()
        .find(|l| l.editable && l.url == "http://a.test/x")
        .map(|link| apply(source, &[(link.range, "https://b.test/y")]))
}

#[test]
fn rewrites_a_plain_link_between_paragraphs() {
    assert_eq!(
        rewrite_link("A\r\n\r\nhttp://a.test/x\r\n\r\nB").as_deref(),
        Some("A\r\n\r\nhttps://b.test/y\r\n\r\nB")
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4000,
        max_global_rejects: 100_000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn markdown_positions_are_exact(source in document()) {
        assert_positions(&source, &markdown(&source))?;
        Anchors::of(&source);
        assert_positions(&source, &mdx(&source))?;
        Anchors::of_mdx(&source);
    }

    #[test]
    fn rst_positions_are_exact(source in document()) {
        assert_positions(&source, &rst(&source))?;
    }

    #[test]
    fn arbitrary_text_does_not_panic(source in any::<String>()) {
        assert_positions(&source, &markdown(&source))?;
        assert_positions(&source, &mdx(&source))?;
        assert_positions(&source, &rst(&source))?;
        Anchors::of(&source).candidate(&source);
        Anchors::of_mdx(&source).candidate(&source);
    }

    /// Whatever passes the filter reads back as the same single link, so a
    /// hostile redirect target cannot add structure to a document.
    #[test]
    fn safe_urls_survive_a_round_trip(
        tail in "[a-zA-Z0-9._~:/?#@!$&()*+,;=%-]{0,30}"
    ) {
        let url = format!("https://a.test/{tail}");
        prop_assume!(is_safe_url(&url));
        for source in [format!("[a]({url})"), format!("[a]: {url}\n"), format!("<{url}>")] {
            let links = markdown(&source);
            prop_assert_eq!(links.len(), 1, "{:?} {:?}", &source, &links);
            prop_assert!(links[0].editable, "{:?} {:?}", &source, &links);
            prop_assert_eq!(&links[0].url, &url);
        }
    }

    #[test]
    fn unsafe_characters_are_refused(
        head in "[a-z]{0,5}",
        bad in "[ \"'<>`\\\\\\[\\]{}|^\r\n\t]",
    ) {
        let url = format!("https://a.test/{head}{bad}x");
        prop_assert!(!is_safe_url(&url));
    }

    #[test]
    fn rewriting_changes_only_the_link(
        before in "[^h]{0,40}",
        after in "[^h]{0,40}",
    ) {
        let source = format!("{before}\r\n\r\nhttp://a.test/x\r\n\r\n{after}");
        if let Some(out) = rewrite_link(&source) {
            let expected = format!("{before}\r\n\r\nhttps://b.test/y\r\n\r\n{after}");
            prop_assert_eq!(out, expected);
        }
    }

    /// Fake `href` attributes written inside another attribute's value never
    /// become a replaced range; only the real attribute does.
    #[test]
    fn fake_attributes_in_values_are_never_ranges(
        sep in "[ \t]{1,2}",
        quote in prop::sample::select(vec!['"', '\'']),
        attr in prop::sample::select(vec!["title", "alt", "data-x"]),
        fake in "https://fake[.]test/[a-z]{0,6}",
    ) {
        let inner = if quote == '"' { '\'' } else { '"' };
        let source = format!(
            "<a {attr}={quote}x{sep}href={inner}{fake}{inner}{quote} href=\"https://real.test/\">t</a>"
        );
        let links = markdown(&source);
        prop_assert_eq!(links.len(), 1, "{:?} {:?}", &source, &links);
        prop_assert_eq!(&links[0].url, "https://real.test/");
        prop_assert!(!source[links[0].range.clone()].contains("fake"));
    }

    /// A `](url)` written inside a Markdown title is never the destination.
    #[test]
    fn markdown_titles_are_never_ranges(
        pad in "[a-z ]{0,6}",
        url in "https://a[.]test/[a-z]{0,6}",
        close in prop::sample::select(vec!["]", "] ", "\\]"]),
    ) {
        for source in [
            format!("[a]({url} \"{pad}{close}({url}\")"),
            format!("[a]({url} '{pad}{close}({url}')"),
            format!("[a]({url} ({pad}{close}{url}))"),
            format!("[a](<{url}> \"{pad}{close}({url}\")"),
        ] {
            let links = markdown(&source);
            prop_assert_eq!(links.len(), 1, "{:?}", &source);
            prop_assert!(links[0].editable, "{:?}", &source);
            prop_assert_eq!(links[0].range.start, source.find(&url).unwrap(), "{:?}", &source);
        }
    }

    #[test]
    fn private_ipv4_is_never_public(a in any::<u8>(), b in any::<u8>(), c in any::<u8>()) {
        for ip in [
            Ipv4Addr::new(10, a, b, c),
            Ipv4Addr::new(127, a, b, c),
            Ipv4Addr::new(192, 168, a, b),
            Ipv4Addr::new(169, 254, a, b),
            Ipv4Addr::new(172, 16 + a % 16, b, c),
            Ipv4Addr::new(100, 64 + a % 64, b, c),
        ] {
            prop_assert!(!is_public(IpAddr::V4(ip)), "{ip}");
            prop_assert!(!is_public(IpAddr::V6(ip.to_ipv6_mapped())), "mapped {ip}");
        }
    }

    #[test]
    fn local_ipv6_is_never_public(x in any::<u16>(), y in any::<u16>()) {
        for ip in [
            Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, x, y),
            Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, x, y),
            Ipv6Addr::new(0x2002, 0x0a00, x, 0, 0, 0, 0, y),
            Ipv6Addr::new(0x2001, 0, x, 0, 0, 0, 0, y),
            Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, x, y),
        ] {
            prop_assert!(!is_public(IpAddr::V6(ip)), "{ip}");
        }
    }
}

#[test]
fn addresses() {
    for ip in [
        "0.0.0.0",
        "168.63.129.16",
        "100.100.100.200",
        "224.0.0.1",
        "::",
        "::1",
    ] {
        assert!(!is_public(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["1.1.1.1", "140.82.112.3", "2606:4700:4700::1111"] {
        assert!(is_public(ip.parse().unwrap()), "{ip}");
    }
}

fn editable(links: Vec<Link>) -> Vec<String> {
    links
        .into_iter()
        .filter(|l| l.editable)
        .map(|l| l.url)
        .collect()
}

#[test]
fn markdown_forms() {
    let source = "\u{feff}---\nurl: https://meta.test/\n---\n\
        [a](https://a.test/ \"t\") ![i](img.png) <https://b.test/>\n\
        [c][r] https://c.test/x_(y)_z. (see https://d.test/).\n\
        `https://code.test/` <a href=\"https://e.test/\">e</a>\n\n\
        ```\n[no](https://no.test/)\n```\n\n\
        <!-- <a href=\"https://comment.test/\"> -->\n\n\
        https://f.test/<id> https://g.test/{id}\n\n\
        [r]: <https://r.test/>\n";
    assert_eq!(
        editable(markdown(source)),
        [
            "https://a.test/",
            "img.png",
            "https://b.test/",
            "https://c.test/x_(y)_z",
            "https://d.test/",
            "https://e.test/",
            "https://r.test/",
        ]
    );
    // Escaped destinations are found but never rewritten.
    let escaped = markdown("[a](https://a.test/x\\_y)");
    assert_eq!(escaped.len(), 1);
    assert!(!escaped[0].editable);
}

#[test]
fn written_destinations_are_separate_from_decoded_urls() {
    let raw = "https://a.test/p(a)?x=1&amp;y=2";
    for source in [
        format!("[doc]({raw} \"see ]({raw})\")"),
        format!("![alt](<{raw}>)"),
        format!("[doc][ref]\n\n[ref]: {raw} \"title\"\n"),
        format!("<a href='{raw}'>link</a>"),
    ] {
        let links = markdown(&source);
        assert_eq!(links.len(), 1, "{source}");
        assert_eq!(&source[links[0].range.clone()], raw);
        assert_eq!(links[0].url, "https://a.test/p(a)?x=1&y=2");
        assert!(!links[0].editable);
    }
}

#[test]
fn html_link_attributes_ignore_quoted_attribute_contents() {
    for source in [
        r#"Café <a title="example href='fake.md'" href="real.md">link</a>"#,
        r#"<div><a href='real.md' title='example > href="fake.md"'>link</a></div>"#,
    ] {
        let start = source.find("real.md").unwrap();
        assert_eq!(
            markdown(source),
            [Link {
                range: start..start + "real.md".len(),
                url: "real.md".to_owned(),
                bare: false,
                editable: true,
                unseen: false,
            }],
            "{source}"
        );
    }
}

#[test]
fn rst_forms() {
    let source = "`a <https://a.test/>`_ and https://b.test/.\n\n\
        .. _n: https://c.test/\n\n\
        .. note::\n\n   https://d.test/\n\n\
        Example::\n\n   https://no.test/\n\n\
        .. code-block:: sh\n\n   curl https://no2.test/\n\n\
        ``https://no3.test/``\n";
    assert_eq!(
        editable(rst(source)),
        [
            "https://a.test/",
            "https://b.test/",
            "https://c.test/",
            "https://d.test/",
        ]
    );
}

/// The addresses found, with a `!` before those that are never edited.
fn marked(links: Vec<Link>) -> Vec<String> {
    let mark = |l: Link| match (l.unseen, l.editable) {
        (true, editable) => format!("{}{}", if editable { "wrong " } else { "unseen " }, l.url),
        (_, false) => format!("!{}", l.url),
        _ => l.url,
    };
    links.into_iter().map(mark).collect()
}

#[test]
fn rst_addresses_are_whole() {
    for (source, expected) in [
        (".. _n: https://a.test/x_\n", &["https://a.test/x_"][..]),
        (".. _n:\n   https://a.test/x_\n", &["https://a.test/x_"]),
        ("__ https://a.test/x_\n", &["https://a.test/x_"]),
        (
            ".. image:: https://a.test/x_\n   :alt: x\n",
            &["https://a.test/x_"],
        ),
        (".. |i| image:: https://a.test/x_\n", &["https://a.test/x_"]),
        ("   :target: https://a.test/x_\n", &["https://a.test/x_"]),
        // The next line of a sentence is no part of the address.
        (
            "- See https://a.test/x\n  for more\n",
            &["https://a.test/x"],
        ),
        // An address does not go on after an empty line.
        (
            "..  _x:\n   >>> f()\n\nSee: https://a.test/x.\n",
            &["https://a.test/x"],
        ),
        ("`n <https://a.test/x_>`_\n", &["https://a.test/x_"]),
        (".. note:: See https://a.test/x.\n", &["https://a.test/x"]),
        ("See https://a.test/x_ now\n", &["https://a.test/x_"]),
        // Wrapped addresses.
        ("`n <https://a.test/long-\nname>`_\n", &[]),
        (".. _n: https://a.test/long-\n   name\n", &[]),
        (".. _n:\n   https://a.test/long-\n   name\n", &[]),
        // A label is not a target with an address.
        (".. _n:\n\nSee https://a.test/x.\n", &["https://a.test/x"]),
        // Code and data.
        (
            ">>> r.url\n'https://a.test/x'\n\nhttps://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            ".. testcode::\n\n   get(\"https://a.test/x\")\n\nhttps://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            "Run ``curl\nhttps://a.test/x`` or https://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            "A lone `` here\n\nhttps://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            ".. raw:: html\n\n   <svg xmlns=\"http://a.test/ns\"><a href=\"https://a.test/x\">x</a>\n\nhttps://a.test/y\n",
            &["!https://a.test/x", "https://a.test/y"],
        ),
        // Tables.
        (
            "+------------------+-----+\n| https://a.test/x | one |\n+------------------+-----+\n\nhttps://a.test/y\n",
            &["!https://a.test/x", "https://a.test/y"],
        ),
        (
            "================  ===\nAddress           No.\n================  ===\nhttps://a.test/x  one\n\nhttps://a.test/z  two\n================  ===\n\nhttps://a.test/y\n",
            &["!https://a.test/x", "!https://a.test/z", "https://a.test/y"],
        ),
        (
            "================  ===\nhttps://a.test/x  one\n================  ===\n\nhttps://a.test/y\n",
            &["!https://a.test/x", "https://a.test/y"],
        ),
        // Marks that do not pair keep code and text apart.
        (
            "Use ``foo` to\nrun ``curl https://a.test/x`` or https://a.test/y``\n",
            &["https://a.test/y"],
        ),
        (
            "A lone `` here\nrun ``curl https://a.test/x`` or https://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            "- Use ``foo\n- run ``curl https://a.test/x`` or https://a.test/y\n",
            &["https://a.test/y"],
        ),
        ("See https://a.test/v/``id``/x\n", &[]),
        ("See https://a.test/v/``id``/https://b.test/x\n", &[]),
        // The rest of the address is below.
        ("`n <\nhttps://a.test/long-\nname>`_\n", &[]),
        (".. image::\n   https://a.test/long-\n   x.png\n", &[]),
        ("- .. image:: https://a.test/long-\n     x.png\n", &[]),
        (
            "- .. image:: https://a.test/x\n\n  https://a.test/y\n",
            &["https://a.test/x", "https://a.test/y"],
        ),
        (
            "1. .. code-block:: sh\n\n      curl https://a.test/x\n\n   https://a.test/y\n",
            &["https://a.test/y"],
        ),
        ("#. .. code-tab:: sh\n\n      curl https://a.test/x\n", &[]),
        // The tail of a wrapped address may be an address itself.
        (".. _n: https://a.test/2020/\n   https://b.test/\n", &[]),
        (".. _n:\n   https://a.test/2020/\n   https://b.test/\n", &[]),
        ("`n <https://a.test/2020/\nhttps://b.test/>`_\n", &[]),
        ("`n <https://a.test/long- \nname>`_\n", &[]),
        // The final `_` belongs to the address.
        ("See https://a.test/x_.\n", &["https://a.test/x_"]),
        (".. image::\n   https://a.test/x_\n", &["https://a.test/x_"]),
        // More code.
        (
            ".. Code-Block:: sh\n\n   curl https://a.test/x\n\nhttps://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            "- .. code-block:: sh\n\n     curl https://a.test/x\n\n  https://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            "Example::\n\n> https://a.test/x\n> more\n\nhttps://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            "Example::\n\n  code\n\n* https://a.test/y\n",
            &["https://a.test/y"],
        ),
        (
            "==  ==\n.. image:: https://a.test/x\n==  ==\n",
            &["!https://a.test/x"],
        ),
        // A title.
        (
            "See https://a.test/x\n==================\n",
            &["!https://a.test/x"],
        ),
    ] {
        assert_eq!(marked(rst(source)), expected, "{source}");
    }
}

#[test]
fn plain_addresses_are_whole() {
    for (source, expected) in [
        ("See https://a.test/Murphy's_law now\n", &[][..]),
        ("See https://a.test/A|B now\n", &[]),
        ("See https://a.test/a\\_b now\n", &[]),
        ("|a|\n|-|\n|https://a.test/x\\|y|\n", &[]),
        ("See https://a.test/pkg/__init__.py now\n", &[]),
        ("See https://a.test/_static_/x now\n", &[]),
        ("See https://a.test/~~a~~/x now\n", &[]),
        ("See https://a.test/a*b*c now\n", &[]),
        ("See https://a.test/v/`id`/x now\n", &[]),
        ("See https://a.test/v/[id]/x now\n\n[id]: b.md\n", &["b.md"]),
        ("See https://a.test/?q=\"a\"&n=2 now\n", &[]),
        ("See https://a.test/?q=a'&n=2 now\n", &[]),
        ("See https://a.test/a||b now\n", &[]),
        ("See https://a.test/a}b now\n", &[]),
        ("See 'https://a.test/Murphy's_law' now\n", &[]),
        ("See \"https://a.test/?q=\"a\"&n=2\" now\n", &[]),
        // A skipped address may hold another one.
        (
            "See https://a.test/{v}/https://b.test/x https://c.test/\n",
            &["https://c.test/"],
        ),
        (
            "See https://a.test/<ts>/https://b.test/x https://c.test/\n",
            &["https://c.test/"],
        ),
        (
            "See https://a.test/__ts__/https://b.test/x https://c.test/\n",
            &["https://c.test/"],
        ),
        (
            "See https://a.test/`ts`/https://b.test/x https://c.test/\n",
            &["https://c.test/"],
        ),
        (
            "See https://a.test/?u=\"https://b.test/x\" https://c.test/\n",
            &["https://c.test/"],
        ),
        ("See https://a.test/x&nbsp;now\n", &[]),
        ("See https://a.test/x&nbsp; now\n", &[]),
        ("See https://a.test/?a=1&amp;b=2 now\n", &[]),
        (
            "See https://a.test/?a=1&b=2; now\n",
            &["https://a.test/?a=1&b=2"],
        ),
        ("See https://a.test/a>b now\n", &[]),
        ("See https://a.test/Murphy\u{2019}s_law now\n", &[]),
        ("See https://a.test/a\u{2013}b now\n", &[]),
        ("See https://a.test/cafe\u{301} now\n", &[]),
        // Signs that close something.
        (
            "**https://a.test/x** _https://a.test/y_.\n",
            &["https://a.test/x", "https://a.test/y"],
        ),
        (
            "\"https://a.test/x\",\"https://a.test/y\"\n",
            &["https://a.test/x", "https://a.test/y"],
        ),
        (
            "\u{201c}https://a.test/x\u{201d}, (https://a.test/y).\n",
            &["https://a.test/x", "https://a.test/y"],
        ),
        ("See https://a.test/x\\\nnow\n", &["https://a.test/x"]),
        ("See 'https://a.test/x' now\n", &["https://a.test/x"]),
        (
            "|a|b|\n|-|-|\n|https://a.test/x|b|\n",
            &["https://a.test/x"],
        ),
        ("# See https://a.test/x\n", &["!https://a.test/x"]),
        ("# See <https://a.test/x>\n", &["!https://a.test/x"]),
        (
            "See https://a.test/x\n---\nhttps://a.test/y\n",
            &["!https://a.test/x", "https://a.test/y"],
        ),
        ("# [See](https://a.test/x)\n", &["https://a.test/x"]),
    ] {
        assert_eq!(marked(markdown(source)), expected, "{source}");
    }
}

#[test]
fn links_in_code_of_site_generators_are_marked() {
    for (open, close) in [
        ("{% highlight md %}", "{% endhighlight %}"),
        ("{%- highlight md -%}", "{%- endhighlight -%}"),
        ("{{< highlight md >}}", "{{< /highlight >}}"),
        (
            "{{% highlight md \"linenos=inline\" %}}",
            "{{% /highlight %}}",
        ),
        ("{{<highlight md>}}", "{{</highlight>}}"),
    ] {
        let code = "[x](#a) https://a.test/x\n[r]: https://a.test/r\n";
        let source = format!("[b](b.md)\n\n{open}\n{code}{close}\n\n[c](c.md)\n");
        let inside = [
            "unseen #a",
            "unseen https://a.test/x",
            "unseen https://a.test/r",
        ];
        let expected = [&["b.md"][..], &inside, &["c.md"]].concat();
        assert_eq!(marked(markdown(&source)), expected, "{source}");
        // Without an end, what follows is reported and never changed.
        let source = format!("[b](b.md)\n\n{open}\n\n[c](c.md)\n");
        assert_eq!(marked(markdown(&source)), ["b.md", "!c.md"], "{source}");
        // A page about the tag.
        let source = format!("Write `{open}` first.\n\n[c](c.md)\n\n{open}\n{code}{close}\n");
        let expected = [&["!c.md"][..], &inside].concat();
        assert_eq!(marked(markdown(&source)), expected, "{source}");
    }
    // Tags in a code sample are examples. A site may still read them first, so
    // the link is not edited. In other places nobody can tell. No link is lost.
    for (open, close) in [
        (
            "```liquid\n{% highlight a %}\n```",
            "```liquid\n{% endhighlight %}\n```",
        ),
        (
            "> ~~~\n> {{< highlight a >}}\n> ~~~",
            "> ~~~\n> {{< /highlight >}}\n> ~~~",
        ),
        (
            "Write `a {% highlight a %}`.",
            "Then `a {% endhighlight %}`.",
        ),
        (
            "Write ``{% highlight a %}``.",
            "```\n{% endhighlight %}\n```",
        ),
        (
            "Write `{% highlight a %}`, <!-- a -->",
            "then `{% endhighlight %}`.",
        ),
    ] {
        let source = format!("{open}\n\n[x](x.md)\n\n{close}\n\n[y](y.md)\n");
        assert_eq!(marked(markdown(&source)), ["!x.md", "y.md"], "{source}");
        assert_eq!(marked(mdx(&source)), ["!x.md", "y.md"], "{source}");
    }
    for (open, close) in [
        (
            "<!-- {% highlight a %} -->",
            "a <!-- {% endhighlight %} -->",
        ),
        ("    {% highlight a %}", "    {% endhighlight %}"),
        (
            "<code>{% highlight a %}</code>",
            "<pre>{% endhighlight %}</pre>",
        ),
        (
            "{% raw %}{% highlight a %}{% endraw %}",
            "{% raw %}{% endhighlight %}{% endraw %}",
        ),
        (
            "{% highlight html %}\n\n<!-- a",
            "{% endhighlight %}\n\n-->",
        ),
    ] {
        let source = format!("{open}\n\n[x](x.md)\n\n{close}\n\n[y](y.md)\n");
        let links = marked(markdown(&source));
        assert_eq!(links.last().unwrap(), "y.md", "{source}");
        if !open.ends_with("a") {
            assert_eq!(links, ["unseen x.md", "y.md"], "{source}");
        }
    }
    // Other tags are not code.
    let source = "{{< highlighted >}}\n\n[x](x.md) {% link a.md %} {{ highlight }}\n";
    assert_eq!(marked(markdown(source)), ["x.md"]);
    // A code block that shows a statement does not hide what follows.
    let source = "```js\n\nexport a = 1\n```\n[x](x.md)\n\nexport b = '[y](y.md)'\n";
    assert_eq!(marked(mdx(source)), ["x.md", "unseen y.md"]);
    let source = "- ```sh\n  x\n  ```\n\nexport const a = '[y](y.md)'\n\n[x](x.md)\n";
    assert_eq!(marked(mdx(source)), ["unseen y.md", "x.md"]);
    let source = "```a```\n\nimport '[x](x.md)'\n\nexport const a = '[y](y.md)'\n";
    assert_eq!(marked(mdx(source)), ["unseen x.md", "unseen y.md"]);
    let source = "~~~`js`\n\nexport const a = 1\n~~~\n[x](x.md)\n\nimport '[y](y.md)'\n";
    assert_eq!(marked(mdx(source)), ["x.md", "unseen y.md"]);
    // A label in capitals.
    let source = "[\u{1e9e}]\n\n[SS]: a.md#x\n";
    assert_eq!(marked(markdown(source)), ["a.md#x"]);
    // Data at the start of a page, also after empty lines.
    for source in [
        "\n---\na: '[y](y.md)'\n---\n\n[x](x.md)\n",
        "\u{feff}\r\n \r\n---\r\na: '[y](y.md)'\r\n---\r\n\r\n[x](x.md)\r\n",
        "\n+++\na = '[y](y.md)'\n+++\n\n[x](x.md)\n",
    ] {
        assert_eq!(marked(markdown(source)), ["x.md"], "{source}");
    }
    // Nothing is data after a line with only a no-break space, which is text.
    let source = "\u{a0}\n---\nNote [y](y.md)\n\n---\n\n[x](x.md)\n";
    assert_eq!(marked(markdown(source)), ["y.md", "x.md"]);
    // A rule is not the start of data.
    let source = "\n---\n\n[y](y.md)\n\n---\n\n[x](x.md)\n";
    assert_eq!(marked(markdown(source)), ["y.md", "x.md"]);
    let source = "{\n  \"a\": \"https://a.test/x\"\n}\n\n[x](x.md)\n";
    assert_eq!(marked(markdown(source)), ["x.md"]);
}

#[test]
fn links_in_the_description_of_an_image_are_marked() {
    for (source, expected) in [
        ("![a [x](#b) c](p.png)", &["unseen #b", "p.png"][..]),
        (
            "![<https://a.test/x>](p.png)",
            &["unseen https://a.test/x", "p.png"],
        ),
        (
            "![a ![b](q.png) [x](y.md)](p.png)",
            &["unseen q.png", "unseen y.md", "p.png"],
        ),
        ("![a [x][r]](p.png)\n\n[r]: #b", &["p.png", "unseen #b"]),
        // Another link shows the definition.
        ("![a [x][r]](p.png) [y][r]\n\n[r]: #b", &["p.png", "#b"]),
        ("[![a](p.png)](#b)", &["p.png", "#b"]),
        ("![a](p.png) [x](#b)", &["p.png", "#b"]),
    ] {
        assert_eq!(marked(markdown(source)), expected, "{source}");
        assert_eq!(marked(mdx(source)), expected, "{source}");
    }
}

#[test]
fn an_editable_address_is_the_text_of_the_file() {
    for (source, editable) in [
        // Read as a comment by one reading only.
        ("<a href=\"\r\n</title><a href=\"{/**/}\"", false),
        ("<a href=\"https://a.test/{/* x */}\">x</a>\n", true),
    ] {
        let links = mdx(source);
        assert_eq!(links.iter().any(|l| l.editable), editable, "{links:?}");
        for link in links.iter().filter(|l| l.editable) {
            assert_eq!(source[link.range.clone()], link.url);
        }
    }
}

#[test]
fn anchors() {
    let a = Anchors::of("# C++ API\n## Getting Started!\n## Setup\n## Setup\n<a id=\"x\"></a>\n");
    assert!(a.contains("c-api") && a.contains("setup-1") && a.contains("x"));
    assert_eq!(a.candidate("GettingStarted"), Some("getting-started"));
    assert_eq!(a.candidate("setup_"), Some("setup"));
    assert_eq!(a.candidate("getting"), None);
    // Two headings with the same letters: ambiguous.
    assert_eq!(
        Anchors::of("# Re sign\n# Resign\n").candidate("ReSign"),
        None
    );
}

#[test]
fn user_content_can_be_part_of_the_heading_or_an_alias() {
    let a = Anchors::of("# User Content Install\n\n## Usage\n");
    assert!(a.contains("user-content-install"));
    assert!(a.contains("user-content-user-content-install"));
    assert!(a.contains("user-content-usage"));
}

#[test]
fn an_unreadable_id_in_raw_text_blocks_a_repair() {
    // The second value is read, but parsers disagree on the character reference.
    for id in ["{foo}", "\"a&#150;b\""] {
        let page =
            format!("<textarea><div id={id}></div></textarea>\n\n# Foo Bar\n\n[x](#foo_bar)\n");
        assert_eq!(Anchors::of(&page).candidate("foo_bar"), None, "{page}");
    }
}

#[test]
fn an_html_heading_ends_at_either_case_of_the_closing_tag() {
    for page in ["<h1>Intro</h1> after\n", "<h1>Intro</H1> after\n"] {
        let anchors = Anchors::of(page);
        assert!(anchors.contains("intro"), "{page}");
        assert!(!anchors.contains("intro-after"), "{page}");
    }
}

#[test]
fn a_link_that_lost_a_sign_of_the_heading_is_not_repaired() {
    for (page, link) in [
        ("## Learn C#\n", "Learn_C"),
        ("## C++ API\n", "C_API"),
        ("## Step 1.2\n", "Step_12"),
    ] {
        assert_eq!(Anchors::of(page).candidate(link), None, "{page}");
    }
    // Here the signs only close the heading.
    let closed = Anchors::of("## Learn C ##\n");
    assert_eq!(closed.candidate("Learn_C"), Some("learn-c"));
}

#[test]
fn long_documents_are_read_in_linear_time() {
    let start = std::time::Instant::now();
    markdown(&format!("https://a.test/{}\n", ")".repeat(300_000)));
    markdown(&"\"https://a.test/".repeat(20_000));
    markdown(&"$a ".repeat(100_000));
    markdown(&"$a$ [x](b) ".repeat(50_000));
    let half = "https://a.test/x\n".repeat(20_000);
    rst(&format!("{half}{}", ".. raw:: html\n".repeat(20_000)));
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

/// Every form in which docutils finds a directive or a target. What is below a
/// code directive is a sample, and what is below another one is text.
#[test]
fn rst_directives_are_found_in_every_form() {
    let mut wrong = Vec::new();
    for (count, source) in [
        // Spaces or a tab after the dots, and before the colons.
        (0, "..  code-block:: sh\n\n    get http://a.b/c\n"),
        (0, "..\tcode-block:: sh\n\n    get http://a.b/c\n"),
        (0, ".. code-block :: sh\n\n   get http://a.b/c\n"),
        (1, "..\tnote::\n\n   See http://a.b/c here.\n"),
        // After the mark of a list or the name of a field.
        (0, "a. .. code-block:: sh\n\n      get http://a.b/c\n"),
        (0, "iv) .. code-block:: sh\n\n       get http://a.b/c\n"),
        (0, "(1) .. code-block:: sh\n\n       get http://a.b/c\n"),
        (0, "- a. .. code-block:: sh\n\n        get http://a.b/c\n"),
        (0, "a. - .. code-block:: sh\n\n        get http://a.b/c\n"),
        (
            0,
            ":An example: .. code-block:: sh\n\n   get http://a.b/c\n",
        ),
        (
            0,
            "a. :Example: .. code-block:: sh\n\n      get http://a.b/c\n",
        ),
        (1, ":Example: .. note::\n\n   See http://a.b/c here.\n"),
        (1, "a. .. note:: x\n\n      See http://a.b/c here.\n"),
        // A sentence is not a mark.
        (1, "See the .. code-block:: sh\n\n   get http://a.b/c\n"),
        // A tab goes to the next multiple of 8.
        (0, "* Item\n\n  .. code-block:: sh\n\n\tget http://a.b/c\n"),
        (1, "* Item\n\n\tSee http://a.b/c here.\n"),
        // What comes after the block.
        (
            1,
            "a. .. code-block:: sh\n\n      x\n\nSee http://a.b/c here.\n",
        ),
        (
            1,
            ":Example: .. code-block:: sh\n\n      get http://a.b/d\n\n   See http://a.b/c here.\n",
        ),
        (
            1,
            "a. :Example: .. code-block:: sh\n\n         get http://a.b/d\n\n   See http://a.b/c here.\n",
        ),
        (
            1,
            "*\t.. code-block:: sh\n\n\t   get http://a.b/d\n\n\tSee http://a.b/c here.\n",
        ),
        // A paragraph that starts on the line of the directive ends with `::`.
        (0, "a. .. note:: Run::\n\n         get http://a.b/c\n"),
        // After a backslash the two colons are text.
        (1, "Example\\::\n\n   See http://a.b/c here.\n"),
        (
            1,
            "a. .. note:: Run\\::\n\n         See http://a.b/c here.\n",
        ),
        (0, "Example\\\\::\n\n   curl http://a.b/c\n"),
        // An address in two lines is not read as half of one.
        (0, "..  _x: http://a.b/c\n    /d\n"),
        (0, "..  image:: http://a.b/c\n    /d.png\n"),
        (0, ".. image :: http://a.b/c\n   /d.png\n"),
        (0, ".. image ::\n   http://a.b/c\n   /d.png\n"),
        (0, ".. figure ::\thttp://a.b/c\n   /d.png\n"),
        (0, ".. Image:: http://a.b/c\n   /d.png\n"),
        (0, ".. |x|  image :: http://a.b/c\n   /d.png\n"),
        (0, ".. image:: x\n   :target:\thttp://a.b/c\n      /d\n"),
        (0, ".. |x|\timage:: http://a.b/c\n   /d.png\n"),
        (0, ".. image:: x\n   :Target: http://a.b/c\n      /d\n"),
        (
            0,
            ".. image:: x\n   :target:\n      http://a.b/c\n      /d\n",
        ),
        (1, ".. image:: x\n   :target:\n      http://a.b/c\n"),
        // A field is no option of an image, and its text may be a sentence.
        (1, ":Target: http://a.b/c for more.\n"),
        (1, "1. :target: http://a.b/c for more.\n"),
        (1, "1. :target:\n   http://a.b/c for more.\n"),
        (0, ".. _x: http://a.b\n   :8080/d\n"),
        (0, ".. _x: http://a.b\n   :8080/d:\n"),
        (0, ".. _x: http://a.b\n   :d: e\n"),
        (0, ".. _x:\n   http://a.b\n   :d: e\n"),
        (0, "__ http://a.b\n   :d: e\n"),
        (0, "- __ http://a.b/c\n     /d\n"),
        (1, "- __ http://a.b/c\n"),
        (0, "-\t__ http://a.b/c\n\t   /d\n"),
        (0, "1.\t__ http://a.b/c\n\t   /d\n"),
        (0, "-\t__\n\t   http://a.b/c\n\t   /d\n"),
        (1, "-\t__ http://a.b/c\n"),
        (0, "__\n   http://a.b/c\n   /d\n"),
        (1, "__\n   http://a.b/c\n"),
        (0, ".. image:: x\n   :target: http://a.b/c\n      :d: e\n"),
        (1, ".. image:: x\n   :target: http://a.b/c\n   :alt: Text\n"),
        (0, ".. image:: http://a.b\n   :8080/d:\n"),
        (0, ".. image:: http://a.b\n   :d: e\n"),
        (0, ".. _x:\n   /go?to=\n   http://a.b/c\n"),
        (1, ".. image::\n   http://a.b/c.png\n   :alt: Text\n"),
        (1, ".. image:: http://a.b/c.png\n   :alt: Text\n"),
        (1, ".. image :: http://a.b/c.png\n"),
        (1, "..  _x: http://a.b/c\n"),
        (1, ".. _std::vector: http://a.b/c\n"),
        (1, ".. |x| image:: http://a.b/c.png\n"),
        // A backslash before it says that it is no link.
        (0, "The name is \\http://a.b/c here.\n"),
        (1, "See http://a.b/c and \\http://a.b/d here.\n"),
        (1, "Two signs are one that is shown: \\\\http://a.b/c\n"),
    ] {
        let found = rst(source).len();
        if found != count {
            wrong.push((found, source));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
