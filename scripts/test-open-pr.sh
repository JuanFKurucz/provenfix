#!/usr/bin/env bash
# Exercises open-pr.sh against a local bare repository and a stand-in for `gh`.
# Nothing leaves the machine. Usage: scripts/test-open-pr.sh path/to/linkmender
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
[[ -f $1 && -x $1 ]] || { echo "Missing executable: $1" >&2; exit 1; }
binary=$(realpath -- "$1")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Keep a lane or hook's Git environment out of the temporary checkout.
cd "$work"
local_vars=$(git rev-parse --local-env-vars)
while IFS= read -r key; do unset "$key"; done <<<"$local_vars"
export HOME="$work/home" GIT_CONFIG_NOSYSTEM=1 GIT_ALLOW_PROTOCOL=file
export GIT_CONFIG_GLOBAL="$HOME/.gitconfig"
mkdir -p "$HOME" "$work/bin" "$work/tmp" "$work/checkout/docs"
git config --global url."file://$work/remote.git".insteadOf https://github.com/o/r.git
git config --global user.name test
git config --global user.useConfigOnly false
git init --quiet --bare "$work/remote.git"

cat >"$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
echo "$*" >>"$GH_LOG"
case "$1 $2" in
  'api --method')
    [[ "$*" == 'api --method GET --paginate repos/o/r/pulls -f state=open -f head=o:linkmender/fixes --jq '* ]]
    # A same-owner fork with the same branch name must be ignored.
    printf '2\trelease\tlinkmender/fixes\to/fork\n'
    if [ -f "$GH_STATE" ]; then
      cat "$GH_STATE"
    fi
    ;;
  'pr create') printf '1\tmain\tlinkmender/fixes\to/r\n' >"$GH_STATE" ;;
  'pr edit') [ "$3" = 1 ] && [ -f "$GH_STATE" ] ;;
  'pr close')
    [ "$*" = 'pr close 1 --repo o/r' ]
    rm "$GH_STATE"
    ;;
  *) exit 1 ;;
esac
EOF
chmod +x "$work/bin/gh"

cd "$work/checkout"
git init --quiet --initial-branch=main
printf '# One Two\r\n\r\n[x](#One_Two) @someone\r\n' >docs/a.md
git add --all
git -c user.email= commit --quiet --message start

export PATH="$work/bin:$PATH" LINKMENDER="$binary"
export GITHUB_SERVER_URL=https://github.com GITHUB_REPOSITORY=o/r
export GITHUB_EVENT_NAME=schedule GITHUB_WORKSPACE="$work/checkout"
export RUNNER_TEMP="$work/tmp" GITHUB_STEP_SUMMARY="$work/summary.md"
export GH_TOKEN=test-token GH_LOG="$work/gh.log" GH_STATE="$work/gh.state"
export INPUT_PATH=. INPUT_ALLOW="" INPUT_DRY_RUN=false

fail() {
  echo "FAIL: $*" >&2
  exit 1
}
run() {
  bash "$here/open-pr.sh" >"$work/out.log" 2>&1
}
reset() {
  git checkout --quiet --force main
}
only_lookup() {
  [ "$(wc -l <"$GH_LOG")" -eq 1 ] && grep -q '^api --method GET ' "$GH_LOG"
}

[ "$(command -v gh)" = "$work/bin/gh" ] || fail "local gh stand-in is missing from PATH"

GITHUB_EVENT_NAME=pull_request run && fail "accepted a pull_request event"
GITHUB_SERVER_URL=https://example.test run && fail "accepted another server"
INPUT_DRY_RUN=typo run && fail "accepted an invalid dry-run setting"
INPUT_PATH=.. run && fail "accepted a path outside the workspace"
mkdir "$work/outside"
ln -s "$work/outside" "$work/checkout/docs/up"
[[ -L docs/up ]] || fail "this test requires symlink support"
git add --all && git -c user.email= commit --quiet --message link
INPUT_PATH=docs/up run && fail "followed a symlink out of the workspace"

INPUT_DRY_RUN=true run || fail "dry run failed: $(cat "$work/out.log")"
git diff --quiet || fail "dry run wrote files"
grep -q '^    +\[x\](#one-two)' "$GITHUB_STEP_SUMMARY" || fail "dry run summary lacks the diff"
[ ! -e "$GH_LOG" ] || fail "dry run called gh"

# The preview fails visibly without passing repository text through the log.
cat >"$work/bin/broken" <<'EOF'
#!/usr/bin/env bash
printf 'error: cannot read docs/missing.md\rsecond part\n' >&2
exit 2
EOF
chmod +x "$work/bin/broken"
: >"$GITHUB_STEP_SUMMARY"
INPUT_DRY_RUN=true LINKMENDER="$work/bin/broken" run && fail "failed preview passed"
grep -q 'exit code 2' "$work/out.log" || fail "failed preview not reported"
grep -Fxq '    error: cannot read docs/missing.md second part' "$GITHUB_STEP_SUMMARY" ||
  fail "missing or unquoted preview diagnostic"
grep -Fq 'docs/missing.md' "$work/out.log" && fail "preview diagnostic printed to log"
git diff --quiet || fail "failed preview wrote files"
[ ! -e "$GH_LOG" ] || fail "failed preview called gh"
[ -z "$(git -C "$work/remote.git" branch --list)" ] || fail "failed preview pushed a branch"

GIT_TRACE=1 run || fail "run failed: $(cat "$work/out.log")"
grep -q 'built-in: git push' "$work/out.log" || fail "push attempts are missing from Git trace"
grep -q 'pr create' "$GH_LOG" || fail "no pull request created"
git -C "$work/remote.git" show linkmender/fixes:docs/a.md >"$work/pushed.md"
printf '# One Two\r\n\r\n[x](#one-two) @someone\r\n' >"$work/expected.md"
cmp -s "$work/expected.md" "$work/pushed.md" || fail "unexpected content pushed"
grep -q '^      + #one-two' "$RUNNER_TEMP/linkmender-body.md" || fail "body lacks the fix"
grep -q 'only anchor' "$RUNNER_TEMP/linkmender-body.md" || fail "body lacks the evidence"
grep -q 'test-token' "$work/out.log" "$GITHUB_STEP_SUMMARY" "$GH_LOG" && fail "token printed"

reset
run || fail "second run failed: $(cat "$work/out.log")"
grep -q 'already up to date' "$work/out.log" || fail "pushed an identical branch again"
[ "$(grep -c 'pr create' "$GH_LOG")" = 1 ] || fail "opened a second pull request"
grep -q 'pr edit 1' "$GH_LOG" || fail "did not update the pull request"

run && fail "ran on the managed branch"
git checkout --quiet --detach
run && fail "ran on a detached head"

reset
remote_head=$(git -C "$work/remote.git" rev-parse refs/heads/linkmender/fixes)
mismatched_pr=$'1\trelease\tlinkmender/fixes\to/r'
printf '%s\n' "$mismatched_pr" >"$GH_STATE"
# Make the next repair differ from the remote so an unguarded run would push.
printf '\r\nMore text.\r\n' >>docs/a.md
git add docs/a.md
git -c user.email= commit --quiet --message "change document"
base_head=$(git rev-parse HEAD)
: >"$GH_LOG"
GIT_TRACE=1 run && fail "accepted a managed PR targeting a different base"
grep -q "targets 'release', but this run targets 'main'" "$work/out.log" ||
  fail "base mismatch diagnostic lacks the two bases"
grep -q 'built-in: git push' "$work/out.log" && fail "attempted a push on base mismatch"
only_lookup || fail "expected only a PR lookup on base mismatch"
[ "$(cat "$GH_STATE")" = "$mismatched_pr" ] || fail "changed the mismatched pull request"
[ "$(git -C "$work/remote.git" rev-parse refs/heads/linkmender/fixes)" = "$remote_head" ] ||
  fail "changed the managed remote branch on base mismatch"
[[ $(git symbolic-ref --short HEAD) = main && $(git rev-parse HEAD) = "$base_head" ]] ||
  fail "changed the checkout branch or commit on base mismatch"
git diff --quiet || fail "wrote fixes before checking the base"
echo "ok - base mismatch makes zero write attempts"

printf '# One Two\r\n\r\n[x](#one-two) @someone\r\n' >docs/a.md
git add docs/a.md
git -c user.email= commit --quiet --message "fix the link on main"
: >"$GH_LOG"
run && fail "accepted a managed PR targeting a different base with no fixes"
only_lookup || fail "attempted to change a pull request targeting a different base with no fixes"
[ "$(cat "$GH_STATE")" = "$mismatched_pr" ] || fail "closed a PR targeting a different base"

printf '1\tmain\tlinkmender/fixes\to/r\n' >"$GH_STATE"
: >"$GH_LOG"
GIT_TRACE=1 run || fail "clean run failed: $(cat "$work/out.log")"
[ ! -e "$GH_STATE" ] || fail "managed pull request is still open"
[ "$(sed '/^api --method GET /d' "$GH_LOG")" = 'pr close 1 --repo o/r' ] ||
  fail "expected only the managed PR to close"
grep -q 'built-in: git push' "$work/out.log" && fail "attempted a push with no fixes"

: >"$GH_LOG"
run || fail "repeat clean run failed: $(cat "$work/out.log")"
only_lookup || fail "expected only a PR lookup after closing the managed pull request"
echo "ok - no fixes closes the managed pull request once"

echo stray >stray.txt
run && fail "ran on a dirty checkout"
rm stray.txt

# The informational findings can overflow the budget, but every fix must fit.
{
  printf '# One Two\n\n[x](#One_Two)\n'
  for ((i = 1; i <= 1000; i++)); do
    printf '[broken](missing-very-long-nonexistent-document-path-%04d.md)\n' "$i"
  done
  printf '[again](#One_Two)\n'
} >docs/noisy.md
git add docs/noisy.md
git -c user.email= commit --quiet --message "add noisy broken links"
run || fail "oversized non-fix report failed: $(cat "$work/out.log")"
body="$RUNNER_TEMP/linkmender-body.md"
[ "$(wc -c <"$RUNNER_TEMP/linkmender-report.txt")" -gt 65536 ] || fail "fixture too small"
[ "$(wc -c <"$body")" -le 60000 ] || fail "PR body exceeded limit"
[ "$(grep -c '^      + #one-two' "$body")" -eq 2 ] || fail "lost a repair"
[ "$(grep -c 'only anchor' "$body")" -eq 2 ] || fail "lost repair evidence"
grep -Fxq '    (truncated)' "$body" || fail "missing truncation notice"

# Fail before even attempting a push if the evidence itself is too large.
reset
{
  printf '# One Two\n\n'
  for ((i = 1; i <= 1000; i++)); do
    printf '[repair](#One_Two)\n'
  done
} >docs/noisy.md
git add docs/noisy.md
git -c user.email= commit --quiet --message "add oversized repairs"
: >"$GH_LOG"
GIT_TRACE=1 run && fail "published repairs with truncated evidence"
grep -q '60000-byte PR body' "$work/out.log" || fail "missing size diagnostic"
grep -q 'built-in: git push' "$work/out.log" && fail "attempted a push with incomplete evidence"
only_lookup || fail "expected only a PR lookup for oversized repairs"
[ ! -e "$body" ] || fail "left a partial body after size failure"
echo "ok - repair evidence is never truncated"

echo "open-pr.sh: all checks passed"
