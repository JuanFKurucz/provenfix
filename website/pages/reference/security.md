---
description: "What provenfix protects when it reads documents and asks web servers, and what it does not."
---

# Security model

*Made from the README by `website/reference.py`.*

Documentation is untrusted input, and so is every server it links to.

- Nothing from the scanned tree is executed, and it has no
  settings for provenfix. The settings of a site generator, also those in the
  folders above up to the top of the repository, and at least one, are only searched for words
  that change its anchors.
- Only public addresses are contacted. Private, loopback, link-local, cloud
  metadata and reserved ranges are refused, for literal addresses, for DNS
  answers and on every redirect hop. Environment proxies are ignored.
- The binary sends the GitHub token to `https://api.github.com` only, and only
  for its own lookups. Links in documents are checked without it.
- Symlinks that lead outside the root are not followed. [SECURITY.md](https://github.com/JuanFKurucz/provenfix/blob/main/SECURITY.md#residual-risks)
  names the limit: a program that changes the folder during the run.
- Timeouts, size limits, redirect limits and per-host concurrency limits apply.
  A port of a host that leaves ten requests in a row without an answer gets no new one,
  unless a request already sent is answered after all. A host that answers 429 ten times
  in a row is paused, for an hour at most. A host that has given no other answer is paused
  as soon as one link has used its retries. Requests that are under way then, up to seven,
  are not stopped. The links that this leaves unchecked are `UNVERIFIED`. When only
  `https` does not answer, `http` links are still checked, and a `NOTE` names those whose
  `https` address was not asked for because of this.
- The crate forbids `unsafe` code.

The threat model and the residual risks are in [SECURITY.md](https://github.com/JuanFKurucz/provenfix/blob/main/SECURITY.md). The
most important one: whoever controls a linked domain can issue a permanent
redirect. **Read the pull request before merging it.**
