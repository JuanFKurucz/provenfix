# provenfix

provenfix is a code and documentation quality tool. It finds broken links in
Markdown, MDX and reStructuredText, and looks for proof of the new address before
it rewrites one. The optional `quality` command checks source and documentation
offline and changes nothing.
It can still make a wrong edit, so read the diff before you apply it.

Guides and real examples: <https://juanfkurucz.com/provenfix/>

There is also a GitHub Action that keeps one pull request with the fixes open. So
far it has run on GitHub only in our own test repository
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
`.mdx` and `.rst` are scanned; `.gitignore` and `.ignore` files are respected, also
those of the folders above, up to the top of the repository. The rules of an
ignore file over 2 MiB are not used.
Local targets outside the tree are never opened as files or changed.

Provenfix checks `LICENSE`, `LICENCE`, `COPYING` and `NOTICE` files but never edits
them. Only files with one of the extensions above are read: `LICENSE.md` is
checked, a bare `LICENSE` is not. The names ignore case and the last extension,
and can also end in `-`, `.` or `_` followed by more text, as in
`LICENSE-MIT.md`. `UNLICENSE`, `NOTICES` and names such as
`THIRD-PARTY-NOTICES`, `ThirdPartyNotices` or `third_party_licenses` are
protected too, but only without more text.

The same rule applies to files under `vendor`, `third_party`, `third-party` or
`node_modules`, in any case. Only folders below `ROOT` count. The report shows the suggested
replacement and the reason for leaving the link alone. It does not count the
link as fixable.

`--allow PREFIX`, repeatable, leaves every link starting with `PREFIX` alone.
The prefix is compared with the link as written:

```sh
provenfix check --allow https://intranet.example.com/ --allow ../generated/ docs
```

`--time-limit MINUTES`, 15 by default, is the time after which `check` and
`fix` start no new request. The run then ends within half a minute and prints
its report: links not checked yet are `UNVERIFIED`, and a `CUT SHORT` line says
how many addresses were not fully checked. A link that is known to be broken stays
`BROKEN`, and its reason says that the search for a repair was cut. Repairs found
until then are kept. `check --strict` does not exit 0 after such a run. With
`--staged` no web address is requested, so the option does nothing.

If `GITHUB_TOKEN` is set it is used for the GitHub API. Without it GitHub allows
60 API requests an hour.

Exit codes:

| Command | 0 | 1 | 2 | 3 |
| --- | --- | --- | --- | --- |
| `check` | no `FIX` and no `BROKEN` | a `FIX` or a `BROKEN` | wrong use, or an error | not used |
| `check --strict` | the same, nothing is `UNVERIFIED`, `BLOCKED` or `SKIPPED`, documents were found, and the time limit stopped no request | a `FIX` or a `BROKEN` | wrong use, or an error | no `FIX` or `BROKEN`, but something could not be checked, no documents were found, or the time limit stopped a request |
| `fix`, `fix --write` | finished, also when broken links are left | not used | wrong use, or an error | not used |
| `quality` | no finding that fails | a finding that fails | wrong use, or an error | not used |
| `install-hook` | the hook is installed | not used | wrong use, an existing hook, or an error | not used |

For CI, `check --strict` also prints an `INCOMPLETE` line with counts of
unverified links, blocked requests and skipped documents when any occur.
It exits 3 in that case unless broken or fixable links take priority (exit 1).
If `check` finds no documents in the working tree, it warns and exits 0.
With `--strict` it exits 3.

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
| `BROKEN` | 404 or 410, a host name that is not found, missing file or missing anchor, and no replacement that can be applied safely. |
| `UNVERIFIED` | Inconclusive: other error status, timeout, a failed connection or TLS, rate limit, a redirect loop or a redirect without a usable address, a replacement that did not pass all checks, a missing file that `.gitignore` excludes, or an anchor that may exist: in something that may be a comment, in a page that includes another one, or made by a site generator. Allowed by default. The last line counts them. |
| `BLOCKED` | The security policy refused to request it. Allowed by default. |
| `NOTE` | Answers, but deserves a look, for example a permanent redirect that was refused, or a 202 without the page. |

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
1 files, 5 links, 1 distinct external URLs: 1 fixable, 2 broken, 1 unverified (0 uncertain repairs), 1 blocked, 0 notes, 0 files skipped; unverified links fail only with check --strict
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
with a repair that passes the checks blocks the commit. Review the report, edit the link, stage your
correction and commit again. Provenfix never edits or stages files in
this mode. It reads both the source and the target from Git's index, so
an unstaged fix cannot hide a broken commit.

- By default only added, modified or renamed regular documents are checked.
  Add `--incoming` to catch a deleted file or changed heading that breaks a
  link in an unchanged page. With `--incoming`, changed and unchanged pages
  share MyST labels. Only labels in the index count. A label cannot excuse
  a broken link to a heading in a file that exists.
  Run `provenfix check` for a complete working-tree scan and external URLs.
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
below. A rule can still be wrong, as the [limits](#limits) say.

Only the bytes of the URL are replaced. Line endings, byte order mark, quoting
and the rest of the file stay as they are. A link written with escapes, HTML
entities or an unquoted HTML attribute is reported, never rewritten.

### Permanent redirect

Every hop is 301 or 308 and the last answer is 200. Refused when:

- any hop changes the host, apart from adding or removing `www.`, or changes
  the port. Each scheme can use its default port;
- the path changes. Only letter case, slashes at the ends, `index.html` and
  `.html` may differ;
- the original link or any redirect contains a `#fragment`;
- the target looks like a sign-in or error page;
- any hop goes from `https` back to `http`;
- the target adds, removes or changes query parameters;
- the target contains characters that could change the document's structure.

A refused redirect is listed as `NOTE`. If the host, port or path is in doubt,
the new address is shown so you can check it and change the link by hand.
When only the path is in doubt, an `http` link can still get `https` by the
next rule.

A link to a page that a temporary redirect takes to the front page of the same
site is a `NOTE` too, and is never rewritten: the page may be gone.

### `http` to `https`

Both are fetched. Either both end at the same `https` address with 200, or both
answer 200 directly with identical, non-empty bodies. Only the scheme changes.
A permanent redirect to another site is never such proof. If both end at another
path of the same site, the evidence says so and asks you to check that address.

### GitHub renames

For a `github.com` link that answers 404 or redirects to another repository or
branch:

- the API reports the repository under a new owner or name; or
- the link names a branch, and the API redirects that branch to the current
  default branch.

The rewritten link must then answer 200 directly. A branch that is merely
missing proves nothing. The rest of the link, including `#L10`, is kept.

A link to a GitHub user that answers 404 stays `BROKEN`, with a hint: the old name
does not prove who has the new one.

### Heading anchors

A relative link to a Markdown file (or `#anchor` within one) names an anchor the
file does not have, and **exactly one** anchor in it has the same letters and
digits: `#Getting_Started` becomes `#getting-started`. Case and most signs do not
count, but `+`, `#`, a minus before a number and a sign between two numbers do,
so `C++` is not `C`, and `1.2` is not `12`. A renamed heading is not guessed.

## GitHub Action

So far the Action has run on GitHub only in our own test repository
([#1](https://github.com/JuanFKurucz/provenfix/issues/1)): a preview, a run that
opened a pull request, and a run with nothing new. The other cases are tested on
a local repository, with a stand-in for `gh`.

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
its own limit, `time-limit`, of 15 minutes. Keep the job limit well above it: a job
that GitHub stops leaves no report. If a run that maintains the pull
request reaches `time-limit` while that pull request is open, it fails and leaves the
pull request as it is. Then raise both limits. A preview does not fail because of it.

| Input | Default | Meaning |
| --- | --- | --- |
| `path` | `.` | directory to scan, inside the workspace |
| `allow` | empty | URL prefixes to leave alone, one per line |
| `dry-run` | `true` | `true` previews the diff with `contents: read`. Only `false` enables PR updates. Both values ignore case. Empty or invalid input stops the run before it changes files or calls GitHub. |
| `time-limit` | `15` | minutes after which no new request starts, from 1 to 1440 |
| `token` | `github.token` | used for the API, the push and the pull request |

Behaviour:

- There is at most one pull request, from the branch `provenfix/fixes`. Its
  body lists each changed link with the evidence, followed by the other
  findings. The Action rebuilds the branch from the base. Avoid committing
  to it by hand. If the open PR targets another base, the run stops before
  changing files or the remote. The repair commit records the old addresses.
  When a run finds no fixes, it closes the PR and leaves the branch in place
  if all those addresses have disappeared from tracked documents under
  `path`, even if a site is down. The run must scan at least one document.
  Skipped files, blocked requests, missing totals or a time limit reached
  still prevent closure. If an earlier
  address remains without a fix, the run fails and leaves the PR and branch
  unchanged. Even an example in a document can keep the PR open.
  If an older commit has no record of the old addresses and there are no
  fixes, the run fails and leaves the PR and branch unchanged. Review the
  PR and close it by hand.
  With no open PR and no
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

- Nothing from the scanned tree is executed, and it has no
  settings for provenfix. The settings of a site generator, also those in the
  folders above up to the top of the repository, and at least one, are only searched for words
  that change its anchors.
- Only public addresses are contacted. Private, loopback, link-local, cloud
  metadata and reserved ranges are refused, for literal addresses, for DNS
  answers and on every redirect hop. Environment proxies are ignored.
- The binary sends the GitHub token to `https://api.github.com` only, and only
  for its own lookups. Links in documents are checked without it.
- Symlinks that lead outside the root are not followed. [SECURITY.md](SECURITY.md#residual-risks)
  names the limit: a program that changes the folder during the run.
- Timeouts, size limits, redirect limits and per-host concurrency limits apply.
  A port of a host that leaves ten requests in a row without an answer gets no new one,
  unless a request already sent is answered after all. A host that answers 429 ten times
  in a row is paused, for an hour at most. A host that has given no other answer is paused
  as soon as one link has used its retries. Requests that are under way then, up to seven,
  are not stopped. The links that this leaves unchecked are `UNVERIFIED`. When only
  `https` does not answer, `http` links are still checked, and a `NOTE` names those whose
  `https` address was not asked for because of this.
- The crate forbids `unsafe` code.

The threat model and the residual risks are in [SECURITY.md](SECURITY.md). The
most important one: whoever controls a linked domain can issue a permanent
redirect. **Read the pull request before merging it.**

## Limits

- A repair is made only in plain text. Before the link and in its paragraph
  there may be nothing that provenfix does not know as plain Markdown, such as
  HTML tags, comments, braces, `:::`, `$$`, tabs, a line that starts with
  another sign, or a paragraph that is one word with a sign in it, such as
  `[code]`, or has only upper case, such as `BEGIN SAMPLE`. A link in a
  footnote, a link without a text and a page with `draft: true` or the like are
  left alone too. The link has to be written as
  `[text](address)` or `[text](address "title")`, up to its `)`, or as a
  definition `[name]: address` that a link in plain text uses. In reST the link
  has to be in text at the margin or in a `.. _name: address` target. Any other repair is
  listed as `UNVERIFIED`, with the replacement and the reason. A link that is
  never edited, such as `<a href=#name>`, stays `BROKEN`, unless the link itself
  may work, for example on a site that may use Hexo.
- If the link text shows its own web address, provenfix leaves the link
  alone. The text can omit the scheme or the final slash. This also
  protects a shared Markdown definition or a reST target whose name
  shows the address. Such a link is `UNVERIFIED`, even if the old address
  is gone. Local links are checked as usual.
- An address that starts with `//` is listed as `UNVERIFIED` and not requested.
  Hooks do not check web links, so they do not list it. In reST it is not read.
  Names reserved for examples, such as `//example.com`, are left out.
- A redirect can change a link with other text or a bare address in reST,
  even in a sentence about the old address.
- In reST, if any link must keep its address, the links with a name and the same
  address keep it too, because a name with two addresses breaks other links. So
  do they if the page gives the name an address in another place, or if it has a
  link whose name cannot be read with certainty, such as one with a backslash.
- A generated page with no mark to identify it may be edited.
- A broken link can pass a check without `--strict`. If a replacement is found
  but the page has something that is not known, such as an HTML tag or a
  comment, only the repair is in doubt, and the link is `UNVERIFIED`. A link
  without a replacement, such as `#gone`, has no repair to refuse, and is
  normally `BROKEN` on the same page.
- An anchor is repaired only if all of its page is plain in that sense, one
  heading has those words and no other sign, and the wanted name has only ASCII
  letters, digits, `-` and `_`, differs in more than upper and lower case and is
  not in the text of the page. It is never repaired when the path starts with
  `/`, when the page may be a part of others (`_name.md`, or in a folder such as
  `includes`, `partials`, `snippets` or `reusables`), in a link to its own page
  on a Sphinx site, or on a site that may use Hexo.
- Some things leave no sign, and a repair there can be wrong: a page that is
  included by another one in a way that provenfix does not know, a sample that
  only words around it mark as one, and a site with its own rules for anchors
  whose settings are not in a known file.
- On Windows, a link whose file name has the wrong upper or lower case may pass as
  good, although it is broken on GitHub and on Linux. Nothing is edited.
- Anchors are verified only in Markdown files inside the tree. Anchors on web
  pages are not checked. Anchor rules follow GitHub's, plus explicit `{#id}` and
  HTML `id`/`name`; other generators may differ, and anchors produced by
  includes or components are invisible. A missing anchor on a page that shows a
  component imported from another file is `UNVERIFIED`.
- HTML `id`, `name`, `href` and `src` values are read with or without quotes,
  with character references decoded. JSX is not parsed: when anything outside
  code looks like an `id` or `name` attribute and cannot be read, such as
  `id={anchor}`, no anchor repair is proposed for that page, and its missing
  anchors are listed as `UNVERIFIED`. After an HTML tag or a brace, plain text
  such as `name = value` counts as one too. Such an id can
  be missed, and a working link to it is then listed as `BROKEN`, for example
  between two backticks that are in the attributes of one tag, or after three
  backticks in raw HTML, such as in `<pre>`. Ids set in other ways,
  such as `{...props}` or inside a component, are not seen.
- A link between two `highlight` tags of Jekyll or Hugo is probably in a code
  sample, and a Markdown link in the description of an image is shown as text.
  One in an `import` or `export` of MDX may be only a string, if the statement
  starts the page or comes after an empty line. It counts up to the next empty
  line. What looks like a link between `$` or `$$` signs may be part of a formula.
  None of these is changed, and it is listed as `UNVERIFIED` if it does not
  work. A definition that only an image description uses is treated in the same
  way if it is a local address with an anchor. Any other definition is checked
  like other links.
  A missing anchor of a page that seems to include another document is
  `UNVERIFIED` too, also when the include is only shown in a code sample.
- The content of `<script>`, `<style>`, `<textarea>` and `<title>` is not read
  for links when the end of the element is certain. When it is not, for example
  when prose only names the tag, the links that follow are reported and never
  rewritten. In MDX only the lower-case names are these elements.
- In MDX, comments that start an expression, `{/* ... */}` and `{// ...}`, are
  ignored, except a heading id written as `{/* #id */}`. Links between other
  `/*` and `*/` pairs, and in such comments after an open quote or an apostrophe, are
  reported and never rewritten. An unclosed comment is read as text. An anchor
  found only in what is taken for a comment is listed as `UNVERIFIED`, and so is
  a link whose web address has `{/* ... */}` in it, which is not requested.
- In reST only `http` and `https` links are checked, and not an address with a
  backslash before it, as in `\http://example.net/ns`.
- Some links are `UNVERIFIED` when their file is not found: paths that start with
  `@site/`, `@/`, `~/` or `~@/`, because they may start at the folder of a site,
  and paths into a submodule that is not checked out, if `.gitmodules` is in the
  scanned folder. So is a link of an issue or pull request template to another
  file, when the file or its anchor is not found from its own folder, because
  GitHub shows the template at another address. Its repair is not suggested either.
- In a check of a folder, every link that leaves it through a symlink is `UNVERIFIED`. A
  symlink with an absolute target stays inside only if it names the folder by its
  real path. On Windows such a symlink may always count as leaving. A
  `.gitignore` or `.ignore` file behind a symlink that leaves is not used and is
  listed as `SKIPPED`, and above the scanned folder no symlink is followed.
- MyST, the Markdown of Sphinx, finds a label such as `(size-rule)=` in any page of
  the site, and upper and lower case do not count. A link such as `[x](size-rule)` to a
  label of a scanned page is `UNVERIFIED`, because GitHub does not know these labels. A
  file with that name is still the target. A link such as `[x](#size-rule)` to a label of
  another page is `BROKEN`, although it works between the pages of a MyST site:
  provenfix does not know which pages belong to the site, and a README seldom does. No
  such link is repaired; a heading that may be right is named in the reason. A label in
  a page that is not scanned is not seen, and with `--staged` not every page is read. A
  label in reST, in a code fence, or behind the mark of a list or a quote is not seen
  either, also when MyST shows the fence as a note. The link is then checked as if there
  were no label.
- On a site whose settings are found, `../b/` in `a.md` may be the address of
  `b.md`. Such a link is `UNVERIFIED` if that file is there, and `BROKEN` if not.
  From a page at the top of the scanned folder it leaves that folder, so it is
  `UNVERIFIED` even without `b.md`.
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
- URLs in reST tables, and those shown as text in a heading, are reported and
  never rewritten: a longer URL could break the table, and a changed one moves
  the anchor of the heading.
- Web addresses with `{`, `}`, `<` or `>`, or with `%7B` or `%7D` before the
  query, are templates. So are addresses with a path segment starting
  with `YOUR_` or `YOUR-`. A segment named `VERSION` counts only if followed
  by `/`. A file named `VERSION` is checked.
  `localhost`, `example.com`, `example.net`, `example.org` and names under
  them or ending in `.test`, `.example` or `.invalid` are examples.
  Templates and examples are never requested, reported or changed.
  Other forms, such as `/users/:id` or `/users/$ID`, are checked as usual.
- A host without a dot, as in `http://jenkins/`, is a name of a local network. A
  link to one is not requested, and it is listed as `UNVERIFIED`. `www`, and the `https` of
  `https://https://`, are taken for mistakes and are checked.
- A server that answers 200 for missing pages is believed.
- Links into private repositories answer 404 on github.com and are reported as
  broken.
- Name resolution failures count as broken. Without a working connection, when
  no name can be looked up, links are still listed as `BROKEN`.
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
add it to a draft release with `SHA256SUMS` and a signed GitHub build provenance
attestation. A maintainer publishes the draft. No tag has started it yet.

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
