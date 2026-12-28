---
description: "Every input of the provenfix GitHub Action, with its default."
---

# Action inputs

*Made from `action.yml` by `website/reference.py`.*

| Input | Default | Meaning |
| --- | --- | --- |
| `path` | `.` | Directory to scan, relative to the workspace. |
| `allow` | empty | URL prefixes to leave alone, one per line. |
| `dry-run` | `true` | Use true for preview or false to maintain a pull request. Case is ignored. Empty and invalid values fail. |
| `time-limit` | `15` | Minutes after which no new request starts, from 1 to 1440. Keep the limit of the job well above it. |
| `token` | `${{ github.token }}` | Token used for the GitHub API, the branch push and the pull request. |
