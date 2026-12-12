#!/usr/bin/env bash
# Run with bash scripts/demo-quality.sh [path/to/provenfix].
set -euo pipefail

fail() {
  printf 'FAIL: %s\n' "$*" >&2
  exit 1
}

binary=${1:-./target/debug/provenfix}
[[ -f "$binary" && -x "$binary" ]] ||
  fail 'Build provenfix with cargo build --locked or pass the path to an executable.'
[[ "$binary" == /* ]] || binary="$PWD/$binary"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

expect() {
  local expected=$1 status=0
  shift
  printf '\nprovenfix quality %s\n' "$*"
  report=$("$binary" quality "$@" 2>&1) || status=$?
  printf '%s\n' "$report"
  [[ $status == "$expected" ]] || fail "expected exit $expected, got $status"
}

(
  cd "$work"
  local_vars=$(git rev-parse --local-env-vars)
  while IFS= read -r key; do unset "$key"; done <<<"$local_vars"
  export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ALLOW_PROTOCOL=file
  git init -q --template=

  printf '{"enabled": }\n' >example.json
  printf '# Guide\n\n### Setup\n' >guide.md
  git add -- example.json guide.md
  expect 1
  [[ "$report" == *JSON001* && "$report" == *HDG001* ]] ||
    fail 'expected invalid JSON and a skipped heading level'

  expect 1 --only JSON001 --fail-on error
  [[ "$report" == *JSON001* && "$report" != *HDG001* ]] ||
    fail 'expected only the JSON error'
  expect 1 . --only HDG --fail-on warning --format json
  [[ "$report" == *'"HDG001"'* && "$report" != *JSON001* ]] ||
    fail 'the heading filter should exclude the JSON file'
  expect 0 --only HDG001 --fail-on never --format sarif
  [[ "$report" == *'"runs"'* && "$report" == *'"HDG001"'* ]] ||
    fail 'expected the heading finding in SARIF even with --fail-on never'
  printf '\nReject an invalid threshold with exit 2.\n'
  expect 2 --fail-on invalid

  printf '\nFix the JSON value and use an H2 in the working tree.\n'
  printf '{"enabled": true}\n' >example.json
  printf '# Guide\n\n## Setup\n' >guide.md
  expect 0 --fail-on warning
  expect 1 --staged
  [[ "$report" == *JSON001* && "$report" == *HDG001* ]] ||
    fail 'the staged files should still have both findings'

  printf '\nStage both fixes.\n'
  git add -- example.json guide.md
  expect 0 --staged --fail-on warning
  printf 'Offline quality demo: all checks passed\n'
)
