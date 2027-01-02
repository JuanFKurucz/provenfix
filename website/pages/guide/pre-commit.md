---
description: "A Git pre-commit hook that checks the local links of the documents you are about to commit. It makes no web request."
---

# Check before each commit

The hook checks the documents that you are about to commit. It reads local links only, makes no web request, and changes no file.

## Install it

First see what it says about your staged files:

```sh
provenfix check --staged
```

Then choose one of these:

```sh
provenfix install-hook                        # links in the documents you commit
provenfix install-hook --incoming             # also links that your change breaks in other pages
provenfix install-hook --incoming --quality   # also the code and documentation rules
```

From then on, a `BROKEN` or `FIX` stops the commit. Correct the link, stage the file and commit again. `UNVERIFIED` links do not stop it.

The hook reads the staged files, not the ones in your folder. A correction that you forgot to stage does not hide a broken link. Links to symbolic links and into submodules are `UNVERIFIED`.

## Links that your change breaks

If you delete a file or change a heading, a page that you did not touch may link to it. With `--incoming`, provenfix also reads the Markdown pages that did not change, and reports the links that worked in the last commit and do not work now. Links that were already broken are left out. If you moved a file without changing it, and no other file has the same content, a broken link to it also shows the new path. It takes longer in a large repository.

## You already have a hook

`install-hook` never changes an existing hook, not even its own, and stops if `core.hooksPath` is set. Add the lines you want to your hook instead:

```sh
provenfix check --staged --incoming || exit $?
provenfix quality --staged || exit $?
```

## With the pre-commit framework

Keep `provenfix` on your `PATH`, add this to `.pre-commit-config.yaml`, and run `pre-commit install`. Do not run `install-hook` as well.

```yaml
repos:
  - repo: local
    hooks:
      - id: provenfix-incoming
        name: Check staged links and newly broken incoming links
        entry: provenfix check --staged --incoming
        language: system
        pass_filenames: false
        always_run: true
```

Keep `always_run: true`. Without it, a commit that only deletes files may not be checked.

## The hook printed nothing

That is normal when no document is staged. To see what was looked at:

```sh
provenfix check --staged --explain
```

## Remove the hook

Find the file and read it:

```sh
git rev-parse --git-path hooks/pre-commit
```

Delete it only if provenfix made it. If it has other checks, remove only the lines of provenfix. All linked worktrees of a repository share the hook.

The hook keeps the full path of the program. If you move `provenfix`, or want another of the options above, remove the hook and install it again.
