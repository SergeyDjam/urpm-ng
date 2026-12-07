#!/usr/bin/env bash
#
# Run the reference differential corpus (urpm-ng vs urpmi/urpmq/urpmf).
#
# Usage:
#   tools/golden-diff/run-all.sh [--no-build] [case-filter ...]
#
# Examples:
#   tools/golden-diff/run-all.sh
#   tools/golden-diff/run-all.sh query
#   tools/golden-diff/run-all.sh --no-build install

set -u

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$script_dir/../.." && pwd)
cd "$root" || exit 1

build=1
if [ "${1:-}" = "--no-build" ]; then
    build=0
    shift
fi
filters=("$@")

export PATH="${HOME}/.cargo/bin:${PATH}"

if [ "$build" -eq 1 ]; then
    echo "== building release binaries"
    cargo build --release || exit 1
fi

golden="$root/target/release/urpm-golden"
candidate="$root/target/release/urpm-ng"

if [ ! -x "$golden" ] || [ ! -x "$candidate" ]; then
    echo "missing binaries: $golden or $candidate" >&2
    echo "run without --no-build first" >&2
    exit 1
fi

passed=0
failed=0
failed_names=()

matches_filter() {
    local name=$1
    if [ ${#filters[@]} -eq 0 ]; then
        return 0
    fi
    local filter
    for filter in "${filters[@]}"; do
        case "$name" in
            *"$filter"*) return 0 ;;
        esac
    done
    return 1
}

run_case() {
    local name=$1
    shift
    matches_filter "$name" || return 0

    echo
    echo "== $name"
    if "$golden" "$@"; then
        passed=$((passed + 1))
    else
        failed=$((failed + 1))
        failed_names+=("$name")
    fi
}

# ---------------------------------------------------------------------------
# Read-only commands
# ---------------------------------------------------------------------------

run_case "query --list" \
    --reference /usr/bin/urpmq \
    --candidate "$candidate" \
    --sort-lines \
    --candidate-arg query \
    -- --list

run_case "query name" \
    --reference /usr/bin/urpmq \
    --candidate "$candidate" \
    --sort-lines \
    --candidate-arg query \
    -- glibc

run_case "query -f" \
    --reference /usr/bin/urpmq \
    --candidate "$candidate" \
    --sort-lines \
    --candidate-arg query \
    -- -f glibc

run_case "query --requires" \
    --reference /usr/bin/urpmq \
    --candidate "$candidate" \
    --sort-lines \
    --candidate-arg query \
    -- --requires glibc

run_case "query -l" \
    --reference /usr/bin/urpmq \
    --candidate "$candidate" \
    --sort-lines \
    --candidate-arg query \
    -- -l glibc

run_case "query --summary" \
    --reference /usr/bin/urpmq \
    --candidate "$candidate" \
    --sort-lines \
    --candidate-arg query \
    -- --summary glibc

run_case "media list" \
    --reference /usr/bin/urpmq \
    --candidate "$candidate" \
    --sort-lines \
    --candidate-arg media \
    --candidate-arg list \
    --reference-arg=--list-media

run_case "file-search" \
    --reference /usr/bin/urpmf \
    --candidate "$candidate" \
    --sort-lines \
    --warmup \
    --candidate-arg file-search \
    -- /usr/bin/bash

# ---------------------------------------------------------------------------
# Transactions (test mode)
# ---------------------------------------------------------------------------

run_case "install --test (already installed)" \
    --reference /usr/bin/urpmi \
    --candidate "$candidate" \
    --sort-lines \
    -- --test bash

run_case "install --test (new package)" \
    --reference /usr/bin/urpmi \
    --candidate "$candidate" \
    --sort-lines \
    --warmup \
    -- --test nano

run_case "auto-update --test" \
    --reference /usr/bin/urpmi \
    --candidate "$candidate" \
    --sort-lines \
    --warmup \
    -- --test --auto-update

# ---------------------------------------------------------------------------
# Summary
# ---------------------------------------------------------------------------

echo
if [ "$failed" -eq 0 ]; then
    echo "OK: $passed case(s) matched"
    exit 0
fi

echo "FAILED: $failed case(s), $passed passed"
for name in "${failed_names[@]}"; do
    echo "  - $name"
done
exit 1
