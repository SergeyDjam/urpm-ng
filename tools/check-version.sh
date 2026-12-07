#!/usr/bin/env bash
#
# Check that the workspace version, changelog and RPM spec agree.
#
# Usage:
#   tools/check-version.sh              # consistency check
#   tools/check-version.sh v0.1.0       # also require this release tag

set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"

workspace_version=$(
    awk '
        /^\[workspace\.package\]/ { in_section = 1; next }
        in_section && /^\[/ { exit }
        in_section && $1 == "version" {
            gsub(/"/, "", $3)
            print $3
            exit
        }
    ' Cargo.toml
)

if [ -z "$workspace_version" ]; then
    echo "error: [workspace.package] version not found in Cargo.toml" >&2
    exit 1
fi

if ! printf '%s\n' "$workspace_version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$'; then
    echo "error: workspace version '$workspace_version' is not semver" >&2
    exit 1
fi

if [ ! -f CHANGELOG.md ]; then
    echo "error: CHANGELOG.md is missing" >&2
    exit 1
fi

if ! grep -q '^## \[Unreleased\]' CHANGELOG.md; then
    echo "error: CHANGELOG.md has no '## [Unreleased]' section" >&2
    exit 1
fi

if ! grep -q "^## \[$workspace_version\]" CHANGELOG.md; then
    echo "error: CHANGELOG.md has no section for $workspace_version" >&2
    exit 1
fi

spec_version=$(
    awk '/^Version:[[:space:]]*/ { print $2; exit }' deploy/urpm-ng.spec 2>/dev/null || true
)
if [ -n "$spec_version" ] && [ "$spec_version" != "$workspace_version" ]; then
    echo "error: deploy/urpm-ng.spec Version $spec_version != workspace $workspace_version" >&2
    exit 1
fi

if [ "$#" -gt 0 ]; then
    tag=${1#v}
    if [ "$tag" != "$workspace_version" ]; then
        echo "error: tag '$1' does not match workspace version $workspace_version" >&2
        exit 1
    fi
fi

echo "version $workspace_version: OK"
