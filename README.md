# provenfix

provenfix is a code and documentation quality tool. Its first feature, and so
far its only one, is link fixes: it finds broken links in Markdown, MDX and
reStructuredText, and looks for proof of the new address before it rewrites one.
It is not there yet: [known-wrong.txt](benchmark/known-wrong.txt) lists cases
where it still makes a wrong edit, so read the diff before you apply it.

There is also a GitHub Action that keeps one pull request with the fixes open. It
has not been run on GitHub yet
([#1](https://github.com/JuanFKurucz/provenfix/issues/1)).

The project was called linkmender. If you used it under that name, update the
command and the `uses:` line, and close any pull request left open from the
`linkmender/fixes` branch: the Action now uses `provenfix/fixes`.

Before, `fix` and the Action changed files by default. Now they only show the
changes: add `--write` to the command, or set `dry-run: "false"` in the Action.

It is deterministic: no AI, and the same tree with the same server answers gives
the same result.

## Contents

1. [Install](#install)
2. [Use](#use)
3. [Git pre-commit hook](#git-pre-commit-hook)
4. [What counts as proof](#what-counts-as-proof)
5. [GitHub Action](#github-action)
6. [Security model](#security-model)
7. [Limits](#limits)
8. [Performance](#performance)
9. [Releases](#releases)
10. [Roadmap](#roadmap)
11. [Credits](#credits)

## Install

provenfix needs Rust 1.88 or newer.

```sh
cargo install --locked --git https://github.com/JuanFKurucz/provenfix
```

Or, from a checkout:

```sh
cargo install --locked --path .
```

## Use

```sh
provenfix check [ROOT]              # report only
provenfix check --strict [ROOT]     # also flag incomplete scans
provenfix check --staged            # staged documents, local links only
provenfix check --staged --explain  # explain coverage even on a silent run
provenfix check --staged --incoming # include regressions in unchanged pages
provenfix quality [ROOT]            # offline source and documentation checks
provenfix quality --staged          # inspect staged blobs only
provenfix fix [ROOT]                # show the fixes: diff on stdout, report on stderr
provenfix fix --write [ROOT]        # apply the fixes, print the report
```

`ROOT` is a directory and defaults to `.`. Files ending in `.md`, `.markdown`,
`.mdx` and `.rst` are scanned; `.gitignore` and `.ignore` files are respected.
Local targets outside the tree are never opened as files or changed.

`--allow PREFIX`, repeatable, leaves every link starting with `PREFIX` alone.
The prefix is compared with the link as written:

```sh
provenfix check --allow https://intranet.example.com/ --allow ../generated/ docs
```

`--time-limit MINUTES`, 15 by default, is the time after which `check` and
`fix` start no new request. The run then ends within half a minute and prints
its report: links not checked yet are `UNVERIFIED`, and a `CUT SHORT` line says
how many addresses were left. Repairs already proven are still applied. Exit
codes are those of any other `UNVERIFIED` link, so `check --strict` does not
exit 0.

If `GITHUB_TOKEN` is set it is used for the GitHub API. Without it GitHub allows
60 API requests an hour.

| Command | Exit 0 | Exit 1 | Exit 2 |
| --- | --- | --- | --- |
| `check` | nothing broken or fixable | broken or fixable links | usage or runtime error |
| `fix`, `fix --write` | finished | not used | usage or runtime error |

For CI, `check --strict` also prints an `INCOMPLETE` line with counts of
unverified links, blocked requests and skipped documents when any occur.
It exits 3 in that case unless broken or fixable links take priority (exit 1).
`fix` writes nothing unless you add `--write`. `--dry-run` asks for that default
by name, and the two cannot go together.
If a document or the target of a local link changes while `fix --write` runs, or a
document cannot be written, it writes nothing and exits 2. After a change, run it
again; for a document that cannot be written, first correct what the error names.
Each new text goes into a temporary file beside its document, `.provenfix-*`, and
then takes its place, so a document is never empty or cut. If one document changes
or fails at that last step, it stays as it is and the error names the files that
were written and the ones that were not. Still, do not save documents while `fix
--write` runs: a moment remains between the last look and the change. A file whose
owner, group or permission bits cannot be kept is one that cannot be written. A
hard link to a repaired document keeps the old text. Access rules or other data
attached to the document are lost, so if it had stricter rules than its folder,
others may be able to read it. If `fix --write` is stopped, `.provenfix-*` files
can stay: delete them.
After applying fixes, run `check` to see what still needs attention.

`git apply` accepts the diff when run from `ROOT`. On a terminal, `?` stands for
characters that cannot be shown, so pipe the diff or save it to apply it.

### Reading a report

| Label | Meaning |
| --- | --- |
| `FIX` | A replacement is proven. The line below it is the evidence. |
| `BROKEN` | 404 or 410, no connection, missing file or missing anchor, and no replacement that can be applied safely. |
| `UNVERIFIED` | Inconclusive: other error status, timeout, redirect loop, rate limit, or an anchor that the site generator may create. Allowed by default. |
| `BLOCKED` | The security policy refused to request it. Allowed by default. |
| `NOTE` | Works, but deserves a look, for example a permanent redirect that was refused. |

### Offline example

Run `bash scripts/demo-offline.sh` after `cargo build --locked`. The
[example document](docs/demo.md#input) has one unambiguous repair and one
ambiguous heading. The demo checks this report, the patch, and the bytes
after applying the change. It leaves your checkout untouched.

```text
FIX guide.md:2
  - #Getting_Started
  + #getting-started
  guide.md has no anchor #Getting_Started; #getting-started is the only anchor with the same letters and digits
BROKEN guide.md:3
  #ReSign
  no anchor #ReSign in guide.md
BROKEN guide.md:6
  #Install_Steps
  should be #install-steps (guide.md has no anchor #Install_Steps; #install-steps is the only anchor with the same letters and digits), but cannot be edited safely; edit by hand
UNVERIFIED guide.md:4
  api.html
  not in the tree; it may be generated when the site is built
BLOCKED guide.md:5
  https://192.0.2.1/
  address is not public
1 files, 5 links, 1 distinct external URLs: 1 fixable, 2 broken, 1 unverified, 1 blocked, 0 notes, 0 files skipped
```

#### Preview patch

`fix` writes the report to stderr and this patch to stdout.

```diff
--- a/guide.md
+++ b/guide.md
@@ -1,5 +1,5 @@
 # Guide
-- [Setup](#Getting_Started)
+- [Setup](#getting-started)
 - [Signing](#ReSign)
 - [API](api.html)
 - [Example](https://192.0.2.1/)
```

## Git pre-commit hook

Install the CLI from a checkout containing this feature with
`cargo install --locked --path .`. In the repository you want to check, run

```sh
provenfix check --staged
provenfix install-hook
```

Each commit now runs the same read-only check. A broken link or one
with a repair blocks the commit. Review the report, edit the link, stage your
correction and commit again. Provenfix never edits or stages files in
this mode. It reads both the source and the target from Git's index, so
an unstaged fix cannot hide a broken commit.

- By default only added, modified or renamed regular documents are checked.
  Add `--incoming` to catch a deleted file or changed heading that breaks a
  link in an unchanged page. Run `provenfix check` for a complete
  working-tree scan and external URLs.
- The offline check skips web URLs, including all links supported in reST.
  Links to symlinks and into submodules are `UNVERIFIED`. With no staged
  documents it succeeds silently by default. Use `--allow` or `--strict` as needed.
  The root is always the repository, even from a subdirectory.
- The installer records the executable's absolute path. Keep it in place.
  Git shares the hook across linked worktrees. To uninstall, remove only
  the generated hook after inspecting `git rev-parse --git-path hooks/pre-commit`.
  An existing hook or custom `core.hooksPath` is left alone. To integrate
  with an existing shell hook, add `provenfix check --staged || exit $?`.

If your team already uses the **pre-commit** framework, keep the CLI on
`PATH` and add this entry to `.pre-commit-config.yaml` instead of running
`install-hook`. Run `pre-commit install`, then `pre-commit run provenfix`
with changes staged.

```yaml
repos:
  - repo: local
    hooks:
      - id: provenfix
        name: Check staged local documentation links
        entry: provenfix check --staged
        language: system
        pass_filenames: false
        files: '(?i)\.(md|markdown|mdx|rst)$'
```

### Why did the hook print nothing?

Run `provenfix check --staged --explain` from anywhere in the repository.
It distinguishes an unchanged index, changes without regular documents,
removed targets, symlinks or submodules, and documents skipped on read.
A move counts as a deletion and an addition. If a target disappeared, run
`provenfix check --staged --incoming --explain` to include links from
unchanged Markdown pages. Their selection count includes any skipped pages.

The explanation uses one extra local Git query and writes counts and hints
to stderr without file names. The normal report on stdout can still contain
paths and links. Exit codes, including those from `--strict`, stay the same.
The check uses the staged copy even if you have changed the file again.
Avoid editing the index during a scan, since the diagnostic reads it again.

### Optional code and documentation checks

Try `provenfix quality --staged --fail-on never` before enforcing a rule.
Use `provenfix quality --list-rules` to discover checks for Markdown,
JSON, Python, Rust, focused tests, merge conflicts and whitespace.
See [quality checks and incoming links](docs/quality.md) for filters,
aggregate counts, SARIF output and instructions for existing hooks.

For a new hook that runs both checks, use
`provenfix install-hook --incoming --quality`. Existing hooks are left intact.

## What counts as proof

Here and in the reports, *proven* means that a repair meets one of the rules
below. A rule can still be wrong, as in the cases of
[known-wrong.txt](benchmark/known-wrong.txt).

Only the bytes of the URL are replaced. Line endings, byte order mark, quoting
and the rest of the file stay as they are. A link written with escapes, HTML
entities or an unquoted HTML attribute is reported, never rewritten.
So is every link in a file that a tool writes: repair its source instead. Such a
file says so in one paragraph of its first ten lines, with `@generated`, with
`generated` and a warning such as `do not edit`, or with a comment that starts with
`Generated by`. A mark further down is not seen, and a page about generated code
can be taken for one.

A proven new web address is still not written, and is listed as `NOTE`, in two
cases. The text tells about the move: it names the new address too, on the same
line or up to two lines away in the same paragraph, or two addresses there would
become one. Or the link has letters such as `ñ`, which the new address would show
as `%C3%B1`. If the old address returns 404, the link is listed as `BROKEN`
instead, with the new address to write by hand.

### Permanent redirect

Every hop is 301 or 308 and the last answer is 200. Refused when:

- the path changes. Only letter case, slashes at the ends, `index.html` and
  `.html` may differ. For a site root, the host must stay the same too, apart
  from `www.`;
- the original link or any redirect contains a `#fragment`;
- the target looks like a sign-in or error page;
- any hop goes from `https` back to `http`;
- the target adds, removes or changes query parameters;
- the target contains characters that could change the document's structure.

A refused redirect is listed as `NOTE`. When only the path is in doubt, the new
address is shown, so you can check it and change the link by hand. An `http` link
can still get `https`, with the same path, by the next rule.

### `http` to `https`

Both are fetched. Either both end at the same `https` address with 200, or both
answer 200 directly with identical, non-empty bodies. Only the scheme changes.

### GitHub renames

For a `github.com` link that answers 404 or redirects to another repository or
branch:

- the API reports the repository under a new owner or name; or
- the link names a branch, and the API redirects that branch to the current
  default branch.

The rewritten link must then answer 200 directly. A branch that is merely
missing proves nothing. The rest of the link, including `#L10`, is kept.

### Heading anchors

A relative link to a Markdown file (or `#anchor` within one) names an anchor the
file does not have, and **exactly one** anchor in it has the same letters and
digits, ignoring case and punctuation: `#Getting_Started` becomes
`#getting-started`. A renamed heading is not guessed. Two headings with different
texts and the same anchor, such as `foo` and `foo()`, prove nothing.

## GitHub Action

The Action has not been run on GitHub yet
([#1](https://github.com/JuanFKurucz/provenfix/issues/1)). Its script is tested
only on a local repository, with a stand-in for `gh`. What follows is how it is
meant to work.

The Action only previews unless you set `dry-run: "false"`. Open the run summary
to inspect the evidence and patch before granting write access.

```yaml
name: provenfix
on:
  schedule:
    - cron: "23 5 * * 1"
  workflow_dispatch:
permissions:
  contents: read
concurrency:
  group: provenfix-fixes
  cancel-in-progress: false
jobs:
  links:
    runs-on: ubuntu-24.04
    timeout-minutes: 30
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: JuanFKurucz/provenfix@<full commit SHA> # pin the commit you reviewed
        with:
          dry-run: "true"
```

To maintain a repair PR, set `dry-run: "false"`, change `contents` to
`write` and add `pull-requests: write` under `permissions`. Keep the same
concurrency group across all workflows and branches using this Action.
Enable **Settings → Actions → General → Allow GitHub Actions to create and
approve pull requests**.

The job limit of 30 minutes above leaves room for building provenfix and for
its own limit of 15 minutes. Keep the job limit well above 15: a job that
GitHub stops leaves no report.

| Input | Default | Meaning |
| --- | --- | --- |
| `path` | `.` | directory to scan, inside the workspace |
| `allow` | empty | URL prefixes to leave alone, one per line |
| `dry-run` | `true` | `true` previews the diff with `contents: read`. Only `false` enables PR updates. Both values ignore case. Empty or invalid input stops the run before it changes files or calls GitHub. |
| `token` | `github.token` | used for the API, the push and the pull request |

Behaviour:

- There is at most one pull request, from the branch `provenfix/fixes`. Its
  body lists each changed link with the evidence, followed by the other
  findings. The Action rebuilds the branch from the base. Avoid committing
  to it by hand. If the open PR targets another base, the run stops before
  changing files or the remote. When a complete scan finds no fixes left,
  it closes the PR for the current base and leaves the branch in place.
  Before closing an existing PR, the Action checks for skipped documents,
  unverified links, blocked requests, sites that it could not connect to
  and missing totals. Any of these makes the run fail and leaves the PR open. Review the job summary and
  retry after resolving the incomplete checks. With no open PR and no
  changes, an incomplete scan still reports its findings and succeeds.
  Preview runs never close a PR.
  When the CLI fails during preview, the Action preserves its exit code
  and includes a bounded diagnostic in the job summary. For example, a
  file supplied as `path` instead of a directory returns 2.
- The repair commit records a `Provenfix-Scope` digest of the resolved
  workspace-relative directory and the set of trimmed `allow` prefixes.
  Equivalent paths, reordered prefixes and duplicate entries match.
  While a PR is open, a different scope or a missing digest stops the run
  before repairs, pushes, edits or closure. Restore the original inputs
  or review and close the previous PR before switching scope. For an older
  PR without a digest, review it manually and merge or close it first.
  Read-only previews can still compare different scopes.
- The commit holds the repairs and nothing else. If Git would store more
  changes, for example new line endings, the run stops before pushing. It
  also stops when a repaired document uses a Git filter or encoding, such
  as Git LFS or `ident`. Messages from Git and `gh` go to the job summary when
  a run fails.
- The PR body is limited to 60,000 bytes. Totals and visible counts precede
  complete findings. If the repairs and their evidence cannot all fit, the
  run stops before pushing. Narrow `path` and rerun. For truncated job output,
  run `provenfix fix` locally with the same path and allow list.
- GitHub does not start other workflows for pull requests opened with
  `github.token`. If required checks must run, close and reopen the pull request
  or pass a token of your own.
- The action runs on `schedule`, `workflow_dispatch` and `push`, and only on
  github.com. On `pull_request` it only previews, and it
  stops if `dry-run` is `false`. To maintain a pull request,
  check out a branch, not a tag or a commit.
- It builds provenfix from source on the runner (Linux).

## Security model

Documentation is untrusted input, and so is every server it links to.

- Nothing from the scanned tree is executed, and it cannot change the settings of
  provenfix. The settings of a site generator are only searched for a few words.
- Only public addresses are contacted. Private, loopback, link-local, cloud
  metadata and reserved ranges are refused, for literal addresses, for DNS
  answers and on every redirect hop. Environment proxies are ignored.
- The binary sends the GitHub token to `https://api.github.com` only, and only
  for its own lookups. Links in documents are checked without it.
- Symlinks cannot lead a read or a write outside the root.
- Timeouts, size limits, redirect limits and per-host concurrency limits apply.
  A host that stops answering, or keeps answering 429, gets no more requests
  in that run, and its other links are listed as `UNVERIFIED`.
- The crate forbids `unsafe` code.

The threat model and the residual risks are in [SECURITY.md](SECURITY.md). The
most important one: whoever controls a linked domain can issue a permanent
redirect. **Read the pull request before merging it.**

## Limits

- Anchors are verified only in Markdown files inside the tree. Anchors on web
  pages are not checked. Anchor rules follow GitHub's, plus explicit `{#id}` and
  HTML `id`/`name`. Anchors produced by components are invisible.
- Site generators write some anchors in other ways. A missing anchor is listed
  as `UNVERIFIED` when the page includes another one, when a generator that
  provenfix knows may create it, or when the settings of the site change its
  anchors. The settings are looked for from the page up to the top of the
  repository, also above `ROOT`, and only searched for a few words. Settings in
  another folder, or in a file that the main one imports, are not seen. A
  working anchor can then be reported as broken, or be changed.
- Obsidian links to the text of a heading, as in `#Getting%20Started`, or to a
  block, as in `#^note`. These are `UNVERIFIED` and never rewritten when the page
  has that heading or the link names a block.
- HTML `id`, `name`, `href` and `src` values are read with or without quotes,
  with character references decoded. JSX is not parsed: when anything outside
  code looks like an `id` or `name` attribute and cannot be read, such as
  `id={anchor}`, no anchor repair is proposed for that page. Such an id can
  be missed, and a working link then changed, for example after a code block that
  ends with its list item, between two backticks in different blocks, after three
  backticks in prose, or right after the `>` of a quote. Ids set in other ways,
  such as `{...props}` or inside a component, are not seen.
- The content of `<script>`, `<style>`, `<textarea>` and `<title>` is not read
  for links when the end of the element is certain. When it is not, for example
  when prose only names the tag, the links that follow are reported and never
  rewritten. In MDX only the lower-case names are these elements.
- In MDX, comments that start an expression, `{/* ... */}` and `{// ...}`, are
  ignored, except a heading id written as `{/* #id */}`. Links between other
  `/*` and `*/` pairs, and in such comments after an open quote or an apostrophe, are
  reported and never rewritten. An unclosed comment is read as text. An anchor
  found only in what is taken for a comment is listed as `UNVERIFIED`, and so is
  a link whose web address has `{/* ... */}` in it, which is not requested. In a
  fenced code block right below a tag, `href` and `src` values are reported and
  never rewritten. A block that a list ends without its closing fence counts up
  to the end of the page.
- MyST shows the text of `:::{code-block}` as written, and GitHub reads it as
  Markdown. Links there are reported and never rewritten, and a heading there is
  no proof. The same holds for other directives with code or data, such as
  `code-cell`, `math` and `parsed-literal`. Without its closing line, a block
  counts up to the end of the page.
- In MDX, a plain-text URL after a quote in the same paragraph is reported and
  never rewritten, because it may be a string of the code.
- In reST only `http` and `https` links are checked. Below a directive that
  provenfix does not know, they are reported and never rewritten.
- Links are not looked for in formulas, between `$` or `$$` signs.
- Paths that start with `@site/`, `@/`, `~/` or `~@/` belong to a site and are not
  checked. Links that do not work from an issue or pull request template, or into
  a submodule that is not checked out, are `UNVERIFIED`.
- A missing target of a link starting with `/` is not reported, because it is
  usually a route of the published site. A missing relative `.html` target with
  no Markdown source is listed as `UNVERIFIED` for the same reason.
- Relative links that only work in the published site, such as into a sibling
  book outside the scanned root, are listed as `UNVERIFIED` and left alone.
- A plain-text URL is checked only when nothing but closing signs, such as `)`,
  follows it up to the next space. Otherwise only a part of it would be read, so
  it is skipped. This leaves out templates, and URLs with a quote, emphasis,
  code, a footnote, a character reference such as `&amp;` or non-ASCII text in
  or right after them, as in `https://a.example/pkg/__init__.py`. Written as
  `<https://...>`, they are checked. Another URL joined to a skipped one, as in
  `URL<br>URL`, is skipped with it. reST addresses that continue on the next
  line are skipped too.
- A Markdown link with a space in its URL, as in `[x](https://a.example/a b)`, is
  not a link, and nothing tells where its URL ends, so it is skipped.
- URLs in reST tables, those shown as text in a heading, and plain-text ones in
  HTML tags for code, such as `<code>` and `<pre>`, are reported and never
  rewritten: a longer URL could break the table, a changed one moves the anchor
  of the heading, and a command or a log must stay as it was.
- Web addresses with `{`, `}`, `<` or `>` are templates, and `localhost`,
  `example.com`, `example.net`, `example.org` and names under them or ending in
  `.test`, `.example` or `.invalid` are examples. A host without a dot, as in
  `http://jenkins/`, is a name of a local network. They are neither requested,
  reported nor changed. Other forms, such as `/users/:id` or `/users/$ID`, are
  checked like any address.
- A server that answers 200 for missing pages is believed.
- Links into private repositories answer 404 on github.com and are reported as
  broken.
- Name resolution failures count as broken, so a run on a machine with broken
  DNS reports many.
- Documents over 2 MiB or not in UTF-8 are skipped and listed.
- No proxy support, no GitHub Enterprise Server, no configuration file.
- The full test suite runs on Linux. The Windows x86_64 CLI and native Git
  hook have passed a local smoke test. macOS builds are untested.

## Performance

One measurement, on the `doc` folder of
[rust-lang/cargo](https://github.com/rust-lang/cargo) at commit `188274c`
(158 documents scanned, 5962 links, 4219 distinct external URLs, no token):
a cold `check` took 711 s, about 6 URLs a second. Most of those URLs are on
github.com. The original report with the breakdown by finding is unavailable.
To measure a new run against a local checkout of that revision, use
`env -u GITHUB_TOKEN provenfix check /path/to/cargo/doc > cargo-report.txt`.
The final line counts broken links, fixes and notes, including
refused rewrites. Use `tail -n 1 cargo-report.txt` to inspect the counts.

Time is dominated by the network: requests to one host are spaced 50 ms apart
and at most eight run at once. A host that asks for a long pause is not asked
again in that run, and its remaining links are listed as `UNVERIFIED`. A second
run of the same folder shortly after the first was rate limited by github.com
in this way, and could verify far fewer links. Results therefore depend on what
servers answer; rate limits never turn into changes.

## Releases

No release has been published yet; [install from source](#install).

The release workflow is set up to build the Linux x86_64 binary on a `v*` tag and
publish it with `SHA256SUMS` and a signed GitHub build provenance attestation.
It has not run yet.

## Roadmap

None of the following exists yet.

- **AI suggestions** for links without proof. Version 1 contains no AI. If added,
  it will be a build feature that is off by default and it will never write to
  the pull request.
- **Opt-in toggles** for owners who run provenfix on their own CI or machines.

### Rules for every toggle

- Denied by default. Each one is a separate, explicit command line flag or
  workflow input, off unless set.
- Never set by a configuration file or anything else in the scanned tree.
- Refused for pull requests from forks.

### Toggle: run repository code

To verify examples, for instance.

- Runs only inside the owner's own CI job, with no extra token scopes, and
  without the token in the environment of the code it runs.
- **Risk:** anyone who can get a commit onto the scanned branch can run any code
  on the runner: read other files and secrets of the job, tamper with the pull
  request, or persist on a self-hosted machine.

### Toggle: reach private hosts

For documentation that links to internal services, for instance over a VPN.

- Takes an explicit allowlist of host names or CIDR ranges. There is no
  "allow everything private".
- Cloud metadata addresses stay blocked whatever the list says, including all of
  `169.254.0.0/16`, `fd00:ec2::254`, `100.100.100.200` and `168.63.129.16`.
- VPN or proxy access goes only through the machine's network and the standard
  proxy environment variables. The tool stores no credentials in any
  configuration. Because a proxy resolves names itself, using one must be part of
  the explicit opt-in.
- **Risk:** anyone who can edit a document can make the job request URLs inside
  the allowed ranges, and internal host names and responses' status codes can
  appear in logs, summaries and pull requests.

## Credits

[lychee](https://github.com/lycheeverse/lychee) is the established fast link
checker; use it if you want broad checking. Its habit of sending an `Accept`
header so that crates.io answers correctly is borrowed here.

provenfix does not build on `lychee-lib`: it needs the private-address guard
applied at DNS resolution and on every redirect hop, and the byte range of each
link so that exactly one URL can be replaced. It uses `reqwest`, following
redirects itself, and `pulldown-cmark` for Markdown positions.

## License

[MIT](LICENSE)
