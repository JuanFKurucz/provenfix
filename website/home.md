# provenfix, a broken link checker for documentation

This link works. It goes to the wrong page.

provenfix is a free command-line tool for people who maintain documentation. It finds broken links in Markdown, MDX and reStructuredText, and links that now lead to another page. It suggests repairs, says why, and gives you a diff to review.

First version: v0.1.0. A repair can be wrong. You decide what to apply.

The docs of PyCryptodome link to IEEE 1619, a standard on encryption for storage. The server answers 301, moved permanently, then 301 again, then 200. Readers arrive at IEEE 1562, on sizing solar power systems. provenfix reports:

```text
NOTE classic.rst:1
  https://standards.ieee.org/ieee/1619/7168/
  moved permanently, not rewritten: the new address is not shown to be the same page
```

[The fix was merged on 26 December 2026.](https://github.com/Legrandin/pycryptodome/pull/1015) provenfix saw the redirect. It did not find the new address.

## It shows the change and the reason

Only the address changes. The rest of the file stays as it was, down to the line endings. Nothing is written until you add `--write`.

There is no AI in it. It follows fixed rules, and the result depends on what the websites answer.

```text
$ provenfix fix

FIX guide.md:2
  - #Getting_Started
  + #getting-started
  guide.md has no anchor #Getting_Started; #getting-started is the only anchor with the same letters and digits
BROKEN guide.md:3
  #ReSign
  no anchor #ReSign in guide.md
```

A repair can still be wrong, so read the diff before you apply it. [What it can miss](https://juanfkurucz.com/provenfix/guide/limits/)

## Links it reports, fixed in real projects

In each one provenfix reports the link. The new address did not come from provenfix. The projects reviewed and merged the change.

- PyCryptodome: a standard on encryption led to one on solar power. [Pull request 1015](https://github.com/Legrandin/pycryptodome/pull/1015)
- react-admin: a space where the address has an underscore. [Pull request 11552](https://github.com/marmelab/react-admin/pull/11552)
- pyparsing: the file was renamed and the link was not. [Pull request 805](https://github.com/pyparsing/pyparsing/pull/805)

## Four repairs it can suggest

- The page moved and kept its path: every redirect is permanent and the last page answers 200. In the path, only letter case, a slash at an end, `.html` or `.htm`, and `index.html` or `index.htm` may differ. Any other change of path gets no edit.
- http can be https: both addresses work and end at the same page, or give exactly the same content.
- A GitHub repository or branch was renamed: GitHub itself reports the new name, and the new link answers 200.
- A heading link is written differently: only one heading in the page fits the link.

## Try it on your docs

```sh
cargo install --locked --git https://github.com/JuanFKurucz/provenfix --tag v0.1.0
provenfix check docs         # report the links, change nothing
provenfix fix docs           # see the repairs as a diff
provenfix fix --write docs   # check again and write the repairs
```

Guides: [check a folder](https://juanfkurucz.com/provenfix/guide/first-check/), [stop a broken link before the commit](https://juanfkurucz.com/provenfix/guide/pre-commit/), [preview the GitHub Action](https://juanfkurucz.com/provenfix/guide/github-action/), [read every check](https://juanfkurucz.com/provenfix/guide/checks/).

## Questions about provenfix

### How do I install it?

On Linux x86_64 with glibc 2.34 or newer, download the package of release v0.1.0 from GitHub. On other systems, with Rust 1.88 or newer: `cargo install --locked --git https://github.com/JuanFKurucz/provenfix --tag v0.1.0`.

### How do I check a folder for broken links?

Run `provenfix check docs`. It checks the links in the documentation files in `docs` and changes nothing.

### Which files does it check for links?

Markdown, MDX and reStructuredText. In reStructuredText it checks web links only.

### Does it change my files?

Only when you add `--write`. Without it you get a diff to review.

### Can I check links before a commit?

Yes. A Git hook checks the local links of the documents you are about to commit, without a web request.

### Is there a GitHub Action?

Yes. It shows the repairs, and it keeps one pull request open with them when you allow it to write. So far it has run on GitHub only in our own test repository.

### What does it cost?

Nothing. provenfix is free and open source, with the MIT license.

Made by [Francisco Kurucz](https://juanfkurucz.com/). MIT license. Source: https://github.com/JuanFKurucz/provenfix
