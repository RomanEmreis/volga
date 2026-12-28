# Pull requests

How a change goes from a branch to `main`: before you start, the branch, the title and the
description, the changelog, and releases.

## Before you start

- All changes go through a pull request.
- A feature or a breaking change starts as an issue or a discussion, so that the approach is
  agreed before the code is written. A breaking change explains its motivation and its impact,
  and migration guidance is highly appreciated.
- Keep a pull request focused and reasonably small. Add tests where it makes sense, and say why
  the change is needed, not just what changed.
- Sign every commit: `main` accepts only commits with a verified signature, so one unsigned
  commit blocks the merge. An SSH key is enough; GitHub describes
  [how to set it up](https://docs.github.com/en/authentication/managing-commit-signature-verification/telling-git-about-your-signing-key).
- Draft pull requests are fine for early feedback.

The project is maintained by a small team, often one person, so a review can take a few days.

## Branches

A branch is named after the kind of change and what it does, in kebab case:
`feat/static-files-range`, `fix/validate-host-header`, `perf/h2-local-streams`,
`chore/deps-0.17.0`, `docs/doc-comment-revision`. The changes that make a release are on
`release/X.Y.Z`.

## The title

Pull requests are squash-merged, so the title becomes the commit message on `main`. It names the
kind of change, or the release it ships in, and the main change in one clause:

```
fix: answer 400 to a missing, repeated or invalid Host header
0.17.0: bump the version
```

- The kinds: `feat`, `fix`, `perf`, `refactor`, `doc`, `sec`, `chore`, with a scope where it
  helps (`chore(ci)`).
- `X.Y.Z:` in place of a kind marks a change that belongs to that release: a version bump, or a
  change of default behavior that waits for it.
- No measurements, no rationale and no list of every piece: secondary changes go in the body. An
  issue or decision number in parentheses is fine.

## The description

Fill in the [template](../../.github/PULL_REQUEST_TEMPLATE.md); its comments say what goes where.
Dry and to the point, and proportional to the diff: a small change gets a short description.

- **Summary**: `Closes #N` when there is an issue, then what changed and why, in a few dry,
  specific sentences, one per change. Cite decisions rather than retelling them. Numbers only
  where they are the point, such as a small table for a performance change.
- **Type** and **Checklist**: every checkbox stays, ticked or not; never remove the ones that do
  not apply. A note under a box only where it needs one: what breaks, what was not run.
- **Notes for reviewers**: short bullets, one line each where possible: non-obvious choices,
  intentional omissions, what needs a closer look. Not the summary or the checklist again.

## The changelog

A change that users can see adds an entry to `CHANGELOG.md`, under `# Unreleased`, in the same
pull request. The file follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), with the
sections `Added`, `Changed`, `Fixed`, `Security` and, where needed, `Breaking Changes`. An entry
says what changed as the user sees it: the method, the behavior, the status a request is now
answered with.

## Releases

All crates of the workspace share one version and are released together. A release starts with a
pull request titled `X.Y.Z: bump the version` that changes, in one commit:

- `Cargo.toml`: `version` under `[workspace.package]`, and the `version` of each internal crate
  under `[workspace.dependencies]`.
- `Cargo.lock`: `cargo update --workspace --offline`, which changes only the workspace entries.
- `CHANGELOG.md`: `# Unreleased` becomes `# X.Y.Z`.
- `README.md`: the `latest` badge and the `volga = "X.Y.Z"` line under Getting started, since the
  README is what crates.io shows.

`fuzz/Cargo.lock` pins its own volga and is not part of a bump. The GitHub release is drafted
against `main`, named `vX.Y.Z` with the tag `X.Y.Z`, so everything merged before it is published
is in the tag.
