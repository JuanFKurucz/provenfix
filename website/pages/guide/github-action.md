---
description: "How the provenfix GitHub Action checks links and keeps one pull request open with the repairs. Tried only in our own test repository."
---

# GitHub Action

!!! warning "Tried only in our own test repository"

    So far the Action has run on GitHub only in our own test repository: a preview, a run that opened a pull request, and a run with nothing new. [Issue 1](https://github.com/JuanFKurucz/provenfix/issues/1) has the links. The other cases are tested on a local repository.

## Preview

By default the Action only shows the report and the diff in the summary of the run. It needs read access and nothing more.

A broken link does not make this run fail. To stop a change with a broken link, run `provenfix check` in your own workflow. If you run `provenfix fix` there, send its output to a file, because the log can read a line of the diff as a command.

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
      - uses: JuanFKurucz/provenfix@<full commit SHA> # the commit you reviewed
        with:
          dry-run: "true"
```

Replace `<full commit SHA>` with a commit of provenfix that you have read.

## One pull request with the repairs

1. Set `dry-run: "false"`.
2. Under `permissions`, change `contents` to `write` and add `pull-requests: write`.
3. In **Settings → Actions → General**, turn on **Allow GitHub Actions to create and approve pull requests**.

4. Check out a branch, not a tag or a commit.
5. Use the same `concurrency` group in every workflow that uses this Action.

There is at most one pull request, from the branch `provenfix/fixes`. Its text lists each changed link with the reason. Do not commit to that branch: the Action builds it again from the base.

When a run finds no fixes, the Action checks the old addresses recorded in the repair commit. If any remain in tracked documents under `path`, the run fails and leaves the pull request and branch unchanged. If all are gone, the Action closes the pull request and keeps the branch. It can do this even if another link is unverified or a site is down.

Skipped files, blocked requests, missing totals or reaching the time limit prevent closure. If the repair commit has no record of the old addresses, the pull request stays open. You must close it by hand.

**Read the pull request before you merge it.** The owner of a site that you link to decides where its address redirects.

## When the run stops

| Reason | What to do |
| --- | --- |
| The time limit was reached while the pull request is open | Raise `time-limit`, which is 15 minutes by default. Keep `timeout-minutes` of the job well above it. |
| The open pull request has another base, `path` or `allow` | Go back to the old values, or review and close that pull request first. |
| The list of repairs is too long for one pull request | Choose a smaller `path`. |
| A repaired file uses Git LFS or another Git filter | Repair that file yourself. |

If the summary of the job holds only a part of the report, run `provenfix fix` on your computer with the same folder and `--allow` list.

GitHub does not start your other workflows for a pull request that was made with the default token. Close it and open it again, or give the Action a token of your own.

[All inputs](../reference/action.md) and [everything it does](https://github.com/JuanFKurucz/provenfix#github-action)
