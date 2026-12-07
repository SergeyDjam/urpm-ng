#!/usr/bin/env bash
#
# ARC-1 guard: urpm-ng must not require a Perl runtime, Perl embedding, or a
# JSON bridge to a Perl process.
#
# Usage: tools/check-no-perl.sh

set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$script_dir/.." && pwd)
cd "$root"

status=0

check() {
    local description=$1
    local pattern=$2
    shift 2

    if grep -RIn \
        --exclude-dir=target \
        --exclude-dir=.git \
        --include='*.rs' \
        --include='Cargo.toml' \
        -E "$pattern" "$@" .; then
        echo "error: $description" >&2
        status=1
    fi
}

check "Perl FFI crate references are forbidden" \
    'urpm_perl_ffi|urpm-perl-ffi|perl_process|perl_embed'

check "Perl process/embedding calls are forbidden" \
    'Command::new\("perl5?"\)|perl -e|perl5?-embed|PerlInterpreter'

# Runtime code only. Documentation and the reference sources may mention Perl.
check "Perl runtime paths are forbidden" \
    '"/usr/bin/perl"|"/usr/bin/perl5"' \
    --include='*.rs'

if [ "$status" -ne 0 ]; then
    echo "ARC-1 guard failed" >&2
    exit 1
fi

echo "ARC-1 guard: no Perl runtime/FFI references"
