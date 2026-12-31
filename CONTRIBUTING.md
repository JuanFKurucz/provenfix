# Contributing

## Principles

1. **No proof, no change.** A new fix rule must state what evidence it needs,
   print that evidence, and have tests for the cases it refuses.
2. **Nothing from the scanned tree is executed or trusted**, and nothing in it
   can switch behaviour on.
3. **Small.** No options without a user who needs them.

## Checks

Run the card verification command from the checkout root before merging.
Use Linux with stable Rust (1.88 or newer),
rustfmt, Clippy, Bash, Git, Node.js, ShellCheck, [typos](https://github.com/crate-ci/typos)
1.53 and symlink support.

```sh
bash scripts/check.sh
```

This runs the spelling check, formatting, Clippy, tests, rustdoc with warnings denied, ShellCheck,
the offline demo, real commits in a temporary repository and the Action test
against a local Git remote. With locked crates already cached, set
`CARGO_NET_OFFLINE=true` for this job. Give concurrent
worktrees separate `CARGO_TARGET_DIR` directories or use the default `target`.

Run dependency verification separately from the same checkout before merging.
It requires cargo-deny, cargo-audit and access to current advisory data.

```sh
bash scripts/check.sh supply-chain
```

GitHub Actions runs both commands on every pull request and on `main`. A pull
request from outside the project waits for a maintainer, who reads it before
allowing the run. Before merging, verify that the run and the independent review
belong to the current head of the pull request. The label `try-action`
on a pull request runs the Action with its default preview on a page made for
the trial. It also runs `bash scripts/check.sh release`, which requires zero
wrong edits and zero false alarms in the benchmark. It creates no release.
It runs the code of that pull request, so read it first. The label does nothing
on a pull request from a fork. To run it again, remove the label and add it back.

Show what a change does before and after it, in the text of the issue or the pull
request: real output, measurements, a screenshot or a short animation. Do not add
these files to the repository. The templates have a section for them. Report a
security weakness in private, as [SECURITY.md](SECURITY.md) says.

For a quick pre-commit check, run `bash scripts/check.sh staged` directly
or call it from an existing hook. It checks staged whitespace and parses
staged Bash scripts. It does not install hooks or replace either CI job.

The [Provenfix hook](README.md#git-pre-commit-hook) checks document links.
Test it independently with `bash scripts/test-pre-commit.sh target/debug/provenfix`
after `cargo build --locked`. The fixture uses its own Git configuration.

Tests use local mock servers. `Options::allow_loopback_for_tests` lets them
reach loopback; the command line has no way to set it. Tests must not depend on
the public internet.

`unsafe` code is forbidden. Public items need documentation.

## Layout

| Path | Role |
| --- | --- |
| `src/extract.rs` | links and their byte ranges in Markdown, MDX and reST |
| `src/anchors.rs` | heading anchors and the single-candidate rule |
| `src/net.rs` | the only network code: address guard, redirects, retries, limits |
| `src/prove.rs` | external fix rules |
| `src/check.rs` | tree walk, local links, orchestration |
| `src/check/index.rs`, `src/hook.rs` | Git index reads and hook installation |
| `src/quality/` | offline checks, rule selection and report formats |
| `src/fix.rs` | applying edits and diffs |
| `src/report.rs` | findings and their text form |
| `action.yml`, `scripts/` | the GitHub Action |
| `website/` | the homepage, the guides and the reference |

## Dependencies

From crates.io only. Say in the pull request why a new one is worth it.

The JSON checker uses Serde's visitor API to detect duplicate keys before
they collapse into one map entry. The direct dependency uses the same
version already locked for the rest of the build.

## The website

`website/` is the source of https://juanfkurucz.com/provenfix/. From the
repository root, with Python 3.12 or newer in a virtual environment:

```sh
pip install --only-binary :all: --require-hashes -r website/requirements.txt
cargo build --locked
python website/reference.py target/debug/provenfix
mkdocs build -f website/mkdocs.yml -d /tmp/site
```

Run `reference.py` again after a change to `--help`, `--list-rules`,
`action.yml`, or the limits and the security model in the README. A change to
`theme/home.html` needs the same change in `home.md`, and `llms.txt` lists every
page. The build stops when a Markdown link in `pages/` leads to no page or
heading. It does not check the links of the homepage. Nothing publishes the site
by itself: the built files go into the branch `gh-pages` by hand.

## Updating pinned actions

Replace the commit SHA and the version comment together, taking the SHA from the
action's own release tag.
