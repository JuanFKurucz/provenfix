# Offline repair demo

From the root of a checkout with a debug build, run

```sh
bash scripts/demo-offline.sh
```

To build with cached dependencies, use `cargo build --locked --offline`.
For another build, pass its path as the first argument, for example
`bash scripts/demo-offline.sh target/release/linkmender`.

The script copies the example below into a temporary directory as `guide.md`.
It checks the report and diff against this page, verifies the preview leaves
every file untouched, then applies the repair and checks the entire result.
It removes the temporary directory on exit.

## Input

```markdown
# Guide
- [Setup](#Getting_Started)
- [Signing](#ReSign)
- [API](api.html)
- [Example](https://192.0.2.1/)
- [Install](#Install\_Steps)

## Getting Started
## Re sign
## Resign
## Install Steps
```

## What the scan found

`check` exits with status 1. The report counts one external URL because
the example contains a literal documentation address. Linkmender blocks it
before making a connection. The demo needs no network access.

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
BLOCKED guide.md:5
  https://192.0.2.1/
  address is not public
NOTE guide.md:6
  #Install_Steps
  should be #install-steps (guide.md has no anchor #Install_Steps; #install-steps is the only anchor with the same letters and digits), but is written with escapes; edit by hand
1 files, 5 links, 1 distinct external URLs: 1 fixable, 1 broken, 1 unverified, 1 blocked, 1 notes, 0 files skipped
```

## What changes

`fix --dry-run` writes the report to stderr and this patch to stdout.

```diff
--- a/guide.md
+++ b/guide.md
@@ -1,5 +1,5 @@
 # Guide
-- [Setup](#Getting_Started)
+- [Setup](#getting-started)
 - [Signing](#ReSign)
 - [API](api.html)
 - [Example](https://192.0.2.1/)
```

Only one heading matches `#Getting_Started` after ignoring case and
punctuation. Two headings match `#ReSign` (`#re-sign` and `#resign`), so the
author must choose one. The escaped destination on line 6 also needs a
manual edit. After `fix`, a second preview produces an empty patch, even
though the ambiguous link remains broken.
