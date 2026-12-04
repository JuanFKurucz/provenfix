#!/usr/bin/env bash
# Runs linkmender on the checked out repository and keeps a single pull request
# with the proven fixes up to date. Called by action.yml.
set -euo pipefail

die() {
  echo "linkmender: $*" >&2
  exit 1
}

# The token must only ever reach GitHub itself.
[ "$GITHUB_SERVER_URL" = "https://github.com" ] || die "only github.com is supported"
# Never act on a pull request, in particular one from a fork.
case "$GITHUB_EVENT_NAME" in
  schedule | workflow_dispatch | push) ;;
  *) die "run on schedule, workflow_dispatch or push, not $GITHUB_EVENT_NAME" ;;
esac

workspace=$(realpath -- "$GITHUB_WORKSPACE")
root=$(realpath -- "$workspace/$INPUT_PATH")
case "$root/" in
  "$workspace/"*) ;;
  *) die "path is outside the workspace" ;;
esac

cd "$workspace"
safe_git() {
  git -c core.hooksPath=/dev/null -c core.fsmonitor=false "$@"
}
changes=$(safe_git status --porcelain)
[ -z "$changes" ] || die "the checkout has local changes"

args=("$root")
while IFS= read -r prefix; do
  prefix="${prefix#"${prefix%%[![:space:]]*}"}"
  prefix="${prefix%"${prefix##*[![:space:]]}"}"
  [ -z "$prefix" ] || args+=("--allow=$prefix")
done <<<"$INPUT_ALLOW"

# Everything printed from the repository goes into indented Markdown blocks, not
# into the log, where a crafted line could act as a workflow command.
quote() {
  awk -v limit="$2" '{ n += length($0) + 5 }
    n > limit { print "    (truncated)"; exit }
    { print "    " $0 }' "$1"
}

report="$RUNNER_TEMP/linkmender-report.txt"
if [ "$INPUT_DRY_RUN" = "true" ]; then
  diff="$RUNNER_TEMP/linkmender.diff"
  GITHUB_TOKEN="$GH_TOKEN" "$LINKMENDER" fix --dry-run "${args[@]}" >"$diff" 2>"$report"
  {
    printf '### linkmender dry run\n\n'
    quote "$report" 400000
    printf '\n'
    quote "$diff" 400000
  } >>"$GITHUB_STEP_SUMMARY"
  echo "linkmender: dry run written to the job summary"
  exit 0
fi

branch="linkmender/fixes"
base=$(git symbolic-ref --quiet --short HEAD) || die "check out a branch, not a commit"
[ "$base" != "$branch" ] || die "run on a branch other than $branch"

GITHUB_TOKEN="$GH_TOKEN" "$LINKMENDER" fix "${args[@]}" >"$report"
{
  printf '### linkmender\n\n'
  quote "$report" 800000
} >>"$GITHUB_STEP_SUMMARY"

if safe_git diff --quiet; then
  echo "linkmender: nothing to fix"
  exit 0
fi

safe_git checkout --quiet -B "$branch"
safe_git add --update
safe_git -c user.name=linkmender -c user.email= -c commit.gpgsign=false \
  commit --quiet --message "docs: fix broken links"

# The credential travels in the environment, never on a command line or on disk.
header="AUTHORIZATION: basic $(printf 'x-access-token:%s' "$GH_TOKEN" | base64 | tr -d '\n')"
echo "::add-mask::${header##* }"
remote="$GITHUB_SERVER_URL/$GITHUB_REPOSITORY.git"
authed_git() {
  GIT_CONFIG_COUNT=2 \
    GIT_CONFIG_KEY_0="http.$GITHUB_SERVER_URL/.extraheader" GIT_CONFIG_VALUE_0="" \
    GIT_CONFIG_KEY_1="http.$GITHUB_SERVER_URL/.extraheader" GIT_CONFIG_VALUE_1="$header" \
    git -c core.hooksPath=/dev/null "$@"
}

# The branch belongs to linkmender and is rebuilt from the base every time.
if authed_git fetch --quiet --depth=1 "$remote" "$branch" 2>/dev/null &&
  safe_git diff --quiet FETCH_HEAD HEAD; then
  echo "linkmender: $branch is already up to date"
else
  authed_git push --quiet --force "$remote" "HEAD:refs/heads/$branch"
fi

body="$RUNNER_TEMP/linkmender-body.md"
{
  printf 'Links replaced by linkmender, each with the evidence for the replacement. '
  printf 'Other findings are listed for information; nothing was changed for them.\n\n'
  quote "$report" 60000
} >"$body"

number=$(gh pr list --repo "$GITHUB_REPOSITORY" --head "$branch" --state open \
  --json number,isCrossRepository \
  --jq 'map(select(.isCrossRepository | not)) | .[0].number // empty')
if [ -n "$number" ]; then
  gh pr edit "$number" --repo "$GITHUB_REPOSITORY" --body-file "$body"
else
  gh pr create --repo "$GITHUB_REPOSITORY" --base "$base" --head "$branch" \
    --title "docs: fix broken links" --body-file "$body"
fi
