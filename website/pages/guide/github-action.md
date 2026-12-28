---
description: "Preview documentation link repairs with the provenfix GitHub Action and review the permissions for an optional pull request."
---

# GitHub Action

!!! warning "Pull request trial pending"

    Tests cover a local Git remote with a stand-in for `gh`. [Issue 1](https://github.com/JuanFKurucz/provenfix/issues/1) tracks creating and updating a real pull request on GitHub.

## Preview

By default the Action only shows the report and the diff in the summary of the run. It needs read access and nothing more.

Even a preview visits linked sites and can include full URLs and nearby text in the summary. Read the [privacy policy](https://github.com/JuanFKurucz/provenfix/blob/main/PRIVACY.md) before scanning private documents.

A broken link does not make this run fail. To stop a change with a broken link, run `provenfix check` in your own workflow.

It works on github.com, on a Linux runner, and builds provenfix from source on each run. It runs on `schedule`, `workflow_dispatch` and `push`. On `pull_request` it can only preview.

```yaml
name: provenfix
on:
  schedule:
    - cron: "23 5 * * 1"
  workflow_dispatch:
permissions:
  contents: read
concurrency:
  group: provenfix-fixes
  cancel-in-progress: false
jobs:
  links:
    runs-on: ubuntu-24.04
    timeout-minutes: 30
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: JuanFKurucz/provenfix@7bf11472a9799e597589680b1524d0df703b6db2 # development snapshot
        with:
          dry-run: "true"
```

Review the pinned development commit. Save the workflow as `.github/workflows/provenfix.yml` on your default branch. Choose **Actions → provenfix → Run workflow** and open the run summary.

## One pull request with the repairs

1. Set `dry-run: "false"`.
2. Under `permissions`, change `contents` to `write` and add `pull-requests: write`.
3. In **Settings → Actions → General**, turn on **Allow GitHub Actions to create and approve pull requests**.
4. Check out a branch, not a tag or a commit.
5. Use the same `concurrency` group in every workflow that uses this Action.

There is at most one pull request, from the branch `provenfix/fixes`. Its text lists each changed link with the reason. Do not commit to that branch: the Action builds it again from the base.

When a complete scan finds nothing to repair, the Action closes the pull request and keeps the branch. An incomplete scan can stop it from closing the pull request. A temporary change on a linked site can still make a repair disappear from a later run. See [known cases](https://github.com/JuanFKurucz/provenfix/issues/111).

**Read the pull request before you merge it.** The owner of a site that you link to decides where its address redirects.

## When the run stops

| Reason | What to do |
| --- | --- |
| The time limit was reached while the pull request is open | Raise `time-limit`, which is 15 minutes by default. Keep `timeout-minutes` of the job well above it. |
| The open pull request has another base, `path` or `allow` | Go back to the old values, or review and close that pull request first. |
| The list of repairs is too long for one pull request | Review and merge or close any open repair pull request before choosing a smaller `path`. |
| A repaired file uses Git LFS or another Git filter | Repair that file yourself. |

If the summary of the job holds only a part of the report, run `provenfix fix` on your computer with the same folder and `--allow` list.

When the default token opens or updates a pull request, GitHub can hold its checks for approval. After reviewing the changes, someone with write access can select **Approve workflows to run** on the pull request.

[All inputs](../reference/action.md) and [everything it does](https://github.com/JuanFKurucz/provenfix#github-action)
