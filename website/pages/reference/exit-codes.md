---
description: "The exit codes of the provenfix commands, for scripts and CI."
---

# Exit codes

| Command | 0 | 1 | 2 | 3 |
| --- | --- | --- | --- | --- |
| `check` | no `FIX` and no `BROKEN` | a `FIX` or a `BROKEN` | wrong use, or an error | not used |
| `check --strict` | the same, nothing is `UNVERIFIED`, `BLOCKED` or `SKIPPED`, and the time limit stopped no request | a `FIX` or a `BROKEN` | wrong use, or an error | no `FIX` or `BROKEN`, but something could not be checked, or the time limit stopped a request |
| `fix`, `fix --write` | finished, also when broken links are left | not used | wrong use, or an error | not used |
| `quality` | no finding that fails | a finding that fails | wrong use, or an error | not used |
| `install-hook` | the hook is installed | not used | wrong use, an existing hook, or an error | not used |

`quality` fails on errors. With `--fail-on warning` it also fails on warnings, and with `--fail-on never` on neither.

When `fix --write` ends with 2, read the message and run `git diff` to see if files were written.
