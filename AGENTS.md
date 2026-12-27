# Working on provenfix

Read [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md).
This is a Rust 2024 CLI, library and Linux composite Action. Use Cargo with
the committed lockfile. There is no npm, Python or mobile build step.

## Cards

- Use [.github/ISSUE_TEMPLATE/card.md](.github/ISSUE_TEMPLATE/card.md).
  Give one observable outcome, affected files, a refusal or regression case
  and any dependency. Keep the single verification block unchanged.
- Start only a ready, unclaimed card. Put a missing prerequisite on the
  card with the responsible role, next check time and condition to resume.
  Keep a project-wide pause separate from individual blockers.
- Keep changes scoped. A new fix needs proof, printed evidence and tests
  for what it refuses. Preserve all bytes outside the link. Never execute
  scanned content or let it enable settings. Use local mocks and temporary
  trees. Keep loopback access test-only.

## Verification and handoff

Run `bash scripts/check.sh` from the repository root on Linux. Run
`bash scripts/check.sh supply-chain` separately with advisory data. GitHub
Actions runs both on every pull request and on `main`. See
[the checks](CONTRIBUTING.md#checks).

Report the revision, commands, outcomes and first failing step. Preserve a
failing property input and seed if available. A timeout, missing tool or
successful targeted retry leaves the full check outstanding. Repeat the
full check after fixes and conflict resolution. Request independent review
of the resulting head and include evidence for the card's acceptance cases.
