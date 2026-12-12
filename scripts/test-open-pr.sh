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
echo "$*" >>"$GH_LOG"
case "$2" in
  list) cat "$GH_STATE" 2>/dev/null || true ;;
  create) echo 1 >"$GH_STATE" ;;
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

GITHUB_EVENT_NAME=pull_request run && fail "accepted a pull_request event"
GITHUB_SERVER_URL=https://example.test run && fail "accepted another server"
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

run || fail "run failed: $(cat "$work/out.log")"
grep -q 'pr create' "$GH_LOG" || fail "no pull request created"
pushed=$(git -C "$work/remote.git" show linkmender/fixes:docs/a.md)
[ "$pushed" = $'# One Two\r\n\r\n[x](#one-two) @someone\r' ] || fail "unexpected content pushed"
grep -q '^      + #one-two' "$RUNNER_TEMP/linkmender-body.md" || fail "body lacks the fix"
grep -q 'only anchor' "$RUNNER_TEMP/linkmender-body.md" || fail "body lacks the evidence"
grep -q 'test-token' "$work/out.log" "$GITHUB_STEP_SUMMARY" "$GH_LOG" && fail "token printed"

reset
run || fail "second run failed: $(cat "$work/out.log")"
grep -q 'already up to date' "$work/out.log" || fail "pushed an identical branch again"
[ "$(grep -c 'pr create' "$GH_LOG")" = 1 ] || fail "opened a second pull request"
grep -q 'pr edit 1' "$GH_LOG" || fail "did not update the pull request"

reset
echo stray >stray.txt
run && fail "ran on a dirty checkout"

echo "open-pr.sh: all checks passed"
