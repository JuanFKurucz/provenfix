# Offline repair demo

From the root of a checkout with a debug build, run

```sh
bash scripts/demo-offline.sh
```

To build with cached dependencies, use `cargo build --locked --offline`.
For another build, pass its path as the first argument, for example
`bash scripts/demo-offline.sh target/release/provenfix`.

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
the example contains a literal documentation address. Provenfix blocks it
before making a connection. The demo needs no network access.

See the [tested report and dry-run patch](../README.md#offline-example).

Only one heading has the same letters as `#Getting_Started`, without case and
signs. Two headings match `#ReSign` (`#re-sign` and `#resign`), so the
author must choose one. The escaped destination on line 6 also needs a
manual edit. After `fix --write`, a second preview produces an empty patch, even
though the ambiguous link remains broken.

## One redirect repaired, one refused

This output does not come from the script above. It comes from the test
`one_redirect_is_repaired_and_one_to_another_page_is_not` in
[tests/end_to_end.rs](../tests/end_to_end.rs), which uses a local test server.
`PORT` stands for its port, and the line of totals is left out.

```text
FIX guide.md:2
  - http://127.0.0.1:PORT/guide
  + http://127.0.0.1:PORT/guide/
  permanent redirect: GET http://127.0.0.1:PORT/guide -> 301 http://127.0.0.1:PORT/guide/ -> 200
NOTE guide.md:3
  http://127.0.0.1:PORT/standard/1619
  moved permanently, not rewritten: the new address is not shown to be the same page: http://127.0.0.1:PORT/standard/1619 -> 301 http://127.0.0.1:PORT/standard/2030 -> 200
```

```diff
--- a/guide.md
+++ b/guide.md
@@ -1,3 +1,3 @@
 # Links
-- [Guide](http://127.0.0.1:PORT/guide)
+- [Guide](http://127.0.0.1:PORT/guide/)
 - [Standard](http://127.0.0.1:PORT/standard/1619)
```
