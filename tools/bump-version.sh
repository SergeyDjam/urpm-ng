#!/usr/bin/env bash
#
# Move the current [Unreleased] changelog entries into a new version and
# update the workspace/spec version.
#
# Usage:
#   tools/bump-version.sh 0.2.0
#   tools/bump-version.sh v0.2.0 2026-12-31

set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    echo "usage: $0 <version|vversion> [YYYY-MM-DD]" >&2
    exit 2
fi

version=${1#v}
release_date=${2:-$(date +%F)}

if ! printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$'; then
    echo "error: '$version' is not semver" >&2
    exit 1
fi

if ! printf '%s\n' "$release_date" | grep -Eq '^[0-9]{4}-[0-9]{2}-[0-9]{2}$'; then
    echo "error: '$release_date' is not YYYY-MM-DD" >&2
    exit 1
fi

if grep -q "^## \[$version\]" CHANGELOG.md; then
    echo "error: CHANGELOG.md already has a section for $version" >&2
    exit 1
fi

unreleased=$(
    awk '
        /^## \[Unreleased\]/ { inside = 1; next }
        inside && /^## \[/ { exit }
        inside { print }
    ' CHANGELOG.md | sed '/^[[:space:]]*$/d'
)
if [ -z "$unreleased" ]; then
    echo "error: add entries under '## [Unreleased]' before bumping" >&2
    exit 1
fi

awk -v version="$version" '
    /^\[workspace\.package\]/ { in_section = 1; print; next }
    in_section && /^\[/ { in_section = 0 }
    in_section && $1 == "version" {
        print "version = \"" version "\""
        next
    }
    { print }
' Cargo.toml > Cargo.toml.tmp
mv Cargo.toml.tmp Cargo.toml

if [ -f deploy/urpm-ng.spec ]; then
    sed -i "s/^Version:.*/Version: $version/" deploy/urpm-ng.spec
fi

awk -v version="$version" -v date="$release_date" '
    /^## \[Unreleased\]/ {
        print "## [Unreleased]"
        print ""
        print "## [" version "] - " date
        next
    }
    { print }
' CHANGELOG.md > CHANGELOG.md.tmp
mv CHANGELOG.md.tmp CHANGELOG.md

if command -v cargo >/dev/null 2>&1; then
    cargo update --workspace --offline >/dev/null 2>&1 \
        || echo "warning: run 'cargo update --workspace' to refresh Cargo.lock" >&2
fi

echo "bumped to $version ($release_date)"
echo "next: review CHANGELOG.md, commit, then tag v$version"
