# Security

## Reporting a vulnerability

Use GitHub's private reporting: the repository's **Security** tab, then
**Report a vulnerability**. Please do not open a public issue. Include the
version or commit, a minimal input that reproduces the problem and what an
attacker gains.

Only the latest release and the `main` branch receive fixes.

## Threat model

### What is protected

- The token the workflow hands to the action.
- The network the runner or machine sits in.
- The integrity of the repository: only link bytes with a stated proof change.
- The people reading the report and the pull request.

### Who is assumed hostile

- **Anyone who can put text into the scanned tree**: file contents, file names,
  symlinks, ignore files, `.cargo` or toolchain files.
- **Anyone who operates a linked server or domain**: status codes, redirect
  targets, response headers and bodies, DNS answers.

### Threats and answers

| Threat | Answer |
| --- | --- |
| Code in the repository gets executed | provenfix only reads files. The action builds provenfix from its own directory, so the repository's cargo or toolchain configuration is never loaded. Git runs with hooks and fsmonitor disabled. |
| A link or redirect reaches an internal service (SSRF) | Only `http` and `https`. Literal addresses are checked before every request, including each redirect hop. Names are resolved by provenfix's resolver, and the connection uses exactly the addresses it approved, which closes DNS rebinding. A name with any non-public answer is refused. Environment proxies are ignored. |
| Cloud metadata is read | Link-local, unique-local and carrier-grade NAT ranges are non-public, and so is Azure's `168.63.129.16`. |
| The token leaks | The binary attaches it only to its own lookups at `https://api.github.com`, including after redirects. Links in documents are requested without it. The action does not expose it to the build step, passes it to git through the environment, masks its encoded form and refuses any server other than github.com. |
| The commit changes more than the links | The action refuses repaired documents that use a Git filter or encoding, and compares the changed lines and their endings with the repairs before it pushes. |
| A symlink leads outside the root | Symlinks are not followed during the walk. The target of a link is followed part by part, and a symlink that leaves the root ends the check: the link is `UNVERIFIED`, with the same words for everything outside. An ignore file behind such a symlink is not used, and the report says so. Writes require the same regular file, unchanged, inside the root. The action requires the scanned path to resolve inside the workspace. |
| A file above the root changes the run | Two kinds of files are read there: ignore files, up to the top of the repository, and the settings of site generators, up to the top of the Git repository, or one folder above the root without one or when the root is its top. A symlink there is not followed. The settings are only searched for words that change the anchors of a page. A file that cannot be read, or that holds something else, stops nothing, and its text is never shown. |
| A redirect target injects Markdown, HTML or reST | A replacement may contain only a restricted set of URL characters, balanced parentheses, no entity-like sequences, and at most 2048 bytes. |
| Text injects terminal escapes, workflow commands or mentions | Control and bidirectional characters and backticks are replaced in reports. The action pauses workflow commands while it runs and never prints document text or messages from Git to the log; the summary and the pull request body hold it in indented code blocks, and carriage returns, which Markdown treats as line breaks, are replaced first. |
| Resource exhaustion | 2 MiB per document and per compared body, 10 redirects, 10 s to connect, 20 s per request, at most two retries, each waiting at most 10 s whatever `Retry-After` asks, 8 concurrent requests per host and 32 in total. No new request after the time limit of the run, 15 minutes by default. That limit covers requests only, not the work on local files. |
| Pull requests from forks gain access | On `pull_request` the action only previews and refuses to write. It refuses `pull_request_target` and every other event except `schedule`, `workflow_dispatch` and `push`. |
| Dependency or action compromise | `Cargo.lock` is used with `--locked`, `scripts/check.sh supply-chain` runs cargo-deny and cargo-audit, third-party actions are pinned by commit SHA, the spelling checker is downloaded with a fixed SHA-256, and the release job that can sign runs no third-party build code. |

### Residual risks

- **A linked domain can change hands.** Its new owner controls what readers
  see there. For a permanent redirect's target to replace the link, every
  hop must stay on the same host and port, apart from adding or removing
  `www.` and using the default ports for `http` and `https`.
  Review the pull request before merging; every change shows its
  evidence.
- Documents are listed first and read later, so the time between the check of a
  file and its read can last for much of the scan. A file is checked again before
  it is written, and then a short moment is left. A program that changes the same
  folder in that time could put a symlink there. Do not run provenfix while
  something you do not trust can write to the folder.
- provenfix does not judge page content. A server that answers 200 for a
  missing page is believed.
- Checking a link tells its server that someone checked it, and from which
  address.
- The action compiles provenfix and its dependencies on the runner. A
  compromised dependency version recorded in `Cargo.lock` would run there.
- A workflow that runs many tools in one job shares the runner between them.
  Give provenfix its own job.
- There is no overall limit on the number of links. Set `timeout-minutes` on
  the job.

### Future opt-ins

The planned toggles for running repository code and for reaching private hosts
are described, with their rules and risks, in the
[roadmap](README.md#roadmap). None of them exists today.
