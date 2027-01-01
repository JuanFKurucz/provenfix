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
though both links remain broken.

## Finish the repair by hand

In this guide, “Signing” means signing again. Choose `#re-sign` for line 3
and replace the escaped fragment on line 6 with `#install-steps`. The demo
makes these two edits in its temporary copy and shows both results.

- `provenfix check` exits 0. All three heading links now work.
- `provenfix check --strict` exits 3. The scan is still incomplete because
  `api.html` may be generated later (`UNVERIFIED`) and the documentation
  address is `BLOCKED`.
