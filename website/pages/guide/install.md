---
description: "How to install provenfix, a broken link checker for documentation, from the Linux release package, or from source with Rust and cargo."
---

# Install

The first version is v0.1.0. A repair can be wrong.

## Linux package

For Linux x86_64 with glibc 2.34 or newer, such as Ubuntu 22.04 or Debian 12. Download `provenfix-v0.1.0-x86_64-unknown-linux-gnu.tar.gz` and `SHA256SUMS` from the [v0.1.0 release](https://github.com/JuanFKurucz/provenfix/releases/tag/v0.1.0). Then, in the folder with both files:

```sh
sha256sum --check SHA256SUMS
gh attestation verify provenfix-v0.1.0-x86_64-unknown-linux-gnu.tar.gz --repo JuanFKurucz/provenfix
tar -xzf provenfix-v0.1.0-x86_64-unknown-linux-gnu.tar.gz
```

The second command needs the [GitHub CLI](https://cli.github.com/). The program is then `./provenfix`. Move it to a folder on your `PATH` to run it as `provenfix`.

## From source

On other systems, build it with [Rust](https://rust-lang.org/tools/install/) 1.88 or newer:

```sh
cargo install --locked --git https://github.com/JuanFKurucz/provenfix --tag v0.1.0
```

From a checkout of the repository:

```sh
cargo install --locked --path .
```

Then look at the version:

```sh
provenfix --version
```

## Where it runs

The full tests run on Linux. The program and its Git hook also passed a short test on Windows. macOS has not been tested.

## A token for GitHub links

provenfix asks the GitHub API when a link to a repository on GitHub does not work or redirects. Without a token, GitHub allows 60 of these requests an hour. If `GITHUB_TOKEN` is set, it is used, and it is sent only to `https://api.github.com`.

Next: [check a folder](first-check.md).
