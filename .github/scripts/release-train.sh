#!/usr/bin/env bash
# Prepare the weekly release on the current checkout: pick the version, date
# its CHANGELOG heading and leave a fresh `## [Unreleased]` above it.
# Usage: release-train.sh <YYYY-MM-DD> [published version]
# Prints the release version on stdout, or nothing when there is nothing to
# release. The second argument is the newest eoka on crates.io; without it the
# script asks crates.io.
#
# Main carries the next version: the first breaking change of a cycle bumps
# Cargo.toml to the next minor (CI's Semver job requires it). If Cargo.toml
# still names a published version, only non-breaking changes are waiting and
# the release is the next patch.
set -euo pipefail

date=$1
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
published=${2:-$(curl -sSf -A "eoka-release-train (github.com/shrimp-software/eoka)" \
  https://crates.io/api/v1/crates/eoka | jq -r .crate.max_version)}

# Entries under [Unreleased]: list items between it and the next heading.
entries=$(awk '/^## \[Unreleased\]/{on=1; next} /^## \[/{on=0} on && /^- /' CHANGELOG.md | wc -l)
if [ "$entries" -eq 0 ]; then
  echo "Nothing under [Unreleased]" >&2
  exit 0
fi

if [ "$version" = "$published" ]; then
  IFS=. read -r major minor patch <<<"$version"
  release="$major.$minor.$((patch + 1))"
  sed -i "0,/^version = \"$version\"/s//version = \"$release\"/" Cargo.toml
  # The lock records the package's own version; keep --locked builds working.
  awk -v old="$version" -v new="$release" '
    prev == "name = \"eoka\"" && $0 == "version = \"" old "\"" { $0 = "version = \"" new "\"" }
    { print; prev = $0 }' Cargo.lock >Cargo.lock.new
  mv Cargo.lock.new Cargo.lock
else
  release=$version
fi

if grep -q "^## \[$release\]" CHANGELOG.md; then
  echo "CHANGELOG already has a [$release] section" >&2
  exit 1
fi

# Drop the "Next release: X." note and put the dated heading under
# [Unreleased], so the entries move to the release.
awk -v heading="## [$release] - $date" '
  !done && /^## \[Unreleased\]/ { print; print ""; print heading; print ""; done = 1; skip = 1; next }
  skip && /^$/ { next }
  skip && /^Next release:/ { next }
  { skip = 0; print }' CHANGELOG.md >CHANGELOG.md.new
mv CHANGELOG.md.new CHANGELOG.md

echo "$release"
