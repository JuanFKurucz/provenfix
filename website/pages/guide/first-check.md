---
description: "How to check a folder of Markdown, MDX or reStructuredText for broken links, see the suggested repairs as a diff, and write them."
---

# Check a folder

```sh
provenfix check docs
```

This looks for `.md`, `.markdown`, `.mdx` and `.rst` files in `docs`, checks the links and prints a report. It changes nothing.

Some files are left out: those that `.gitignore` or `.ignore` name, symbolic links, and Git repositories inside this one. A document that cannot be read, or is larger than 2 MiB, is listed as `SKIPPED`.

The command ends with exit code 1 if a link is broken or has a repair, so a script can stop there. **Exit code 0 does not say that every link works.** Some links cannot be checked, and they do not fail the check unless you add `--strict`. [What each label means](report.md)

## See the repairs

```sh
provenfix fix docs
```

The report goes to stderr and the diff to stdout. Still nothing is written, so you can save the diff and read it first:

```sh
provenfix fix docs > links.diff
```

On the screen, `?` stands for characters that cannot be shown. The saved diff has the real ones.

## Apply them

A repair can be wrong. Apply only what you have read and agree with.

**To apply exactly the diff that you read,** use Git, from the folder that was checked:

```sh
cd docs
git apply ../links.diff
```

**To let provenfix write the repairs,** commit or save your other changes first, and run:

```sh
provenfix fix --write docs
git diff
```

!!! warning "Before you use --write"

    - It checks everything again. If a website or a file changed since your preview, the repairs can be different from the ones you read.
    - Do not save the documents while it runs. If one of them changes, provenfix writes nothing, or tells you which files were written.
    - Each repaired file is replaced by a new one. Special access rules on it are lost, so others may be able to read it. A hard link to it keeps the old text.
    - If you stop it, files named `.provenfix-*` can stay in the folder. Delete them.

Then run `provenfix check docs` again to see what is left for you.

## Leave some links alone

`--allow` skips every link that starts with a text. You can use it more than once.

```sh
provenfix check --allow https://www.linkedin.com/ --allow ../generated/ docs
```

The text is compared with the link as it is written in the document. Sample addresses, such as those on `example.com` or `localhost`, are always skipped.

## How long it takes

Most of the time goes into waiting for other servers. Requests to one host are 50 ms apart, and at most eight run at once. In one measurement, 4219 web addresses took about 12 minutes.

After 15 minutes, provenfix starts no new request and prints the report. A `CUT SHORT` line then says how many addresses were not fully checked. To give it more time, add `--time-limit 30`, in minutes.

A site can refuse many requests in a short time. Its links are then `UNVERIFIED`, so wait before you run it again.

Next: [read a report](report.md).
