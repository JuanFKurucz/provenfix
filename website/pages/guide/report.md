---
description: "What FIX, BROKEN, UNVERIFIED and NOTE mean in a provenfix report, with the file, the line and the reason for each link."
---

# Read a report

Each finding has a label, the file and line, the link, and the reason.

```text
FIX guide.md:2
  - #Getting_Started
  + #getting-started
  guide.md has no anchor #Getting_Started; #getting-started is the only anchor with the same letters and digits
BROKEN guide.md:3
  #ReSign
  no anchor #ReSign in guide.md
UNVERIFIED guide.md:4
  api.html
  not in the tree; it may be generated when the site is built
1 files, 3 links, 0 distinct external URLs: 1 fixable, 1 broken, 1 unverified (0 uncertain repairs), 0 blocked, 0 notes, 0 files skipped; unverified links fail only with check --strict
```

| Label | What it means | What you do |
| --- | --- | --- |
| `FIX` | There is a new address, and it passed the checks. It can still be wrong. | Look at the new address. Apply it if it is the right one. |
| `BROKEN` | The page, file or heading is not there, or the host name is not found. Sometimes the reason names a new address that you have to write by hand. | Read the reason, then correct the link. |
| `UNVERIFIED` | provenfix cannot tell. The server was too slow or gave another error, the connection or TLS failed, a missing file is one that `.gitignore` excludes, the time of the run was over, the page may be made by a site generator, the host is in a local network, or a repair did not pass every check. | Check the link yourself. It may be broken. |
| `BLOCKED` | A rule stopped the request, for example because the address, or a redirect, leads to a private network. | Read the reason. |
| `NOTE` | Look at this link. Often it redirects to another page. | Open it and see if it is still the right page. |
| `SKIPPED` | The document could not be read, or is too large. | Its links were not checked. |

## What makes the check fail

`FIX` and `BROKEN` do: the command ends with exit code 1.

`UNVERIFIED`, `BLOCKED` and `SKIPPED` do not, so a broken link can pass. To stop on them too, add `--strict`:

```sh
provenfix check --strict docs
```

It ends with exit code 3 when something could not be checked, or the time limit was reached, and there is no `FIX` or `BROKEN`. `NOTE` never makes the check fail.

## Why `#ReSign` has no repair

The page has the headings `Re sign` and `Resign`. Both have the letters of `#ReSign`, so provenfix does not pick one.
