---
description: "What provenfix can miss when it checks links, and when a suggested repair can be wrong."
---

# What it can miss

**A repair is a suggestion to review, never a guarantee.** Read the diff before you apply it.

We test provenfix with pages written to trap it. No case in the repository gets a wrong edit now, but the rules were made knowing these cases, so another page can still get one. [See the results](https://github.com/JuanFKurucz/provenfix/blob/main/benchmark/results.md).

These are the limits that matter most.

**A repair can be wrong.** For example, when another page includes this one and has the heading that the link means, or when words in the text are the only sign that a link is a sample.

**A page can answer 200 and still be the wrong one.** If a site shows a normal page for a missing address, provenfix believes it.

**Headings on other websites are not checked.** In a link such as `https://website/page#part`, only the page is checked.

**Addresses of headings follow GitHub, with some additions.** Other site generators can make other addresses. provenfix looks at the settings of some of them, and says `UNVERIFIED` when it cannot tell.

**Links inside a local network are not checked.** A host without a dot, as in `http://jenkins/`, is not requested.

**In reStructuredText, only web links are checked.** Links between `.rst` files are not.

**Private repositories look broken.** GitHub answers 404 for them without a sign-in.

**Without a working connection, many links look broken.** Run it again when the network is back.

[All limits, in detail](../reference/limits.md)
