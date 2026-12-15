# Releasing

eoka is 0.x, so every breaking change is a minor release, and every minor
release needs an eoka-tools port. To keep that to one port a week, breaking
changes ride a release train: they land on `main` freely and ship together.

## The rules

- **`main` carries the next version.** The first breaking change after a
  release bumps `Cargo.toml` to the next minor (0.26.0 to 0.27.0) and the
  README install line with it; CI's Semver job requires the bump. Later
  breaking changes in the same cycle find 0.27.0 already there and pass
  without another bump. Never bump past the next minor.
- **Entries go under `## [Unreleased]`** in `CHANGELOG.md`, with a
  `Next release: 0.27.0.` line once the version is bumped.
- **Only a dated heading publishes.** Publish (`.github/workflows/publish.yml`)
  ships the `Cargo.toml` version only when `CHANGELOG.md` has
  `## [0.27.0] - YYYY-MM-DD`. A merge without one publishes nothing.
- **The train dates the heading.** `.github/workflows/release-train.yml` runs
  Mondays at 15:23 UTC (Tuesday too, if Monday's run never came) and on demand (Actions > Release train > Run
  workflow). It opens or refreshes the `Release X` pull request from the
  `release-train` branch: the dated heading, and a patch bump when main still
  names a published version (only non-breaking changes waited). Merging it
  publishes X and tags `vX`. Nothing under `[Unreleased]` means no PR.

## Out-of-cycle releases

A security or urgent fix ships the same way, sooner: run the Release train
workflow by hand, or put the dated heading (and a patch bump if main names a
published version) in the fix's own pull request. If main already holds
unreleased breaking changes, the fix ships with them as the minor; there are
no backport branches.

## eoka-tools

eoka's merge queue builds and tests eoka-tools against eoka's `main`
(`.github/scripts/downstream.sh`). During a cycle, the port of main's
unreleased breaking changes lives on eoka-tools' **`eoka-next`** branch, and
the downstream job builds that branch when it exists, else eoka-tools `main`.

1. A breaking eoka PR merges with the `downstream-breaking` label (its own
   queue run cannot see the port yet).
2. Right after, push the matching fix to eoka-tools `eoka-next` (create it
   from eoka-tools `main` if it is missing). Several authors share it: merge,
   don't rebase. Later eoka PRs then go green downstream without the label.
3. When the release publishes, eoka-tools' `eoka port` workflow turns
   `eoka-next` into the port pull request (pins X, bumps eoka-tools), merges
   it once CI OK passes and deletes the branch; eoka-tools then releases.
   It fails only if `eoka-next` conflicts with eoka-tools `main`: merge
   `main` into `eoka-next` by hand and run it again.

## RELEASE_TOKEN

The default token may not open pull requests here, and pull requests it opens
start no CI. With a `RELEASE_TOKEN` repository secret (a token that can push
branches and open pull requests here, and dispatch workflows in eoka-tools)
the release PR runs CI and merges itself through the queue, and Publish tells
eoka-tools to port at once. Without it the train pushes `release-train` and
fails; a maintainer opens the PR from that branch and adds it to the queue.

A main CI run that fails (usually one flaky browser test) is retried once by
Publish, so a flake does not hold a release back.
