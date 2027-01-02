#!/usr/bin/env bash
# Exercise release verification without compiling or packaging anything.
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

cat >"$work/cargo" <<'EOF'
#!/usr/bin/env bash
set -eu
# An ordinary test accepts a matching list, even with one known wrong edit.
case "$*" in
  'test --locked'|'test --locked --test benchmark') exit 0 ;;
  'test --locked --test benchmark -- --gate')
    [[ $# == 6 ]] || exit 2
    echo gate >>"$LOG"
    [[ $WRONG == 0 ]] || exit 101
    ;;
  *) exit 2 ;;
esac
EOF
chmod +x "$work/cargo"
export PATH="$work:$PATH" LOG="$work/calls"
[[ $(command -v cargo) == "$work/cargo" ]]

expect() {
  : >"$LOG"
  local status=0
  WRONG=$1 bash scripts/check.sh release || status=$?
  if [[ $(cat "$LOG") != gate || $status != "$2" ]]; then
    echo "FAIL: release check with $1 wrong edits expected exit $2, got $status" >&2
    exit 1
  fi
}
expect 1 101
expect 0 0

awk '
  /^  build:$/ { build = 1 }
  /^  publish:$/ { build = 0 }
  build && /^      - run: bash scripts\/check\.sh release$/ { gate = 1 }
  build && gate && /^ +(- )?(if|continue-on-error):/ { exit 1 }
  build && /cargo build|tar -C|actions\/upload-artifact/ && !gate { exit 1 }
  END { if (!gate) exit 1 }
' .github/workflows/release.yml || {
  echo 'FAIL: release must require the benchmark before building or uploading' >&2
  exit 1
}
echo 'ok - release requires a clean benchmark before packaging'

awk '
  /^  publish:$/ { publish = 1 }
  publish && /^    if: github\.event_name == .push.$/ { tag = 1 }
  /gh release create/ { if (!publish || !/ --draft$/) exit 1; draft = 1 }
  END { if (!tag || !draft) exit 1 }
' .github/workflows/release.yml || {
  echo 'FAIL: only a tag may make a release, and only as a draft' >&2
  exit 1
}
echo 'ok - only a tag makes a release, as a draft'
