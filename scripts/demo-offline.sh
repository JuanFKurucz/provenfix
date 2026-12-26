#!/usr/bin/env bash
set -euo pipefail

fail() {
  printf 'FAIL: %s\n' "$*" >&2
  exit 1
}

binary=${1:-./target/debug/provenfix}
[[ -f "$binary" && -x "$binary" ]] ||
  fail 'Build provenfix with cargo build --locked or pass the path to an executable.'
[[ "$binary" == */* ]] || binary=./$binary
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/original" "$work/fixture" "$work/expected"

# Keep the input and both expected outputs in the user-facing example.
example() {
  awk -v lang="$1" '
    $0 == "```" lang { copying = 1; next }
    copying && $0 == "```" { exit }
    copying { print }
  ' "$2"
}

example markdown docs/demo.md >"$work/original/guide.md"
example text README.md >"$work/expected.report"
example diff README.md >"$work/expected.diff"
cp "$work/original/guide.md" "$work/fixture/"
sed 's/#Getting_Started/#getting-started/' "$work/original/guide.md" >"$work/expected/guide.md"

printf 'Check (provenfix check)\n'
status=0
"$binary" check "$work/fixture" >"$work/check.report" || status=$?
[[ $status == 1 ]] || fail "expected check to exit 1, got $status"
cat "$work/check.report"
diff -u "$work/expected.report" "$work/check.report" || fail 'report differs from README.md'
diff -r "$work/original" "$work/fixture" || fail 'check changed the fixture'

printf '\nPreview (provenfix fix --dry-run)\n'
"$binary" fix --dry-run "$work/fixture" >"$work/preview.diff" 2>"$work/preview.report" || {
  cat "$work/preview.report" >&2
  fail 'preview failed'
}
cat "$work/preview.diff"
diff -u "$work/expected.diff" "$work/preview.diff" || fail 'patch differs from README.md'
diff -u "$work/check.report" "$work/preview.report" || fail 'preview report differs from check'
diff -r "$work/original" "$work/fixture" || fail 'preview changed the fixture'

printf '\nApply (provenfix fix --write)\n'
"$binary" fix --write "$work/fixture" >"$work/apply.report"
diff -u "$work/check.report" "$work/apply.report" || fail 'apply report differs from check'
diff -r "$work/expected" "$work/fixture" || fail 'apply did not produce exactly the proven repair'

"$binary" fix --dry-run "$work/fixture" >"$work/again.diff" 2>"$work/again.report"
[[ ! -s "$work/again.diff" ]] || fail 'second preview still has a patch'
grep -Fxq 'BROKEN guide.md:3' "$work/again.report" ||
  fail 'the ambiguous link was not marked broken after the repair'
grep -Fxq '  no anchor #ReSign in guide.md' "$work/again.report" ||
  fail 'the ambiguous fragment was not reported after the repair'
printf 'Fixed #Getting_Started. Left #ReSign for review. Second preview is empty.\n'
printf 'Offline repair demo: all checks passed\n'
