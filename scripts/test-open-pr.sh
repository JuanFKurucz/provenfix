#!/usr/bin/env bash
# Exercises open-pr.sh against a local bare repository and a stand-in for `gh`.
# Nothing leaves the machine. Usage: scripts/test-open-pr.sh path/to/provenfix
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
    [[ "$*" == 'api --method GET --paginate repos/o/r/pulls -f state=open -f head=o:provenfix/fixes --jq '* ]]
    # Simulate a competing run after the remote snapshot, without sleeps.
    if [ -n "${COMPETING_HEAD:-}" ]; then
      git -C "$RUNNER_TEMP/../remote.git" update-ref refs/heads/provenfix/fixes "$COMPETING_HEAD"
    fi
    # A same-owner fork with the same branch name must be ignored.
    printf '2\trelease\tprovenfix/fixes\to/fork\n'
    if [ -f "$GH_STATE" ]; then
      cat "$GH_STATE"
    fi
    ;;
  'pr create')
    [ -z "${REFUSE_CREATE:-}" ] || exit 1
    printf '1\tmain\tprovenfix/fixes\to/r\n' >"$GH_STATE"
    ;;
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

export PATH="$work/bin:$PATH" PROVENFIX="$binary"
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
  : >"$work/trace.log"
  bash "$here/open-pr.sh" >"$work/out.log" 2>&1
}
reset() {
  git checkout --quiet --force main
}
only_lookup() {
  [ "$(wc -l <"$GH_LOG")" -eq 1 ] && grep -q '^api --method GET ' "$GH_LOG"
}

[ "$(command -v gh)" = "$work/bin/gh" ] || fail "local gh stand-in is missing from PATH"

# Without the input, the Action must not write.
grep -A 2 '^  dry-run:$' "$here/../action.yml" | grep -Fxq '    default: "true"' ||
  fail "the Action does not preview by default"

for value in true false; do
  INPUT_DRY_RUN=$value GITHUB_EVENT_NAME=pull_request_target run && fail "accepted pull_request_target"
  grep -q '^provenfix: run on schedule' "$work/out.log" || fail "missing event diagnostic"
done
GITHUB_EVENT_NAME=pull_request run && fail "accepted writing on a pull_request event"
grep -Fxq 'provenfix: on pull_request, dry-run must be true' "$work/out.log" || fail "missing pull request diagnostic"
[[ ! -e $GH_LOG && -z $(git status --porcelain) ]] || fail "a refused event had side effects"
INPUT_DRY_RUN=true GITHUB_EVENT_NAME=pull_request run || fail "refused a preview on a pull_request event"
[[ ! -e $GH_LOG && -z $(git status --porcelain) ]] || fail "a preview on a pull request had side effects"
rm "$GITHUB_STEP_SUMMARY"
GITHUB_SERVER_URL=https://example.test run && fail "accepted another server"
for value in typo '' ' false' 'false ' 0 1; do
  INPUT_DRY_RUN="$value" GIT_TRACE="$work/trace.log" run && fail "accepted an invalid dry-run setting"
  grep -Fxq 'provenfix: dry-run must be true or false' "$work/out.log" ||
    fail "missing invalid dry-run diagnostic"
  ! grep -q 'built-in: git ' "$work/trace.log" || fail "invalid dry-run reached Git"
  [[ ! -e $GH_LOG && ! -e $GITHUB_STEP_SUMMARY ]] || fail "invalid dry-run had side effects"
  [[ -z $(git status --porcelain) ]] || fail "invalid dry-run wrote files"
done
INPUT_PATH=.. run && fail "accepted a path outside the workspace"
mkdir "$work/outside"
ln -s "$work/outside" "$work/checkout/docs/up"
[[ -L docs/up ]] || fail "this test requires symlink support"
git add --all && git -c user.email= commit --quiet --message link
INPUT_PATH=docs/up run && fail "followed a symlink out of the workspace"

for value in true True TRUE tRuE; do
  : >"$GITHUB_STEP_SUMMARY"
  INPUT_DRY_RUN="$value" GIT_TRACE="$work/trace.log" run || fail "dry run failed for $value"
  [[ -z $(git status --porcelain) ]] || fail "dry run wrote files"
  grep -q '^    +\[x\](#one-two)' "$GITHUB_STEP_SUMMARY" || fail "dry run summary lacks the diff"
  ! grep -q 'built-in: git push' "$work/trace.log" || fail "dry run attempted a push"
  [[ ! -e $GH_LOG && ! -e $GH_STATE ]] || fail "dry run called gh"
  [[ -z $(git -C "$work/remote.git" branch --list) ]] || fail "dry run pushed a branch"
done
INPUT_DRY_RUN=True GITHUB_STEP_SUMMARY="$work" run && fail "ignored an unwritable preview summary"
[[ ! -e $GH_LOG && ! -e $GH_STATE ]] || fail "failed summary called gh"
[[ -z $(git status --porcelain) ]] || fail "failed summary wrote files"
[[ -z $(git -C "$work/remote.git" branch --list) ]] || fail "failed summary pushed a branch"
echo "ok - preview accepts mixed case and rejects blank or invalid inputs before any writes"

# Signs that turn the direction of the text are shown, and other letters stay.
cat >"$work/bin/turned" <<'EOF'
#!/usr/bin/env bash
printf -- '-a\342\200\256b\330\234c\342\200\217 \342\201\251é—…\n'
EOF
chmod +x "$work/bin/turned"
: >"$GITHUB_STEP_SUMMARY"
INPUT_DRY_RUN=true PROVENFIX="$work/bin/turned" run || fail "turned text stopped the preview"
grep -Fq -- '-a?b?c? ?é—…' "$GITHUB_STEP_SUMMARY" || fail "the summary holds signs that turn text"

# The preview fails visibly without passing repository text through the log.
cat >"$work/bin/broken" <<'EOF'
#!/usr/bin/env bash
printf 'error: cannot read docs/missing.md\rsecond part\n' >&2
exit 2
EOF
chmod +x "$work/bin/broken"
: >"$GITHUB_STEP_SUMMARY"
status=0
INPUT_DRY_RUN=true PROVENFIX="$work/bin/broken" run || status=$?
[[ $status == 2 ]] || fail "failed preview returned $status instead of 2"
grep -q 'exit code 2' "$work/out.log" || fail "failed preview not reported"
grep -Fxq '    error: cannot read docs/missing.md second part' "$GITHUB_STEP_SUMMARY" ||
  fail "missing or unquoted preview diagnostic"
grep -Fq 'docs/missing.md' "$work/out.log" && fail "preview diagnostic printed to log"
git diff --quiet || fail "failed preview wrote files"
[ ! -e "$GH_LOG" ] || fail "failed preview called gh"
[ -z "$(git -C "$work/remote.git" branch --list)" ] || fail "failed preview pushed a branch"

: >"$GITHUB_STEP_SUMMARY"
status=0
INPUT_PATH=docs/a.md INPUT_DRY_RUN=True run || status=$?
[[ $status == 2 ]] || fail "non-directory preview returned $status instead of 2"
grep -Fxq '    provenfix: the root must be a directory' "$GITHUB_STEP_SUMMARY" ||
  fail "missing CLI diagnostic in the summary"
[[ ! -e $GH_LOG && -z $(git status --porcelain) ]] || fail "invalid root caused writes"
echo "ok - preview keeps exit 2 and shows the root error only in the summary"

export INPUT_ALLOW=$'never-used/\nother-unused/'
# The settings of the repository may forbid the pull request. The next run,
# which finds the branch, creates it.
status=0
REFUSE_CREATE=1 run || status=$?
[[ $status == 1 ]] || fail "refused pull request returned $status instead of 1"
grep -Fq 'Allow GitHub Actions to create and approve pull requests' "$work/out.log" ||
  fail "missing explanation of the refused pull request"
[ ! -e "$GH_STATE" ] || fail "the refused pull request exists"
reset
run || fail "no recovery after a refused pull request: $(cat "$work/out.log")"
[ -e "$GH_STATE" ] || fail "no pull request after the setting changed"
echo "ok - a refused pull request is explained and created by the next run"
rm "$GH_STATE"
git -C "$work/remote.git" update-ref -d refs/heads/provenfix/fixes
# The same commit, made in the same second, could not be pushed again from a
# shallow fetch. A real run starts with a new checkout.
rm -f .git/shallow
: >"$GH_LOG"
reset

INPUT_DRY_RUN=false GIT_TRACE="$work/trace.log" run || fail "run failed: $(cat "$work/out.log")"
grep -q 'built-in: git push' "$work/trace.log" || fail "push attempts are missing from Git trace"
grep -q 'pr create' "$GH_LOG" || fail "no pull request created"
git -C "$work/remote.git" show provenfix/fixes:docs/a.md >"$work/pushed.md"
printf '# One Two\r\n\r\n[x](#one-two) @someone\r\n' >"$work/expected.md"
cmp -s "$work/expected.md" "$work/pushed.md" || fail "unexpected content pushed"
grep -q '^      + #one-two' "$RUNNER_TEMP/provenfix-body.md" || fail "body lacks the fix"
grep -q 'only anchor' "$RUNNER_TEMP/provenfix-body.md" || fail "body lacks the evidence"
grep -q 'test-token' "$work/out.log" "$GITHUB_STEP_SUMMARY" "$GH_LOG" && fail "token printed"

reset
INPUT_PATH=./docs/../ INPUT_ALLOW=$' other-unused/ \nnever-used/\nnever-used/' INPUT_DRY_RUN=False run ||
  fail "equivalent scope rejected: $(cat "$work/out.log")"
grep -q 'already up to date' "$work/out.log" || fail "pushed an identical branch again"
[ "$(grep -c 'pr create' "$GH_LOG")" = 1 ] || fail "opened a second pull request"
grep -q 'pr edit 1' "$GH_LOG" || fail "did not update the pull request"
echo "ok - false creates and False updates a single simulated PR"

run && fail "ran on the managed branch"
git checkout --quiet --detach
run && fail "ran on a detached head"

reset
remote_head=$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)
competitor=$(git -C "$work/remote.git" rev-parse "$remote_head^")
initial_pr=$(cat "$GH_STATE")
scope_refused() {
  : >"$GH_LOG"
  GIT_TRACE="$work/trace.log" run && fail "accepted a different or unknown repair scope"
  grep -q 'repair scope' "$work/out.log" || fail "missing repair scope diagnostic"
  only_lookup || fail "changed a PR outside the requested scope"
  [[ $(cat "$GH_STATE") == "$initial_pr" ]] || fail "changed the original PR"
  [[ -z $(git status --porcelain) && $(git symbolic-ref --short HEAD) == main ]] ||
    fail "changed checkout before confirming scope"
  if grep -q 'built-in: git push' "$work/trace.log"; then fail "pushed on scope mismatch"; fi
}
mkdir other
INPUT_PATH=other scope_refused
INPUT_PATH=docs scope_refused
INPUT_ALLOW='#One_Two' scope_refused
[[ $(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes) == "$remote_head" ]] ||
  fail "changed the repair branch for a different scope"
git -C "$work/remote.git" update-ref refs/heads/provenfix/fixes "$competitor"
scope_refused
git -C "$work/remote.git" update-ref refs/heads/provenfix/fixes "$remote_head"
echo "ok - changed directories, changed allow lists and legacy branches cannot replace or close the PR"
: >"$GH_LOG"
COMPETING_HEAD="$competitor" run && fail "overwrote a concurrent run"
grep -q 'managed branch changed' "$work/out.log" || fail "missing race diagnostic"
only_lookup || fail "edited a PR after another run changed the branch"
[ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$competitor" ] ||
  fail "overwrote competing head"
git -C "$work/remote.git" update-ref refs/heads/provenfix/fixes "$remote_head"
reset
echo "ok - overlapping runs preserve the competing head"

git checkout --quiet -b release
: >"$GH_LOG"
GIT_TRACE="$work/trace.log" run && fail "a release run changed the PR for main"
grep -q "targets 'main', but this run targets 'release'" "$work/out.log" ||
  fail "missing main-to-release diagnostic"
only_lookup || fail "changed the main PR from release"
git diff --quiet || fail "wrote repairs on release"
[ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$remote_head" ] ||
  fail "changed the main repair branch from release"
reset

mismatched_pr=$'1\trelease\tprovenfix/fixes\to/r'
printf '%s\n' "$mismatched_pr" >"$GH_STATE"
# Make the next repair differ from the remote so an unguarded run would push.
printf '\r\nMore text.\r\n' >>docs/a.md
git add docs/a.md
git -c user.email= commit --quiet --message "change document"
base_head=$(git rev-parse HEAD)
: >"$GH_LOG"
GIT_TRACE="$work/trace.log" run && fail "accepted a managed PR targeting a different base"
grep -q "targets 'release', but this run targets 'main'" "$work/out.log" ||
  fail "base mismatch diagnostic lacks the two bases"
grep -q 'built-in: git push' "$work/trace.log" && fail "attempted a push on base mismatch"
only_lookup || fail "expected only a PR lookup on base mismatch"
[ "$(cat "$GH_STATE")" = "$mismatched_pr" ] || fail "changed the mismatched pull request"
[ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$remote_head" ] ||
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

printf '1\tmain\tprovenfix/fixes\to/r\n' >"$GH_STATE"
matching_pr=$(cat "$GH_STATE")
# The same repairs with only the scope trailer, as written by older versions.
scope=$(git log -1 --format='%(trailers:key=Provenfix-Scope,valueonly)' "$remote_head")
legacy_head=$(git -C "$work/remote.git" -c user.email= commit-tree "$remote_head^{tree}" \
  -p "$competitor" -m "docs: fix broken links" -m "Provenfix-Scope: $scope")
for kind in skipped unverified blocked; do
  case "$kind" in
    skipped) printf '\377\n' >docs/incomplete.md ;;
    unverified) printf '[output](generated.html)\n' >docs/incomplete.md ;;
    blocked) printf '[local](http://127.0.0.1/)\n' >docs/incomplete.md ;;
  esac
  git add docs/incomplete.md
  git -c user.email= commit --quiet --message "incomplete scan: $kind"
  checked_head=$remote_head
  if [ "$kind" = unverified ]; then
    run || fail "unrelated unverified link prevented closure"
    [ ! -e "$GH_STATE" ] || fail "kept a repair already made on main"
    printf '%s\n' "$matching_pr" >"$GH_STATE"
    checked_head=$legacy_head
    git -C "$work/remote.git" update-ref refs/heads/provenfix/fixes "$checked_head"
  fi
  : >"$GH_LOG"
  : >"$GITHUB_STEP_SUMMARY"
  GIT_TRACE="$work/trace.log" run && fail "treated $kind scan as proof that no repairs remain"
  grep -Fq 'keeping the pull request open' "$work/out.log" || fail "missing $kind explanation"
  grep -q "^    ${kind^^} " "$GITHUB_STEP_SUMMARY" || fail "missing $kind evidence"
  only_lookup || fail "$kind scan attempted to change a PR"
  [ "$(cat "$GH_STATE")" = "$matching_pr" ] || fail "$kind scan changed the PR"
  [ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$checked_head" ] ||
    fail "$kind scan changed the remote branch"
  git -C "$work/remote.git" update-ref refs/heads/provenfix/fixes "$remote_head"
  grep -q 'built-in: git push' "$work/trace.log" && fail "$kind scan attempted a push"
  [[ -z $(git status --porcelain) ]] || fail "$kind scan changed the checkout"
done
git rm --quiet docs/incomplete.md
# The old address is gone and the scope still matches, but there is no document.
git mv docs/a.md docs/a.txt
git -c user.email= commit --quiet --message "remove the last document"
: >"$GH_LOG"
run && fail "closed the PR after scanning no documents"
grep -q '^0 files, 0 links, ' "$RUNNER_TEMP/provenfix-report.txt" || fail "expected zero documents"
grep -Fq 'incomplete scan or missing totals' "$work/out.log" || fail "missing empty scan explanation"
only_lookup || fail "changed a PR after scanning no documents"
[ "$(cat "$GH_STATE")" = "$matching_pr" ] || fail "lost the PR after an empty scan"
[ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$remote_head" ] ||
  fail "empty scan changed the remote branch"
git mv docs/a.txt docs/a.md
git -c user.email= commit --quiet --message "restore complete scan"
# Even a successful command can leave incomplete output. The last line must
# prove that the report is complete before the Action can close the PR.
cat >"$work/bin/incomplete-report" <<'EOF'
#!/usr/bin/env bash
if [ -n "$COUNT" ]; then
  printf '%s files, 1 links, 0 distinct external URLs: 0 fixable, 0 broken, 0 unverified (0 uncertain repairs), 0 blocked, 0 notes, 0 files skipped; unverified links fail only with check --strict\n' "$COUNT"
fi
if [ "$COUNT" = 1 ]; then printf 'report truncated\n'; fi
EOF
chmod +x "$work/bin/incomplete-report"
for count in '' 1 00 01; do
  : >"$GH_LOG"
  COUNT="$count" PROVENFIX="$work/bin/incomplete-report" run && fail "accepted invalid totals: $count"
  grep -Fq 'incomplete scan or missing totals' "$work/out.log" || fail "missing totals diagnostic: $count"
  only_lookup || fail "changed a PR with invalid totals: $count"
  [ "$(cat "$GH_STATE")" = "$matching_pr" ] || fail "closed the PR with invalid totals: $count"
done
# With the anchor fixed by hand and its old address recorded, an outage is unrelated.
cat >"$work/bin/unreachable-report" <<'EOF'
#!/usr/bin/env bash
printf 'BROKEN docs/a.md:3\n  https://down.example.test/\n  cannot connect (DNS, TCP or TLS failure)\n\n'
printf '1 files, 1 links, 1 distinct external URLs: 0 fixable, 1 broken, 0 unverified (0 uncertain repairs), 0 blocked, 0 notes, 0 files skipped; unverified links fail only with check --strict\n'
EOF
chmod +x "$work/bin/unreachable-report"
PROVENFIX="$work/bin/unreachable-report" run ||
  fail "an outage prevented closure after manual repair"
[ ! -e "$GH_STATE" ] || fail "kept a PR during an unrelated outage"
printf '%s\n' "$matching_pr" >"$GH_STATE"
git -C "$work/remote.git" update-ref refs/heads/provenfix/fixes "$legacy_head"
without_record() {
  : >"$GH_LOG"
  run && fail "accepted a commit without recorded addresses: $1"
  grep -Fxq 'provenfix: no record of the old addresses in the commit, keeping the pull request open. Review it and close it by hand.' "$work/out.log" ||
    fail "missing manual closure instructions: $1"
  only_lookup || fail "changed the PR: $1"
  [ "$(cat "$GH_STATE")" = "$matching_pr" ] || fail "closed the PR: $1"
  [ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$legacy_head" ] ||
    fail "changed the branch: $1"
}
file='without showing the page.md'
printf '[x](gone.md)\n' >"$file"
git add "$file"
git -c user.email= commit --quiet --message "broken local link"
without_record "$file"
grep -Fq "BROKEN $file:1" "$RUNNER_TEMP/provenfix-report.txt" || fail "missing file name in report"
git rm --quiet "$file"
git -c user.email= commit --quiet --message "restore clean report"
without_record "clean report"
echo "ok - without recorded addresses, review and close the PR by hand"
git -C "$work/remote.git" update-ref refs/heads/provenfix/fixes "$remote_head"
# A run that was cut may miss earlier repairs, also when it found another one.
cat >"$work/bin/cut-report" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >"$RUNNER_TEMP/arguments"
printf 'repaired\n' >>docs/a.md
printf 'FIX docs/a.md:1\n  http://a.example\n  -> https://a.example\n\n'
printf 'CUT SHORT: the run reached its time limit; 1 of 2 external URLs were not fully checked\n'
EOF
chmod +x "$work/bin/cut-report"
: >"$GH_LOG"
INPUT_TIME_LIMIT=20 PROVENFIX="$work/bin/cut-report" run && fail "changed a PR after a cut run"
grep -q '^fix --write --time-limit=20 ' "$RUNNER_TEMP/arguments" || fail "lost the time limit"
grep -Fq 'the run reached its time limit, so the pull request stays' "$work/out.log" ||
  fail "missing explanation of a cut run"
git diff --quiet && fail "the cut run was meant to repair a file"
only_lookup || fail "changed a PR after a cut run"
[ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$remote_head" ] ||
  fail "changed the branch after a cut run"
reset
: >"$GH_LOG"
GIT_TRACE="$work/trace.log" run || fail "clean run failed: $(cat "$work/out.log")"
[ ! -e "$GH_STATE" ] || fail "managed pull request is still open"
[ "$(sed '/^api --method GET /d' "$GH_LOG")" = 'pr close 1 --repo o/r' ] ||
  fail "expected only the managed PR to close"
grep -q 'built-in: git push' "$work/trace.log" && fail "attempted a push with no fixes"

: >"$GH_LOG"
run || fail "repeat clean run failed: $(cat "$work/out.log")"
only_lookup || fail "expected only a PR lookup after closing the managed pull request"
echo "ok - no fixes closes the managed pull request once"

printf '[output](generated.html)\n' >docs/incomplete.md
git add docs/incomplete.md
git -c user.email= commit --quiet --message "incomplete scan without an open PR"
: >"$GH_LOG"
: >"$GITHUB_STEP_SUMMARY"
run || fail "failed an inconclusive no-op with no open PR"
only_lookup || fail "incomplete no-op changed a PR"
grep -q '^    UNVERIFIED ' "$GITHUB_STEP_SUMMARY" || fail "missing no-op diagnostic"
git rm --quiet docs/incomplete.md
git -c user.email= commit --quiet --message "restore clean checkout"
echo "ok - no open PR keeps the report-only behavior for an empty diff"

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
body="$RUNNER_TEMP/provenfix-body.md"
[ "$(wc -c <"$RUNNER_TEMP/provenfix-report.txt")" -gt 65536 ] || fail "fixture too small"
[ "$(wc -c <"$body")" -le 60000 ] || fail "PR body exceeded limit"
[ "$(grep -c '^      + #one-two' "$body")" -eq 2 ] || fail "lost a repair"
[ "$(grep -c 'only anchor' "$body")" -eq 2 ] || fail "lost repair evidence"
grep -Fq '    (truncated) Run provenfix fix --dry-run' "$body" || fail "missing truncation notice"

grep -q '2 fixable, 1000 broken' "$body" || fail "missing PR totals"
grep -q 'Showing .* of 1002 findings' "$body" || fail "missing PR counts"
[ "$(grep -c '^    BROKEN ' "$body")" = "$(grep -c '^      missing-very' "$body")" ] ||
  fail "partial finding in the PR body"

# Fail before even attempting a push if the evidence itself is too large.
reset
{
  printf '# One Two\n\n'
  for ((i = 1; i <= 1200; i++)); do
    printf '[repair](#One_Two)\n'
  done
} >docs/noisy.md
git add docs/noisy.md
git -c user.email= commit --quiet --message "add oversized repairs"
: >"$GH_LOG"
: >"$GITHUB_STEP_SUMMARY"
GIT_TRACE="$work/trace.log" run && fail "published repairs with truncated evidence"
grep -q '60000-byte PR body' "$work/out.log" || fail "missing size diagnostic"
grep -q 'built-in: git push' "$work/trace.log" && fail "attempted a push with incomplete evidence"
only_lookup || fail "expected only a PR lookup for oversized repairs"
[ ! -e "$body" ] || fail "left a partial body after size failure"
grep -q '1200 fixable' "$GITHUB_STEP_SUMMARY" || fail "missing repair total"
grep -Fq 'Showing 1200 of 1200 findings.' "$GITHUB_STEP_SUMMARY" || fail "missing visible count"
[ "$(grep -c 'only anchor' "$GITHUB_STEP_SUMMARY")" = 1200 ] || fail "lost summary evidence"
echo "ok - repair evidence is never truncated"

# A summary that exceeds the preview budget must end on a whole finding.
reset
awk 'BEGIN {for (i=1; i<=1200; ++i) printf "[bad](%0200d/%0200d.md)\n", i, i}' >docs/noisy.md
git add docs/noisy.md
git -c user.email= commit --quiet --message "add oversized report"
: >"$GITHUB_STEP_SUMMARY"
INPUT_DRY_RUN=true run || fail "large preview failed"
grep -q '1200 broken' "$GITHUB_STEP_SUMMARY" || fail "lost totals in large preview"
visible=$(grep -c '^    BROKEN ' "$GITHUB_STEP_SUMMARY")
(( visible > 0 && visible < 1200 )) || fail "preview did not exercise truncation"
grep -Fq "Showing $visible of 1200 findings." "$GITHUB_STEP_SUMMARY" || fail "wrong visible count"
[ "$(grep -c '^      file not found' "$GITHUB_STEP_SUMMARY")" = "$visible" ] ||
  fail "preview cut a finding in half"
echo "ok - report truncation keeps complete findings and totals"

# Attributes in the repository decide how Git stores a file.
reset
git rm --quiet docs/noisy.md
printf 'First\r\n\r\n# One Two\r\n\r\n[x](#One_Two)\r\n' >docs/a.md
touch -d '1 hour ago' docs/a.md
git add docs/a.md
git -c user.email= commit --quiet --message "CRLF document"
git config --global filter.demo.clean cat
remote_head=$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)
while IFS='|' read -r attributes expected; do
  printf '%s\n' "$attributes" >.gitattributes
  git add .gitattributes
  git -c user.email= commit --quiet --message "attributes: $attributes"
  [[ -z $(git status --porcelain) ]] || fail "fixture is not clean with $attributes"
  : >"$GH_LOG"
  run && fail "committed more than the repairs with $attributes"
  grep -Fq "$expected" "$work/out.log" || fail "missing reason with $attributes"
  only_lookup || fail "changed a PR with $attributes"
  [ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$remote_head" ] ||
    fail "pushed with $attributes"
  reset
done <<'EOF'
*.md text|for 1 repaired lines
*.md filter=demo|Git filter or encoding
*.md working-tree-encoding=UTF-8|Git filter or encoding
*.md ident|Git filter or encoding
EOF

# The repaired line itself must not change in any other way either.
for document in '# One Two\n\n[x](#One_Two)\r\n' '[x](b.md#One_Two)\r\n' '[x](b.md#One_Two)\r\r\n'; do
  printf '# One Two\n' >docs/b.md
  # shellcheck disable=SC2059 # The document holds escapes on purpose.
  printf "$document" >docs/a.md
  touch -d '1 hour ago' docs/a.md docs/b.md
  git add docs
  git -c user.email= commit --quiet --message "one line with CRLF"
  printf '*.md text\n' >.gitattributes
  git add .gitattributes
  git -c user.email= commit --quiet --message "attributes: text"
  [[ -z $(git status --porcelain) ]] || fail "one-line fixture is not clean"
  : >"$GH_LOG"
  run && fail "changed the line ending of a repaired line"
  grep -Fq 'would change line endings' "$work/out.log" || fail "missing line ending reason"
  only_lookup || fail "changed a PR with other line endings"
  [ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$remote_head" ] ||
    fail "pushed other line endings"
  reset
  git rm --quiet .gitattributes
  git -c user.email= commit --quiet --message "restore attributes"
done
echo "ok - a commit that would hold more than the repairs is refused"

# Git quotes a wrong attribute name in its warnings.
printf '*.md -quoted!name\n' >.gitattributes
git add .gitattributes 2>/dev/null
git -c user.email= commit --quiet --message "wrong attribute" 2>/dev/null
for value in true false; do
  INPUT_DRY_RUN=$value run || fail "wrong attribute name stopped the run"
  if grep -Fq 'quoted!name' "$work/out.log"; then fail "Git message printed to the log"; fi
  resume=$(sed -n 's/^::stop-commands:://p' "$work/out.log")
  [[ ${#resume} -ge 32 && $(tail -n 1 "$work/out.log") == "::$resume::" ]] ||
    fail "workflow commands are not paused for the whole step"
  reset
done
grep -Fq 'quoted!name' "$RUNNER_TEMP/provenfix-git.txt" || fail "fixture made no Git message"
echo "ok - Git messages stay out of the log"

# Keep the replies independent of the documents. Only the first two modes
# make repairs. The old addresses must survive the trip through the remote.
rm "$GH_STATE"
export INPUT_PATH='pages[1]' PROVENFIX="$work/bin/replies"
mkdir "$INPUT_PATH"
page="$INPUT_PATH/page.MDX"
export OLD=https://x.invalid/doc
cat >"$PROVENFIX" <<'EOF'
#!/usr/bin/env bash
set -eu
page="$INPUT_PATH/page.MDX"
case "$REPLY_KIND" in
  both|one)
    printf '[a](new)\n' >"$page"
    printf 'FIX page.MDX:1\n  - %s\n  + new\n  first proof\n' "$OLD"
    if [ "$REPLY_KIND" = both ]; then
      printf '[b](other)\n' >>"$page"
      printf 'FIX page.MDX:2\n  - %s\n  + other\n  second proof\n' "$PRINTED"
      fixes=2
    else
      printf '[b](%s)\n' "$SECOND" >>"$page"
      fixes=1
    fi ;;
  *) fixes=0 ;;
esac
broken=0
if [ "$REPLY_KIND" = broken ]; then
  printf 'BROKEN page.MDX:1\n  %s\n  %s\n' "$OLD" "$REASON"
  broken=1
fi
printf '1 files, 2 links, 2 distinct external URLs: %s fixable, %s broken, 0 unverified (0 uncertain repairs), 0 blocked, 0 notes, 0 files skipped; unverified links fail only with check --strict\n' "$fixes" "$broken"
EOF
chmod +x "$PROVENFIX"
save_page() {
  git add --all
  git -c user.email= commit --quiet --message "change links"
}
kept() {
  : >"$GH_LOG"
  : >"$GITHUB_STEP_SUMMARY"
  run && fail "lost an earlier repair: $1"
  grep -Fq "$2" "$work/out.log" || fail "missing explanation: $1"
  only_lookup || fail "changed the PR: $1"
  [ "$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)" = "$remote_head" ] ||
    fail "changed the branch: $1"
}
# A folder can hold files with the names that Git uses for its own. It is still a
# folder, and its settings do nothing. The sign at the start of its name is no option.
folder=':(top) [a] *'
mkdir -p "$folder/objects" "$folder/refs"
touch "$folder/objects/keep" "$folder/refs/keep"
printf 'ref: refs/heads/main\n' >"$folder/HEAD"
git config --file "$folder/config" core.bare true
git config --file "$folder/config" core.fsmonitor "touch '$work/marker'; false"
GIT_INDEX_FILE="$folder/index" git read-tree --empty
git -C "$folder" --work-tree=. ls-files --modified >"$work/list.txt" 2>&1 || true
[ -e "$work/marker" ] || fail "the settings in the folder make no marker"
rm "$work/marker"
printf '# One Two\n\n[x](#One_Two)\n' >"$folder/page.md"
save_page
git ls-files --error-unmatch -- ":(literal)$folder/index" >"$work/list.txt" ||
  fail "the index in the folder is not tracked"
for path in "$folder" .; do
  INPUT_PATH="$path" PROVENFIX="$binary" run ||
    fail "could not publish the repair, path $path: $(cat "$work/out.log")"
  remote_head=$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)
  reset
  printf '*.md\n' >.ignore
  save_page
  INPUT_PATH="$path" PROVENFIX="$binary" kept "folder with file names of Git, path $path" \
    "still in a tracked document"
  [ ! -e "$work/marker" ] || fail "used the settings in the folder, path $path"
  git rm --quiet .ignore
  save_page
  rm "$GH_STATE"
done
echo "ok - a folder with file names of Git is read as a folder"

for SECOND in 'https://x.invalid/a[.*]^$\1&=+%:Provenfix-Scope: fake' 'https://x.invalid/?id=1' \
  'https://x.invalid/a`b' $'https://x.invalid/a\342\200\256b' 'https://x.invalid/a##[b]' '::b'; do
  export SECOND PRINTED="$SECOND"
  case "$SECOND" in
    *'##['*) PRINTED='https://x.invalid/a##?b]' ;;
    *'`'*) PRINTED="https://x.invalid/a'b" ;;
    *$'\342\200\256'*) PRINTED='https://x.invalid/a?b' ;;
  esac
  printf '[a](%s)\n[b](%s)\n' "$OLD" "$SECOND" >"$page"
  save_page
  REPLY_KIND=both run || fail "could not publish both repairs"
  remote_head=$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)
  reset
  REPLY_KIND=one kept "partial repair" "could not confirm 1 earlier repair"
  grep -Fq 'could not confirm 1 earlier repair' "$GITHUB_STEP_SUMMARY" || fail "missing count in summary"
  reset
  printf '[b](%s)\n' "$SECOND" >"$page"
  save_page
  REPLY_KIND=ok kept "second address alone" "still in a tracked document"
  printf '[a](%s/) and [again](%s)\n' "$OLD" "$OLD" >"$page"
  save_page
  REPLY_KIND=ok kept "temporary 200" "still in a tracked document"
  for reason in 'HTTP 404' 'a completely different explanation'; do
    REPLY_KIND=broken REASON="$reason" kept "$reason" "still in a tracked document"
  done
  printf '[a](%s/) and [again](%s-2)\n' "$OLD" "$OLD" >"$page"
  printf '%s\n' "$OLD" >outside.md
  printf '%s\n' "$OLD" >"$INPUT_PATH/notes.txt"
  save_page
  REPLY_KIND=broken REASON='cannot connect (DNS, TCP or TLS failure)' run ||
    fail "longer addresses or an outage prevented closure"
  [ ! -e "$GH_STATE" ] || fail "PR open after both addresses disappeared"
done
echo "ok - only old addresses still in tracked documents keep the repairs open"

export INPUT_PATH=guides PROVENFIX="$binary"
mkdir guides
printf '# One Two\n\n[x](#One_Two)\n' >guides/a.md
save_page
run || fail "could not publish the repair in a.md"
remote_head=$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)
reset
printf 'a.md\n' >guides/.ignore
cp guides/a.md guides/b.md
save_page
kept "same address repaired only in b.md" "could not confirm 1 earlier repair"
grep -Fq '[x](#one-two)' guides/b.md || fail "b.md was not repaired"
reset
git rm --quiet guides/.ignore guides/b.md
git mv guides/a.md guides/renamed.md
save_page
run || fail "a repair in a renamed document was refused"
grep -Fq '[x](#one-two)' guides/renamed.md || fail "renamed link was not repaired"
echo "ok - a repair in another document cannot hide an ignored link, but a rename works"

remote_head=$(git -C "$work/remote.git" rev-parse refs/heads/provenfix/fixes)
reset
printf 'guides/renamed.md working-tree-encoding=UTF-16LE\n' >.gitattributes
rm guides/renamed.md
git checkout -- guides/renamed.md
save_page
grep -aFq '#One_Two' guides/renamed.md && fail "expected a UTF-16LE checkout"
kept "UTF-16LE checkout" "still in a tracked document"
echo "ok - an old address in a UTF-16LE checkout keeps the PR open"

echo "open-pr.sh: all checks passed"
