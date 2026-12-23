# provenfix

provenfix is a code and documentation quality tool. Its first feature, and so
far its only one, is proven link fixes: it finds broken links in Markdown, MDX
and reStructuredText, and rewrites **only the links whose replacement it can
prove**. Everything else goes into a report. Run it locally, or let its GitHub
Action keep one pull request with the proven fixes open in your repository.

The project was called linkmender. If you used it under that name, update the
command and the `uses:` line, and close any pull request left open from the
`linkmender/fixes` branch: the Action now uses `provenfix/fixes`.

It is deterministic: no heuristics that guess a destination, no AI, and the same
tree with the same server answers gives the same result.

## Contents

1. [Install](#install)
2. [Use](#use)
3. [What counts as proof](#what-counts-as-proof)
4. [GitHub Action](#github-action)
5. [Security model](#security-model)
6. [Limits](#limits)
7. [Performance](#performance)
8. [Releases](#releases)
9. [Roadmap](#roadmap)
10. [Credits](#credits)

## Install

provenfix needs a Rust toolchain with edition 2024 support.

```sh
cargo install --locked --git https://github.com/JuanFKurucz/provenfix
```

Or, from a checkout:

```sh
cargo install --locked --path .
```

## Use

```sh
provenfix check [ROOT]              # report; changes nothing
provenfix fix --dry-run [ROOT]      # unified diff on stdout, report on stderr
provenfix fix [ROOT]                # apply the proven fixes, print the report
```

`ROOT` is a directory and defaults to `.`. Files ending in `.md`, `.markdown`,
`.mdx` and `.rst` are scanned; `.gitignore` and `.ignore` files are respected.
Nothing outside `ROOT` is checked or changed.

`--allow PREFIX`, repeatable, leaves every link starting with `PREFIX` alone.
The prefix is compared with the link as written:

```sh
provenfix check --allow https://intranet.example.com/ --allow ../generated/ docs
```

If `GITHUB_TOKEN` is set it is used for the GitHub API. Without it GitHub allows
60 API requests an hour.

| Command | Exit 0 | Exit 1 | Exit 2 |
| --- | --- | --- | --- |
| `check` | nothing broken or fixable | broken or fixable links | usage or runtime error |
| `fix`, `fix --dry-run` | finished | not used | usage or runtime error |

`git apply` accepts the dry-run diff when run from `ROOT`.

### Reading a report

| Label | Meaning |
| --- | --- |
| `FIX` | A replacement is proven. The line below it is the evidence. |
| `BROKEN` | 404 or 410, no connection, redirect loop, missing file or missing anchor, and no proof of a replacement. |
| `UNVERIFIED` | Inconclusive: other error status, timeout or rate limit. Does not fail `check`. |
| `BLOCKED` | The security policy refused to request it. Does not fail `check`. |
| `NOTE` | Works, but deserves a look, for example a permanent redirect that was refused. |

## What counts as proof

Only the bytes of the URL are replaced. Line endings, byte order mark, quoting
and the rest of the file stay as they are. A link written with escapes or HTML
entities is reported, never rewritten.

### Permanent redirect

Every hop is 301 or 308 and the last answer is 200. Refused when:

- the link has a `#fragment` (the new page is not proven to keep it);
- the target is the site root, or a parent of the original path;
- the target looks like a sign-in or error page;
- any hop goes from `https` back to `http`;
- the target adds or changes query parameters;
- the target contains characters that could change the document's structure.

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
`#getting-started`. A renamed heading is not guessed.

## GitHub Action

```yaml
name: provenfix
on:
  schedule:
    - cron: "23 5 * * 1"
  workflow_dispatch:
permissions:
  contents: write        # push the provenfix/fixes branch
  pull-requests: write   # open or update the pull request
jobs:
  links:
    runs-on: ubuntu-24.04
    timeout-minutes: 30
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: JuanFKurucz/provenfix@<full commit SHA> # pin the commit you reviewed
```

Also enable **Settings → Actions → General → Allow GitHub Actions to create and
approve pull requests**.

| Input | Default | Meaning |
| --- | --- | --- |
| `path` | `.` | directory to scan, inside the workspace |
| `allow` | empty | URL prefixes to leave alone, one per line |
| `dry-run` | `false` | `true` writes the diff to the job summary and changes nothing; `contents: read` is then enough |
| `token` | `github.token` | used for the API, the push and the pull request |

Behaviour:

- There is at most one pull request, from the branch `provenfix/fixes`. Its
  body lists each changed link with the evidence, followed by the other
  findings. The branch is rebuilt from the base on every run, so commits added
  to it by hand are overwritten.
- GitHub does not start other workflows for pull requests opened with
  `github.token`. If required checks must run, close and reopen the pull request
  or pass a token of your own.
- The action runs on `schedule`, `workflow_dispatch` and `push` only, and only
  on github.com. Check out a branch, not a tag or a commit.
- It builds provenfix from source on the runner (Linux).

## Security model

Documentation is untrusted input, and so is every server it links to.

- Nothing from the scanned tree is executed, and no setting is read from it.
- Only public addresses are contacted. Private, loopback, link-local, cloud
  metadata and reserved ranges are refused, for literal addresses, for DNS
  answers and on every redirect hop. Environment proxies are ignored.
- The GitHub token is sent by the binary to `https://api.github.com` only.
- Symlinks cannot lead a read or a write outside the root.
- Timeouts, size limits, redirect limits and per-host concurrency limits apply.
- The crate forbids `unsafe` code.

The threat model and the residual risks are in [SECURITY.md](SECURITY.md). The
most important one: whoever controls a linked domain can issue a permanent
redirect. **Read the pull request before merging it.**

## Limits

- Anchors are verified only in Markdown files inside the tree. Anchors on web
  pages are not checked. Anchor rules follow GitHub's, plus explicit `{#id}` and
  HTML `id`/`name`; other generators may differ, and anchors produced by
  includes or components are invisible.
- In reST only `http` and `https` links are checked.
- A missing target of a link starting with `/` is not reported, because it is
  usually a route of the published site. A missing relative `.html` target with
  no Markdown source is listed as `UNVERIFIED` for the same reason.
- Relative links that only work in the published site, such as into a sibling
  book that is not in the tree, are reported as broken. They are never changed.
- Plain-text URLs followed directly by `<`, `{` or a non-ASCII letter, or
  containing `*` or `$`, are treated as templates and skipped.
- A server that answers 200 for missing pages is believed.
- A permanent redirect from a "latest" alias to a numbered version would be
  applied. Use `--allow` for such links.
- Links into private repositories answer 404 on github.com and are reported as
  broken.
- Name resolution failures count as broken, so a run on a machine with broken
  DNS reports many.
- Documents over 2 MiB or not in UTF-8 are skipped and listed.
- No proxy support, no GitHub Enterprise Server, no configuration file.
- The action does not close its pull request when nothing is left to fix.
- Developed and tested on Linux. Windows and macOS builds are untested.

## Performance

One measurement, on the `doc` folder of
[rust-lang/cargo](https://github.com/rust-lang/cargo) at commit `188274c`
(158 documents scanned, 5962 links, 4219 distinct external URLs, no token):
a cold `check` took 711 s, about 6 URLs a second. Most of those URLs are on
github.com.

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
It has not run, because GitHub Actions is disabled for this repository.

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
