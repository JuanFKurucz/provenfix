# Privacy policy for the provenfix GitHub Action

The Action runs on the runner you choose. It has no telemetry and sends no
scan report to the maintainer. **A preview still visits links and writes a
job summary.** Review the documents and who can read the run before you
start, especially in a private repository.

## What a run reads and sends

- The runner builds provenfix with Cargo, which can download dependencies
  from crates.io. The Action reads documents under `path`, local link
  targets, ignore files and site settings to check links and suggest fixes.
- The runner resolves host names through DNS. Linked sites, redirect targets
  and sites checked for possible repairs can see the runner's outgoing IP
  address, the provenfix version, the requested path and query string.
  Paths and queries can contain names, identifiers or secrets. The scanner
  omits fragments when requesting a page and can read response bodies to
  compare pages.
- To check repository moves and branch renames, provenfix sends owner,
  repository and branch names to the GitHub API. It uses the workflow token
  for its own API lookups at `https://api.github.com`. It sends no workflow
  token when visiting links found in a document.
- The job summary on GitHub can include paths, line numbers, full URLs,
  reasons, Git diagnostics and, in preview, a patch with surrounding text.
  Even a blocked link can appear in the report.
- With `dry-run: "false"`, Git and the GitHub CLI also use the token to
  manage the `provenfix/fixes` branch and its pull request. GitHub receives
  the changes and a report that can include links with no fix.

## Access, storage and controls

Use a narrow `path` and start with `contents: read`. Remove sensitive data
before scanning. The `allow` input skips matching prefixes as written in the
document. It cannot hide nearby text in a patch or prevent other links from
redirecting to the same site. See the [security model](SECURITY.md).

Temporary reports and patches live on the runner. Check cleanup and access
on self-hosted runners. Anyone may see runs, commits and pull requests in
a public repository. Check access settings in a private one. Closing a
pull request does not erase its history or the changes already pushed.
Ask the repository owner about removing a run or repository content.

Storage locations and retention depend on the runner, GitHub and the sites
contacted. GitHub can process data in the United States and other countries
as described in its [privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).
Other services may keep their own request logs under their own policies.

## Questions and requests

Juan Francisco Kurucz in Montevideo, Uruguay, is responsible for the
information you send to him for [support](SUPPORT.md). He uses your GitHub
handle or email address, your message and any examples you share to respond
and investigate. Public issues remain on GitHub and email goes through the
mail providers. Keep sensitive details out of public reports.

To ask a question or request access, correction or deletion of information
held by the maintainer, use the email on his [contact page](https://juanfkurucz.com/contact).
Include only enough information to identify the request.
