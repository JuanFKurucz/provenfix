# Quality checks and incoming links

Build the CLI from this checkout with `cargo install --locked --path .`.
These checks run offline. They never execute examples, rewrite files or
stage changes. The default hook continues to check staged links only.

## Try it without blocking a commit

```sh
provenfix quality . --fail-on never
provenfix quality --staged --format summary --fail-on never
provenfix quality docs --only HDG,A11Y,REF --fail-on warning
provenfix quality --only MRG --only JSON001 --format sarif
provenfix quality --list-rules
```

Choose either a directory or `--staged`. Git mode checks the index, including
on the first commit and during partial staging. A working copy fix only
counts after you stage it. To run a reproducible example from the source
tree, build with `cargo build --locked` and run
`bash scripts/demo-quality.sh`.

## Understand the report

The text report shows relative paths and one-based line numbers. JSON adds
structured findings and counts. SARIF 2.1.0 carries results for CI tools.
Those formats can identify files. For local measurement, use
`--format summary`. Its JSON contains only `files`, `skipped`, `errors`,
`warnings` and a `rules` object with counts by ID. The CLI sends and saves
nothing. For example, a single invalid JSON file gives this summary.

```json
{"errors":1,"files":1,"rules":{"JSON001":1},"skipped":0,"warnings":0}
```

By default, errors return 1 and warnings return 0. With `--fail-on warning`
either severity returns 1. With `--fail-on never` findings return 0.
Usage and operational failures still return 2. Skipped files are counted
separately. Filters accept exact IDs or family names, ignore case and
combine by union. Filters apply before counts and exit status.

| Family | Rules in numeric order, starting at 001 | Error IDs |
| --- | --- | --- |
| A11Y | Empty image alt text, unnamed link, generic link text | None |
| FNC | Unclosed fence, missing language, invalid fenced JSON | FNC003 |
| HDG | Skipped level, empty heading, additional H1, duplicate sibling | None |
| REF | Duplicate definition, undefined explicit reference, unused definition | None |
| JSON | Invalid JSON or JSONL record, duplicate key, parser limit | JSON001 |
| MRG | Complete unresolved Git conflict outside Markdown code blocks | MRG001 |
| PY | Mutable default literal, bare except, tuple condition | None |
| RST | Rust `dbg!`, `todo!`, `unimplemented!` | None |
| TST | Focused JavaScript or TypeScript test or suite | TST001 |
| WSP | Mixed line endings, missing final newline, trailing whitespace | None |

## Check what a change breaks

Run `provenfix check --staged --incoming` after moving a target or
changing a heading. It checks staged documents normally. When a tracked
file disappears or a Markdown document is added or changed, it also scans unchanged
Markdown pages. For those pages it reports local links that worked at
`HEAD` and now break or need repair. Pre-existing broken links in unchanged
pages stay out of the way. If the earlier target cannot be read, a link that
does not resolve now is `UNVERIFIED`. A first commit has no previous snapshot.
Scanning both trees costs more in large repositories.

For a repository with no pre-commit hook, run
`provenfix install-hook --incoming --quality`. You can choose either
option independently. In an existing hook, preserve the original checks
and their failure handling. Use these commands at the appropriate point.

```sh
provenfix check --staged --incoming || exit $?
provenfix quality --staged || exit $?
```

The pre-commit framework can use the hook IDs `provenfix-incoming` and
`provenfix-quality` from this revision with the matching CLI on PATH.
Select one of `provenfix` and `provenfix-incoming` to avoid duplicate
checks. Incoming checks must run even on a deletion-only commit.

## Coverage and limits

- Quality scans common source, configuration and documentation files.
  Directory scans honor ignore rules and skip nested Git repositories.
  Both modes exclude symlinks, common build and dependency directories,
  selected lockfiles and minified JS and CSS. Unreadable, binary and
  non-UTF-8 input and files larger than 2 MiB count as skipped, and so
  do ignore files that are not used because they are a symlink that leads
  out of the scanned folder or is above it.
- Markdown rules apply to MD, Markdown and MDX. Embedded components can
  affect interpretation. Decorative images may have intentionally empty
  alt text. Duplicate reference detection covers single-line, top-level
  definitions. JSON examples require a closed fence marked `json` and a
  block of at most 64 KiB. A larger one gives the warning `JSON003`. Mark examples with comments as `jsonc`.
- Comments and a comma before `}` or `]` are allowed in common settings, such
  as tsconfig, `turbo.json` and those in `.vscode`. The rest of these files is
  checked like any JSON. JSON Lines reports up to 20 findings per rule per
  file. Each record must contain a value.
- Source checks use lexical patterns. Focused tests are checked in
  conventional JS and TS test paths. Rust aliases and complex conditional
  compilation can escape detection. Python checks skip ambiguous cases
  and logical lines over 4,096 tokens. Keep running compilers and tests.
- Whitespace rules report each problem once per file and preserve the
  standard two-space Markdown hard break.
