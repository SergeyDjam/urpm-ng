#!/usr/bin/env bash
#
# Print the CHANGELOG.md section for a release tag/version.
#
# Usage: tools/release-notes.sh v0.1.0

set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"

if [ "$#" -ne 1 ]; then
    echo "usage: $0 <version|vversion>" >&2
    exit 2
fi

version=${1#v}

notes=$(
    awk -v version="$version" '
        index($0, "## [" version "]") == 1 { inside = 1; next }
        inside && /^## \[/ { exit }
        inside { print }
    ' CHANGELOG.md
)

if [ -z "$(printf '%s\n' "$notes" | tr -d '[:space:]')" ]; then
    echo "error: no non-empty CHANGELOG.md section for $version" >&2
    exit 1
fi

printf '%s\n' "$notes"
