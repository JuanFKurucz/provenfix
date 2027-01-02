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
grep -Fxq 'BROKEN guide.md:6' "$work/again.report" ||
  fail 'the escaped link was not marked broken after the repair'
printf 'Fixed #Getting_Started. Left the ambiguous and escaped links for review. Second preview is empty.\n'

# Here the author means signing again. Only the author can make this choice.
printf '\nManual edit: choose #re-sign and replace the escaped fragment with #install-steps.\n'
sed 's/#ReSign/#re-sign/; s/#Install\\_Steps/#install-steps/' "$work/expected/guide.md" >"$work/fixture/guide.md"

status=0
"$binary" check "$work/fixture" >"$work/final.report" || status=$?
cat "$work/final.report"
[[ $status == 0 ]] || fail "expected check to exit 0, got $status"
printf 'check exited %s\n' "$status"
if grep -Eq '^(BROKEN|FIX) ' "$work/final.report"; then
  fail 'the guide still has broken or fixable links'
fi
for finding in 'UNVERIFIED guide.md:4' 'BLOCKED guide.md:5'; do
  grep -Fxq "$finding" "$work/final.report" || fail "missing $finding after the manual edit"
done

status=0
"$binary" check --strict "$work/fixture" >"$work/strict.report" || status=$?
cat "$work/strict.report"
[[ $status == 3 ]] || fail "expected check --strict to exit 3, got $status"
printf 'check --strict exited %s\n' "$status"
printf 'INCOMPLETE (--strict): 1 unverified, 1 blocked, 0 skipped\n' >>"$work/final.report"
diff -u "$work/final.report" "$work/strict.report" || fail 'unexpected strict report'
printf 'Offline repair demo: all checks passed\n'
