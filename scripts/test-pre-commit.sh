#!/usr/bin/env bash
# Exercise the installed hook with real Git commits and synthetic documents.
set -euo pipefail
binary=$(realpath -- "$1")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cd "$work"
local_vars=$(git rev-parse --local-env-vars)
while IFS= read -r key; do unset "$key"; done <<<"$local_vars"
export HOME="$work/home" GIT_CONFIG_NOSYSTEM=1 GIT_ALLOW_PROTOCOL=file
export GIT_CONFIG_GLOBAL="$HOME/.gitconfig" PATH="$work/bin:$PATH"
mkdir -p "$HOME" bin repo/docs
ln -s "$binary" bin/provenfix

expect() {
  local expected=$1 status=0
  shift
  "$@" >"$work/output" 2>&1 || status=$?
  if [[ $status != "$expected" ]]; then
    cat "$work/output" >&2
    echo "Expected exit $expected, got $status for $*" >&2
    exit 1
  fi
}

expect 2 provenfix check --staged
expect 2 provenfix install-hook
cd repo
git init -q -b main
git config user.name test
git config user.email test@example.invalid
git config core.hooksPath custom-hooks
expect 2 provenfix install-hook
[[ ! -e custom-hooks/pre-commit ]]
git config --unset core.hooksPath
mkdir -p .git/hooks
printf '# existing hook\n' >.git/hooks/pre-commit
expect 2 provenfix install-hook
grep -Fxq '# existing hook' .git/hooks/pre-commit
rm .git/hooks/pre-commit
mkdir "$work/it's a directory"
cp "$binary" "$work/it's a directory/lm"
"$work/it's a directory/lm" install-hook
[[ -x .git/hooks/pre-commit ]]
grep -Fq '/lm' .git/hooks/pre-commit
expect 2 provenfix check --staged docs

# The first commit has no HEAD. The working tree looks fixed, the index is not.
printf '[missing](new.md)\n' >docs/start.md
git add docs/start.md
before=$(git write-tree)
printf 'working copy\n' >docs/start.md
printf '# Not staged\n' >docs/new.md
expect 1 git commit -qm broken
grep -Fq 'BROKEN docs/start.md:1' "$work/output"
[[ $(git write-tree) == "$before" ]]
grep -Fxq 'working copy' docs/start.md
if git rev-parse --verify HEAD >/dev/null 2>&1; then exit 1; fi
echo 'ok - broken staged link blocks the first commit without changing the index or working tree'

# Both the source and target have unstaged edits that must stay out of the check.
printf '# Getting Started\n' >docs/new.md
printf '[read](new.md#Getting_Started)\n' >docs/start.md
git add docs/start.md docs/new.md
expect 1 git commit -qm fixable
grep -Fq 'FIX docs/start.md:1' "$work/output"
grep -Fq 'new.md#getting-started' "$work/output"
printf '[read](new.md#getting-started)\n' >docs/start.md
git add docs/start.md
printf '[bad](absent.md)\n' >docs/start.md
printf '# Different\n' >docs/new.md
expect 0 git commit -qm clean
git show HEAD:docs/start.md | grep -Fq 'new.md#getting-started'
grep -Fq 'absent.md' docs/start.md
grep -Fq 'Different' docs/new.md
echo 'ok - fixable anchor blocks, staged correction passes with unrelated unstaged edits'

printf '[local](../docs/new.md#getting-started) [web](https://example.invalid/)\n' >'docs/a b.MDX'
git add 'docs/a b.MDX'
expect 0 provenfix check --staged --strict
grep -Fq '1 files, 2 links, 0 distinct external URLs' "$work/output"
git mv 'docs/a b.MDX' 'docs/renamed.markdown'
git rm -q --cached docs/new.md
expect 1 provenfix check --staged
grep -Fq 'BROKEN docs/renamed.markdown:1' "$work/output"
expect 0 provenfix check --staged --allow ../docs/
expect 0 git add docs/new.md
expect 1 provenfix check --staged
grep -Fq 'no anchor' "$work/output"
git restore --staged docs/new.md
expect 0 git commit -qm second
echo 'ok - deleted targets, changed anchors, spaces, mixed case, allow list and offline URLs'

printf '[old](absent.md)\n' >old.md
git add old.md
printf 'commit just this file\n' >file.txt
git add file.txt
expect 0 git commit -qm baseline --only file.txt
git diff --cached --name-only | grep -Fxq old.md
expect 1 provenfix check --staged
expect 0 provenfix check --staged --allow absent.md
git restore --staged old.md
printf '[generated](unpublished.html)\n' >docs/page.md
git add docs/page.md
expect 3 provenfix check --staged --strict
expect 0 git commit -qm generated
printf 'one\n' >file.txt
git add file.txt
expect 0 provenfix check --staged
[[ ! -s "$work/output" ]]
expect 0 git commit -qm other
echo 'ok - strict status and silent no-op for non-document changes'

mkdir "$work/combined"
cd "$work/combined"
git init -q -b main
git config user.name test
git config user.email test@example.invalid
expect 0 provenfix install-hook --incoming --quality
printf '[guide](guide.md#start)\n' >index.md
printf '# Start\n' >guide.md
git add index.md guide.md
expect 0 git commit -qm baseline
git rm -q --cached guide.md
expect 1 git commit -qm deletion
grep -Fq 'BROKEN index.md:1' "$work/output"
git add guide.md
printf '{\n' >config.json
git add config.json
printf '{}\n' >config.json
expect 1 git commit -qm invalid
grep -Fq 'JSON001' "$work/output"
git add config.json
expect 0 git commit -qm repaired
echo 'ok - combined hook checks incoming links and staged quality before committing'
