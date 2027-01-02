---
description: "The four repairs provenfix can suggest for a broken or moved link, and the checks that each one has to pass first."
---

# What a repair has to pass

**A repair is a suggestion to review, never a guarantee.**

A repair replaces the address and nothing else. provenfix suggests one only in the four cases below.

## In every case

- The link is in plain text that provenfix knows. One HTML tag before it in the page is often enough to get `UNVERIFIED` instead.
- The link is not in a footnote, has a text, and is not between `$` signs that may be a formula. The page is not a draft (`draft: true`).
- The link is written in a way that provenfix can edit, such as `[text](address)` or `[text](address "title")`. If not, the report names the new address and you write it.
- The new address has only common characters and at most 2048 bytes.

## The page moved

The old address redirects, and all of this is true:

- every redirect is permanent (301 or 308), and the last page answers 200;
- the first and the last address have the same path. Only upper and lower case, slashes at the ends, `index.html`, `index.htm`, `.html` and `.htm` may differ. For the front page of a site, the host must be the same too, apart from `www.`;
- both have the same query, such as `?page=2`;
- no address in the chain has a `#fragment`, and none goes from `https` back to `http`;
- the last address does not have a new word such as `login` or `404` in it. Only the address is read here, not the page, so an error page that answers 200 can pass.

If a permanent redirect goes to another path, you get a `NOTE`, as in the [IEEE example](../examples.md#pycryptodome). A temporary redirect from a page to the front page of the same site is a `NOTE` too, because the page may be gone. Any other temporary redirect that works is not reported.

## `http` to `https`

provenfix asks for both addresses, and both must answer 200. Then one of these must be true:

- both end at the same `https` address;
- neither redirects, and both give exactly the same content, up to 2 MiB.

Only `http` changes to `https`. If both end at another path of the same site, the report says so and asks you to check that address. An address with a port, such as `:8080`, gets no repair.

## A new name on GitHub

When a link to a repository on GitHub answers 404 or redirects, provenfix asks the GitHub API. It suggests a repair if the API says that:

- the repository has a new name or owner; or
- the branch in a link to a file or folder is now the default branch, under another name.

The new link must answer 200 without a redirect. The rest of the link stays, including a line number such as `#L10`. A branch that is only missing gets no repair.

## A link to a heading

The heading that the link names is not there, and only one heading in the page has the same letters and digits:

| Link | Heading | Result |
| --- | --- | --- |
| `#Getting_Started` | `## Getting Started` | `#getting-started` |
| `#ReSign` | `## Re sign` and `## Resign` | no repair, two headings match |
| `#setup` | `## Installation` | no repair, the words differ |
| `#Set_up` | `## Set up?` | no repair, the heading has another sign |

Case and most signs do not count, but some do: `C++` is not `C`, and `1.2` is not `12`. A link that differs from the heading only in upper and lower case gets no repair.

The whole page with the heading must be plain Markdown that provenfix knows. There is no repair if the wanted name is somewhere else in that page, if the page may be a part of others, as in a folder named `includes`, or if a site generator may make its own addresses. [All the conditions](../reference/limits.md)

Even with these checks a repair can be wrong. Read [what it can miss](limits.md).
