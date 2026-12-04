# Contributing

## Principles

1. **No proof, no change.** A new fix rule must state what evidence it needs,
   print that evidence, and have tests for the cases it refuses.
2. **Nothing from the scanned tree is executed or trusted**, and nothing in it
   can switch behaviour on.
3. **Small.** No options without a user who needs them.

## Checks

CI runs these; run them before opening a pull request.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
shellcheck scripts/*.sh
bash scripts/test-open-pr.sh target/debug/linkmender
cargo deny --locked check
cargo audit --deny warnings
```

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
| `src/fix.rs` | applying edits and diffs |
| `src/report.rs` | findings and their text form |
| `action.yml`, `scripts/` | the GitHub Action |

## Dependencies

From crates.io only. Say in the pull request why a new one is worth it.

## Updating pinned actions

Replace the commit SHA and the version comment together, taking the SHA from the
action's own release tag.
