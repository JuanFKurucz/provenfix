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
| `token` | `${{ github.token }}` | Token used for the GitHub API, the branch push and the pull request. |
