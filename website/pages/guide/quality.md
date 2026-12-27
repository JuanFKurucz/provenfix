---
description: "provenfix quality finds small mistakes in documents and source files, offline: skipped heading levels, invalid JSON, conflict marks."
---

# Code and documentation rules

`provenfix quality` looks for small mistakes in documents and source files: a skipped heading level, an image without a description, JSON that does not parse, a merge conflict left in a file, a test marked `only`. It runs offline and changes nothing.

Look first. With this option, a finding does not make the command fail:

```sh
provenfix quality . --fail-on never
```

Choose the rules you want by family or by ID:

```sh
provenfix quality docs --only HDG,A11Y,REF --fail-on warning
```

[All rules](../reference/rules.md)

## When it fails

Errors end with exit code 1. Warnings do not, unless you add `--fail-on warning`.

## Other formats

- `--format json` has each finding with its place.
- `--format sarif` is for code scanning tools.
- `--format summary` has only counts, without names of files.

```json
{"errors":1,"files":1,"rules":{"JSON001":1},"skipped":0,"warnings":0}
```

## Before each commit

```sh
provenfix install-hook --incoming --quality
```

This works only if the repository has no hook yet. [What to do with an existing hook](pre-commit.md#you-already-have-a-hook)

The rules read text patterns, so keep your compiler, linter and tests. [What each family covers](https://github.com/JuanFKurucz/provenfix/blob/main/docs/quality.md#coverage-and-limits)
