#!/usr/bin/env bash
# Runs provenfix on the checked out repository and keeps a single pull request
# with the proven fixes up to date. Called by action.yml.
set -euo pipefail

die() {
  echo "provenfix: $*" >&2
  exit 1
}

# The token must only ever reach GitHub itself.
[ "$GITHUB_SERVER_URL" = "https://github.com" ] || die "only github.com is supported"
# action.yml supplies true when omitted. An empty input must never imply write.
dry_run=${INPUT_DRY_RUN-}
case "${dry_run,,}" in
  true) dry_run=true ;;
  false) dry_run=false ;;
  *) die "dry-run must be true or false" ;;
esac
# On a pull request, in particular one from a fork, only a preview may run.
case "$GITHUB_EVENT_NAME:$dry_run" in
  schedule:* | workflow_dispatch:* | push:* | pull_request:true) ;;
  pull_request:*) die "on pull_request, dry-run must be true" ;;
  *) die "run on schedule, workflow_dispatch or push, not $GITHUB_EVENT_NAME" ;;
esac

workspace=$(realpath -- "$GITHUB_WORKSPACE")
root=$(realpath -- "$workspace/$INPUT_PATH")
case "$root/" in
  "$workspace/"*) ;;
  *) die "path is outside the workspace" ;;
esac

cd "$workspace"
# Messages from Git and gh can quote names from the repository, so they never go
# to the log.
git_log="$RUNNER_TEMP/provenfix-git.txt"
: >"$git_log"
safe_git() {
  git -c core.hooksPath=/dev/null -c core.fsmonitor=false "$@" 2>>"$git_log"
}

args=("$root")
while IFS= read -r prefix; do
  prefix="${prefix#"${prefix%%[![:space:]]*}"}"
  prefix="${prefix%"${prefix##*[![:space:]]}"}"
  [ -z "$prefix" ] || args+=("--allow=$prefix")
done <<<"$INPUT_ALLOW"
# Not in `args`: it does not change which repairs belong to the pull request.
time_limit="--time-limit=${INPUT_TIME_LIMIT:-15}"

# Everything printed from the repository goes into indented Markdown blocks, not
# into the log, where a crafted line could act as a workflow command. Markdown
# treats a bare CR as a newline, so replace it before indenting. Signs that turn
# the direction of the text (U+061C, U+200E, U+200F, U+202A to U+202E and U+2066 to
# U+2069) would show a line other than it is. Count bytes.
quote() {
  LC_ALL=C awk -v limit="$2" -v mode="${3:-summary}" '
    function emit() {
      if (block == "") return
      if (finding) total++
      if (!truncated && length(block) <= limit - used) {
        used += length(block)
        output[++blocks] = block
        if (finding) shown++
      } else {
        truncated = 1
        if (mode == "pr" && repair) failed = 1
      }
      block = ""
    }
    { gsub(/\r/, " "); gsub(/\330\234|\342\200[\216\217\252-\256]|\342\201[\246-\251]/, "?") }
    mode != "diff" && /^[0-9]+ files, [0-9]+ links, / { summary = $0; next }
    mode == "diff" || /^[^ ]/ {
      emit()
      finding = mode != "diff" && /^(FIX|BROKEN|UNVERIFIED|BLOCKED|NOTE|SKIPPED) /
      repair = finding && $1 == "FIX"
    }
    { block = block "    " $0 "\n" }
    END {
      emit()
      if (failed) exit 1
      if (summary != "") {
        print "    " summary
        printf "    Showing %d of %d findings.\n", shown, total
      }
      if (truncated)
        print "    (truncated) Run provenfix fix --dry-run with the same inputs for full output."
      for (i = 1; i <= blocks; i++) printf "%s", output[i]
    }' "$1"
}

# The credential travels in the environment, never on a command line or on disk.
header="AUTHORIZATION: basic $(printf 'x-access-token:%s' "$GH_TOKEN" | base64 | tr -d '\n')"
echo "::add-mask::${header##* }"

# From here on no output is a workflow command until the last line of the step.
resume="provenfix-$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
finish() {
  local status=$?
  if [ "$status" -ne 0 ] && [ -s "$git_log" ]; then
    {
      printf '\n### Messages from Git and gh\n\n'
      quote "$git_log" 20000 diff
    } >>"$GITHUB_STEP_SUMMARY" || true
    echo "provenfix: messages from Git and gh are in the job summary" >&2
  fi
  echo "::$resume::"
}
trap finish EXIT
# One stream, so that nothing can get ahead of the next line.
exec 2>&1
echo "::stop-commands::$resume"

changes=$(safe_git status --porcelain)
[ -z "$changes" ] || die "the checkout has local changes"

report="$RUNNER_TEMP/provenfix-report.txt"
if [ "$dry_run" = "true" ]; then
  diff="$RUNNER_TEMP/provenfix.diff"
  status=0
  GITHUB_TOKEN="$GH_TOKEN" "$PROVENFIX" fix --dry-run "$time_limit" "${args[@]}" >"$diff" 2>"$report" || status=$?
  {
    printf '### provenfix dry run\n\n'
    quote "$report" 400000
    printf '\n'
    quote "$diff" 400000 diff
  } >>"$GITHUB_STEP_SUMMARY"
  if [ "$status" -ne 0 ]; then
    echo "provenfix: preview failed with exit code $status. See the job summary." >&2
    exit "$status"
  fi
  echo "provenfix: dry run written to the job summary"
  exit 0
fi

branch="provenfix/fixes"
base=$(safe_git symbolic-ref --quiet --short HEAD) || die "check out a branch, not a commit"
[ "$base" != "$branch" ] || die "run on a branch other than $branch"

remote="$GITHUB_SERVER_URL/$GITHUB_REPOSITORY.git"
authed_git() {
  GIT_CONFIG_COUNT=2 \
    GIT_CONFIG_KEY_0="http.$GITHUB_SERVER_URL/.extraheader" GIT_CONFIG_VALUE_0="" \
    GIT_CONFIG_KEY_1="http.$GITHUB_SERVER_URL/.extraheader" GIT_CONFIG_VALUE_1="$header" \
    safe_git "$@"
}

# Snapshot the remote before inspecting its PR. An empty expectation on the
# first push means the branch must still be absent.
remote_head() {
  local ref
  ref=$(authed_git ls-remote --refs "$remote" "refs/heads/$branch") || return 1
  printf '%s' "${ref%%[[:space:]]*}"
}
expected=$(remote_head) || die "cannot read the managed branch"

# Look across all bases before fixing files or writing to the remote. The
# owner filter can also match forks owned by the same owner, so check the repo.
pulls=$(gh api --method GET --paginate "repos/$GITHUB_REPOSITORY/pulls" \
  -f state=open -f "head=${GITHUB_REPOSITORY%%/*}:$branch" \
  --jq '.[] | [.number, .base.ref, .head.ref, .head.repo.full_name] | @tsv' 2>>"$git_log") ||
  die "could not look up open pull requests for $branch"
number=
while IFS=$'\t' read -r pr_number pr_base pr_head pr_repo; do
  [[ "$pr_head" == "$branch" && "${pr_repo,,}" == "${GITHUB_REPOSITORY,,}" ]] || continue
  [ "$pr_base" = "$base" ] ||
    die "$branch pull request #$pr_number targets '$pr_base', but this run targets '$base'"
  number=$pr_number
done <<<"$pulls"

# Associate the repair commit with the inputs that determined its coverage.
# Hash the resolved relative path and the effective set of allow prefixes.
# Keep raw paths and prefixes out of commit metadata.
scope=$(
  {
    printf 'v1\0%s\0' "${root#"$workspace"}"
    if ((${#args[@]} > 1)); then
      printf '%s\0' "${args[@]:1}" | LC_ALL=C sort -zu
    fi
  } | sha256sum
)
scope="v1-${scope%% *}"
prior_scope=
prior_old=
if [ -n "$expected" ]; then
  authed_git fetch --quiet --depth=1 "$remote" "$branch"
  [ "$(safe_git rev-parse FETCH_HEAD)" = "$expected" ] ||
    die "managed branch changed during the run; retry"
  prior_scope=$(safe_git log -1 --format='%(trailers:key=Provenfix-Scope,valueonly)' "$expected")
  prior_old=$(safe_git log -1 --format='%(trailers:key=Provenfix-Old)' "$expected")
fi
if [[ -n "$number" && "$scope" != "$prior_scope" ]]; then
  die "repair scope differs or is unknown. Restore the original path and allow list or review and close the existing PR first."
fi

status=0
GITHUB_TOKEN="$GH_TOKEN" "$PROVENFIX" fix --write "$time_limit" "${args[@]}" >"$report" 2>&1 || status=$?
{
  printf '### provenfix\n\n'
  quote "$report" 800000
} >>"$GITHUB_STEP_SUMMARY"
[ "$status" -eq 0 ] || die "repair failed with exit code $status; see the job summary"
report_has() {
  local result=0
  LC_ALL=C grep -E "$1" "$report" >/dev/null || result=$?
  [ "$result" -le 1 ] || die "cannot read the repair report"
  [ "$result" -eq 0 ]
}
# The branch is rebuilt, so a repair that was not checked again would be lost.
if [ -n "$number" ] && report_has '^CUT SHORT: '; then
  die "the run reached its time limit, so the pull request stays as it is. Raise time-limit, and the limit of the job with it."
fi

diff_status=0
safe_git diff --quiet || diff_status=$?
[ "$diff_status" -le 1 ] || die "cannot compare the checkout"

# The report escapes tabs. Keep each document and old address together,
# including duplicates, but drop the line number because it can move.
current="$RUNNER_TEMP/provenfix-old.txt"
LC_ALL=C awk '
  /^FIX / {
    file = substr($0, 5)
    if (!sub(/:[0-9]+$/, "", file) || !length(file)) exit 1
    if ((getline) != 1 || !/^  - ./) exit 1
    print file "\t" substr($0, 5)
  }' "$report" >"$current" || die "missing document or old address in the repair report"
if [ "$diff_status" -eq 0 ] && [ -s "$current" ]; then
  die "the report lists repairs but the checkout has no changes"
fi
record=$(base64 -w 0 <"$current")
record="Provenfix-Old: $record"

# Read regular tracked documents after --write. A confirmed repair may
# itself have removed an earlier address (for example a local fragment).
documents() {
  local entry file LC_ALL=C
  safe_git -C "$root" ls-files --stage -z -- . |
    while IFS= read -r -d '' entry; do
      [[ $entry == 100* ]] || continue
      file=$root/${entry#*$'\t'}
      case "${file,,}" in
        *.md|*.mdx|*.markdown|*.rst) ;;
        *) continue ;;
      esac
      [[ -f "$file" && ! -L "$file" ]] || return 1
      cat -- "$file" 2>>"$git_log" || return 1
      printf '\n'
    done
}

unconfirmed() {
  # Match like report::clean, including backticks, controls and direction
  # signs. A literal question mark in a query is still just a byte.
  # Git may have checked out a document as UTF-16LE.
  documents | tr -d '\000' | LC_ALL=C awk '
    function clean(s) {
      gsub(/`/, "\047", s)
      gsub(/[[:cntrl:]]|\302[\200-\237]|\330\234|\342\200[\216\217\250-\256]|\342\201[\246-\251]/, "?", s)
      return s
    }
    FILENAME == ARGV[1] {
      old = clean(substr($0, index($0, "\t") + 1))
      if (!length(old)) exit 1
      pairs[$0]++
      pending[old]++
      next
    }
    FILENAME == ARGV[2] {
      if (pairs[$0] > 0) {
        pairs[$0]--
        old = clean(substr($0, index($0, "\t") + 1))
        if (--pending[old] == 0) delete pending[old]
      }
      next
    }
    {
      line = clean($0)
      # A longer address can precede an exact match on the same line.
      for (old in pending) {
        rest = line
        while ((at = index(rest, old))) {
          if (substr(rest, at + length(old), 2) !~ /^([a-zA-Z0-9\/]|-[a-zA-Z0-9])/) {
            count += pending[old]
            delete pending[old]
            break
          }
          rest = substr(rest, at + 1)
        }
      }
    }
    END { print count + 0 }' "$previous" "$current" -
}

if [[ -n "$number" && -n "$prior_old" && "$prior_old" != "$record" ]]; then
  previous="$RUNNER_TEMP/provenfix-previous.txt"
  printf '%s' "${prior_old#Provenfix-Old: }" | base64 --decode >"$previous" ||
    die "cannot read the earlier repairs"
  [ -s "$previous" ] || die "empty record of earlier repairs"
  missing=$(unconfirmed) || die "cannot check the tracked documents for earlier repairs"
  if [ "$missing" -gt 0 ]; then
    if [ "$diff_status" -eq 0 ]; then
      die "an earlier address is still in a tracked document, so the pull request stays open."
    fi
    message="This run could not confirm $missing earlier repair"
    if [ "$missing" -ne 1 ]; then message+=s; fi
    message+=", so the pull request stays as it is."
    printf '\n%s\n' "$message" >>"$GITHUB_STEP_SUMMARY"
    die "$message"
  fi
fi

if [ "$diff_status" -eq 0 ]; then
  if [ -n "$number" ]; then
    # An empty diff alone is not evidence that earlier repairs are obsolete.
    # Require the CLI's final totals, even if the rendered summary was truncated.
    complete='^[0-9]+ files, [0-9]+ links, [0-9]+ distinct external URLs: 0 fixable, [0-9]+ broken, ([0-9]+) unverified \(([0-9]+) uncertain repairs\), 0 blocked, [0-9]+ notes, 0 files skipped; unverified links fail only with check --strict$'
    [[ $(tail -n 1 "$report") =~ $complete && ( -n "$prior_old" || ${BASH_REMATCH[1]} == "${BASH_REMATCH[2]}" ) ]] ||
      die "incomplete scan or missing totals, keeping the pull request open. Review the job summary and retry."
    # Only commits predating the address record need the old message checks.
    if [ -z "$prior_old" ]; then
      no_answer='cannot connect \(DNS|GitHub lookup without a result: |https was not compared: |without showing the page|login or error page'
      if report_has "$no_answer"; then
        die "a site could not be reached, keeping the pull request open. Review the job summary and retry, or close it by hand."
      fi
    fi
    [[ -n "$expected" && $(remote_head) == "$expected" ]] ||
      die "managed branch changed during the run; retry"
    gh pr close "$number" --repo "$GITHUB_REPOSITORY" >>"$git_log" 2>&1
  fi
  echo "provenfix: nothing to fix"
  exit 0
fi

# Report::render groups each FIX with its indented evidence. Reserve room for
# the introduction and truncation marker. Reject any loss of repair evidence
# before changing the branch or writing to GitHub.
body="$RUNNER_TEMP/provenfix-body.md"
{
  printf 'Links replaced by provenfix, each with the evidence for the replacement. '
  printf 'Other findings are listed for information; nothing was changed for them.\n\n'
} >"$body"
if ! quote "$report" 59000 pr >>"$body"; then
  rm -f "$body"
  die "cannot fit every repair and its evidence in the 60000-byte PR body; narrow the path input"
fi

# Git can convert a file when it is added. The commit must hold the repairs and
# nothing else, so refuse filters, ident and encodings, and then compare the
# lines and their endings.
attributes="$RUNNER_TEMP/provenfix-attributes"
safe_git diff --name-only -z |
  safe_git check-attr -z --stdin filter ident working-tree-encoding >"$attributes"
while IFS= read -r -d '' _ && IFS= read -r -d '' _ && IFS= read -r -d '' value; do
  case "$value" in
    unspecified | unset) ;;
    *) die "a repaired document uses a Git filter or encoding, such as Git LFS or ident; choose a path without it or repair it by hand" ;;
  esac
done <"$attributes"

safe_git checkout --quiet -B "$branch"
safe_git add --update
repaired=$(awk '
  /^FIX / { place = $0 }
  /^  - / { old = substr($0, 5) }
  /^  \+ / && substr($0, 5) != old { lines[place] }
  END { n = 0; for (line in lines) n++; print n }' "$report")
staged() {
  safe_git diff --cached --minimal --text --no-color --no-renames --no-ext-diff --no-textconv "$@"
}
changed=$(staged --numstat |
  awk '{ n += ($1 > $2 ? $1 : $2) } END { print n + 0 }')
[ "$changed" -le "$repaired" ] ||
  die "the commit would change $changed lines for $repaired repaired lines. Commit the line ending changes first, for example with git add --renormalize."
endings=$(staged --unified=0 |
  LC_ALL=C awk '/^-/ { n += gsub(/\r/, "") } /^\+/ { n -= gsub(/\r/, "") } END { print n + 0 }')
[ "$endings" -eq 0 ] ||
  die "the commit would change line endings. Commit that change first, for example with git add --renormalize."
[ -s "$current" ] || die "no old addresses for the repairs"
safe_git -c user.name=provenfix -c user.email= -c commit.gpgsign=false \
  commit --quiet --message "docs: fix broken links" --message "Provenfix-Scope: $scope
$record" >>"$git_log"

diff_status=1
if [[ "$scope" == "$prior_scope" && "$prior_old" == "$record" ]]; then
  diff_status=0
  safe_git diff --quiet "$expected" HEAD || diff_status=$?
  [ "$diff_status" -le 1 ] || die "cannot compare the managed branch"
fi
if [ "$diff_status" -eq 0 ]; then
  echo "provenfix: $branch is already up to date"
else
  authed_git push --quiet "--force-with-lease=refs/heads/$branch:$expected" \
    "$remote" "HEAD:refs/heads/$branch" || die "managed branch push rejected; retry"
fi

if [ -n "$number" ]; then
  gh pr edit "$number" --repo "$GITHUB_REPOSITORY" --body-file "$body" 2>>"$git_log"
else
  gh pr create --repo "$GITHUB_REPOSITORY" --base "$base" --head "$branch" \
    --title "docs: fix broken links" --body-file "$body" 2>>"$git_log" ||
    die "branch pushed, but the pull request was not created. The reason is in the job summary. Often the workflow lacks pull-requests: write, or this is off: Settings > Actions > General > Allow GitHub Actions to create and approve pull requests"
fi
