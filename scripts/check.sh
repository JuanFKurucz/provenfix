#!/usr/bin/env bash
# Run from the repository root for local verification.
set -euo pipefail

run() {
  printf '+ %s\n' "$*" >&2
  "$@"
}

case "${1:-test}" in
  test)
    # The CLI integration tests build the binary used by the Action fixture.
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
    run typos
    run cargo fmt --check
    run cargo clippy --locked --all-targets -- -D warnings
    run cargo test --locked --no-fail-fast
    RUSTDOCFLAGS="-D warnings" run cargo doc --locked --no-deps
    run shellcheck scripts/*.sh
    run node --test website/test-webmcp.mjs
    run bash scripts/demo-offline.sh "$CARGO_TARGET_DIR/debug/provenfix"
    run bash scripts/demo-quality.sh "$CARGO_TARGET_DIR/debug/provenfix"
    run bash scripts/test-pre-commit.sh "$CARGO_TARGET_DIR/debug/provenfix"
    run bash scripts/test-open-pr.sh "$CARGO_TARGET_DIR/debug/provenfix"
    ;;
  supply-chain)
    run cargo deny --locked check
    run cargo audit --deny warnings
    ;;
  release)
    # Ordinary tests allow known benchmark mistakes. A release allows none.
    run cargo test --locked
    run cargo test --locked --test benchmark -- --gate
    ;;
  staged)
    # A pre-commit hook can call this without running another build.
    git diff --cached --check
    git diff --cached --name-only --diff-filter=ACMR -z -- 'scripts/*.sh' |
      while IFS= read -r -d '' file; do
        git show ":$file" | bash -n
      done
    ;;
  *)
    echo 'usage: bash scripts/check.sh [test|supply-chain|release|staged]' >&2
    exit 2
    ;;
esac
