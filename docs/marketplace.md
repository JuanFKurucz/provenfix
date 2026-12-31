# Preparing the first Marketplace release

The proposed version is `v0.1.0`. A pull request runs tests only. **Pushing a
`v*` tag makes the tag public** and starts [Release](../.github/workflows/release.yml).
It prepares a draft on GitHub. Publishing the release and listing the Action
are maintainer decisions.

## Try the Action before tagging

On a reviewed pull request from this repository, the `try-action` label runs
[a read-only preview](../.github/workflows/action-trial.yml). It checks for
`+[x](#one-two)` in the patch and a clean checkout. It then runs the release
tests without packaging anything. It cannot test a push.

For [the full trial](https://github.com/JuanFKurucz/provenfix/issues/1), use a
separate test repository you control, with `main` as its default branch and
no `provenfix/fixes` branch. Use invented text only. Keep the same Action
commit, base branch, `path` and `allow` for all three runs.

1. Copy the [preview workflow](../README.md#github-action) to
   `.github/workflows/provenfix.yml` there. Pin the full commit under review,
   remove the weekly schedule, keep `workflow_dispatch` and set `path: trial`
   under the Action's `with`. Commit the workflow and this file on `main`.

   ```sh
   mkdir -p trial
   printf '# One Two\n\n[x](#One_Two)\n' > trial/a.md
   ```

2. Run the workflow on `main` with `contents: read`. Expect a patch replacing
   `#One_Two` with `#one-two` and no new branch or pull request.
3. In the test repository, enable **Allow GitHub Actions to create and
   approve pull requests**. Commit just the [write settings](../README.md#github-action)
   on `main` (`dry-run: "false"`, `contents: write` and `pull-requests: write`).
   Run it again. Expect one pull request from `provenfix/fixes` with the one
   change and its evidence. Leave it open.
4. Add a second file to `main` with the command below. Start a **new** run
   on the new commit. Expect the same pull request number with both repairs
   and an explanation for each. The Action must leave both files on `main`
   unchanged.

   ```sh
   printf '# Three Four\n\n[y](#Three_Four)\n' > trial/b.md
   ```

Record the Action SHA, the three run links and the pull request in issue #1.
Restore the test repository's previous permissions. Update the trial status
in the README, the website guide and both versions of the homepage.

## Before making a tag

- [ ] Check the results of [the trial](https://github.com/JuanFKurucz/provenfix/issues/1)
      and [the independent security review](https://github.com/JuanFKurucz/provenfix/issues/2)
      required by [the release issue](https://github.com/JuanFKurucz/provenfix/issues/5).
- [ ] Confirm the [MIT terms](../EULA.md), [privacy policy](../PRIVACY.md)
      and [support routes](../SUPPORT.md), including private reporting.
      Review the [Marketplace Developer Agreement](https://docs.github.com/en/site-policy/github-terms/github-marketplace-developer-agreement)
      separately. Check that the owner has two-factor authentication enabled.
- [ ] Review the [listing requirements](https://docs.github.com/en/actions/how-tos/create-and-publish-actions/publish-in-github-marketplace)
      against the public repository, including its contents, the single root
      [action.yml](../action.yml) and the availability of the name `provenfix`.
      Confirm GitHub accepts the metadata before publishing.
- [ ] On the reviewed revision, compare the version in [Cargo.toml](../Cargo.toml)
      with the planned tag. Verify both [CI checks](../CONTRIBUTING.md#checks)
      and run `bash scripts/check.sh release`. Stop on any wrong edit or false
      alarm, even one in the [benchmark](../benchmark/README.md) baseline.

## Review the draft after an approved tag

Once the owner approves tagging, use the reviewed commit. Wait for Release
and open its single draft. Download both assets to a clean directory and
verify them there before publication.

```sh
sha256sum --check SHA256SUMS
gh attestation verify provenfix-v0.1.0-x86_64-unknown-linux-gnu.tar.gz --repo JuanFKurucz/provenfix
```

Check that the attestation identifies the expected workflow and revision.
For the listing, review the title, description, categories and the preview
example. Consider **Code quality** as the primary category. GitHub requires the
owner to accept the agreement to enable the Marketplace checkbox. Leave
the draft unpublished until the owner approves the listing.

After publication, verify the listing and its example from a clean checkout.
Pin the README and website guide to the full release commit, update the
installation and release status in the repository and on the website, and
record the verification in issue #5.
