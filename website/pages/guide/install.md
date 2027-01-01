---
description: "How to install provenfix, a broken link checker for documentation, from source with Rust and cargo on Linux or Windows."
---

# Install

provenfix is a work in progress. There is no release yet, so provenfix is built from source. You need [Rust](https://rust-lang.org/tools/install/) 1.101 or newer.

```sh
cargo install --locked --git https://github.com/JuanFKurucz/provenfix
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
