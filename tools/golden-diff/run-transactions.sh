#!/usr/bin/env bash
#
# State-based differential test for real (but isolated) transactions.
#
# Each run gets a private root containing a copy of the host RPMDB, urpmi
# configuration and media metadata. By default packages are installed/removed
# with --justdb, so the host filesystem and scriptlets are not touched.
#
# The comparison is the resulting NEVRA set (and, in --real mode, the file
# tree), not stdout: real transaction progress output is produced by rpm and
# is not the subject of this test.
#
# Usage:
#   tools/golden-diff/run-transactions.sh [--build|--no-build] [--real]
#
# By default the already-built release binaries are used. Pass --build to
# rebuild first (as the invoking user when started via sudo). Pass --real to
# install package files into the isolated root instead of using --justdb.
#
# Environment:
#   GOLDEN_INSTALL_PACKAGE   package to install (default: nano)
#   GOLDEN_REMOVE_PACKAGE    package to remove (default: empty = skip)
#   GOLDEN_TX_BACKEND        auto (default), rpmcli or librpm
#   GOLDEN_REAL_SCRIPTS      set to 1 to run scriptlets in --real mode
#                            (the isolated root must then contain /bin/sh)
#   GOLDEN_REAL_REMOVE       set to 0 to skip the --real install/remove
#                            round-trip (default: enabled)
#
# Run on a test VM. The script needs root and copies /var/lib/rpm and
# /var/lib/urpmi into a temporary root.

set -u

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root_dir=$(CDPATH= cd -- "$script_dir/../.." && pwd)
cd "$root_dir" || exit 1

if [ "$(id -u)" -ne 0 ]; then
    echo "error: run as root (the test needs to copy the RPMDB)" >&2
    echo "hint: build as your user first, then: sudo $0" >&2
    exit 1
fi

build=0
real=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --build)
            build=1
            ;;
        --no-build)
            build=0
            ;;
        --real)
            real=1
            ;;
        *)
            echo "error: unknown option: $1" >&2
            echo "usage: $0 [--build|--no-build] [--real]" >&2
            exit 2
            ;;
    esac
    shift
done

if [ "$build" -eq 1 ]; then
    echo "== building release binaries"
    if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
        # sudo resets HOME/PATH, so use the invoking user's Rust toolchain.
        user_home=$(getent passwd "$SUDO_USER" 2>/dev/null | cut -d: -f6)
        if [ -z "$user_home" ]; then
            user_home=$(eval echo "~$SUDO_USER")
        fi
        cargo_bin="$user_home/.cargo/bin/cargo"
        if [ ! -x "$cargo_bin" ]; then
            cargo_bin=$(command -v cargo || true)
        fi
        if [ -z "$cargo_bin" ] || [ ! -x "$cargo_bin" ]; then
            echo "error: cannot find cargo for $SUDO_USER" >&2
            echo "hint: build as your user first, then: sudo $0" >&2
            exit 1
        fi
        sudo -u "$SUDO_USER" env \
            HOME="$user_home" \
            PATH="$user_home/.cargo/bin:/usr/local/bin:/usr/bin:/bin" \
            "$cargo_bin" build --release || {
            echo "hint: build as your user first, then: sudo $0" >&2
            exit 1
        }
    else
        cargo build --release || {
            echo "hint: build as your user first, then: sudo $0" >&2
            exit 1
        }
    fi
fi

candidate="$root_dir/target/release/urpm-ng"
reference_install=/usr/bin/urpmi
reference_remove=/usr/bin/urpme

if [ ! -x "$candidate" ] || [ ! -x "$reference_install" ] || [ ! -x "$reference_remove" ]; then
    echo "missing binaries: $candidate, $reference_install, $reference_remove" >&2
    echo "hint: run 'cargo build --release' or '$0 --build'" >&2
    exit 1
fi

install_package=${GOLDEN_INSTALL_PACKAGE:-nano}
remove_package=${GOLDEN_REMOVE_PACKAGE:-}
tx_backend=${GOLDEN_TX_BACKEND:-auto}

work=$(mktemp -d "${TMPDIR:-/tmp}/urpm-golden-write.XXXXXX") || exit 1
pristine="$work/pristine"
root="$work/root"
cleanup() {
    rm -rf "$work"
}
trap cleanup EXIT INT TERM

find_tool() {
    for candidate in "$@"; do
        if command -v "$candidate" >/dev/null 2>&1; then
            command -v "$candidate"
            return 0
        fi
    done
    return 1
}

# Clones the live BDB RPMDB. A plain copy keeps stale LSNs, so prefer a
# dump/load round-trip (which resets them) and fall back to copy+rebuild.
clone_rpmdb() {
    local src=/var/lib/rpm
    local dst="$pristine/var/lib/rpm"
    mkdir -p "$dst"

    local dump_tool load_tool
    dump_tool=$(find_tool db_dump db5.2_dump db52_dump db_dump-5.2 db_dump5.2 || true)
    load_tool=$(find_tool db_load db5.2_load db52_load db_load-5.2 db_load5.2 || true)
    if [ -n "$dump_tool" ] && [ -n "$load_tool" ]; then
        echo "== cloning RPMDB with $dump_tool/$load_tool"
        if "$dump_tool" -h "$src" Packages >"$work/packages.dump" 2>"$work/clone.err" \
            && "$load_tool" -h "$dst" Packages <"$work/packages.dump" >>"$work/clone.err" 2>&1 \
            && rpm --dbpath "$dst" --rebuilddb >/dev/null 2>>"$work/clone.err"; then
            rm -f "$work/packages.dump"
            return 0
        fi
        echo "warning: db_dump/db_load clone failed" >&2
        cat "$work/clone.err" >&2
        rm -f "$work/packages.dump"
        rm -rf "$dst"
        mkdir -p "$dst"
    fi

    if command -v rpmdb >/dev/null 2>&1 \
        && rpmdb --help 2>&1 | grep -q -- '--exportdb'; then
        echo "== cloning RPMDB with rpmdb --exportdb/--importdb"
        if rpmdb --dbpath "$src" --exportdb >"$work/exportdb" 2>"$work/clone.err" \
            && rpmdb --dbpath "$dst" --importdb <"$work/exportdb" >>"$work/clone.err" 2>&1; then
            return 0
        fi
        echo "warning: rpmdb export/import clone failed" >&2
        cat "$work/clone.err" >&2
        rm -rf "$dst"
        mkdir -p "$dst"
    fi

    local recover_tool
    recover_tool=$(find_tool db_recover db5.2_recover db52_recover \
        db_recover-5.2 db_recover5.2 || true)
    if [ -n "$recover_tool" ]; then
        echo "== cloning RPMDB with $recover_tool"
        local flags
        for flags in "" "-c"; do
            rm -rf "$dst"
            mkdir -p "$dst"
            cp -a "$src/." "$dst/" || continue
            # Recover the copied environment (catastrophic mode as a retry).
            # shellcheck disable=SC2086
            "$recover_tool" $flags -h "$dst" >/dev/null 2>"$work/clone.err" || true
            if rpm --dbpath "$dst" -qa >/dev/null 2>>"$work/clone.err"; then
                return 0
            fi
            if rpm --dbpath "$dst" --rebuilddb >/dev/null 2>>"$work/clone.err"; then
                return 0
            fi
        done
        echo "warning: BDB recovery clone failed" >&2
        cat "$work/clone.err" >&2
        rm -rf "$dst"
        mkdir -p "$dst"
    fi

    echo "== cloning RPMDB by copy (fallback)"
    cp -a "$src/." "$dst/" || return 1
    rm -f "$dst"/__db.* "$dst"/log.*
    rm -rf "$dst/log"
    rpm --dbpath "$dst" --rebuilddb >/dev/null 2>"$work/rebuild.err" || return 1
    return 0
}

prepare() {
    mkdir -p "$pristine/etc" "$pristine/var/lib" \
        "$pristine/var/cache/urpmi/rpms" "$pristine/var/tmp"

    if [ -d /etc/urpmi ]; then
        cp -a /etc/urpmi "$pristine/etc/"
    else
        echo "error: /etc/urpmi not found" >&2
        exit 1
    fi
    if [ -d /etc/rpm ]; then
        cp -a /etc/rpm "$pristine/etc/"
    fi

    # Make sure the source database is readable and has gone through BDB
    # recovery before it is copied.
    if ! rpm -qa >/dev/null 2>&1; then
        echo "error: the host RPMDB at /var/lib/rpm is not readable" >&2
        echo "hint: recover it first (rm -f /var/lib/rpm/__db*; rpm --rebuilddb)" >&2
        exit 1
    fi

    host_count=$(rpm -qa 2>/dev/null | wc -l)
    echo "== host RPMDB: $host_count package(s)"
    if [ "$host_count" -lt 10 ]; then
        echo "error: the host RPMDB looks empty ($host_count packages)" >&2
        echo "hint: restore it from backup/VM snapshot before running transactions" >&2
        exit 1
    fi

    if [ -d /var/lib/urpmi ]; then
        cp -a /var/lib/urpmi "$pristine/var/lib/urpmi" || exit 1
    fi

    if ! clone_rpmdb; then
        echo "error: cannot clone the host RPMDB" >&2
        if [ -f "$work/clone.err" ]; then
            cat "$work/clone.err" >&2
        fi
        if [ -f "$work/rebuild.err" ]; then
            cat "$work/rebuild.err" >&2
        fi
        exit 1
    fi

    copy_count=$(rpm --dbpath "$pristine/var/lib/rpm" -qa 2>/dev/null | wc -l)
    echo "== copied RPMDB: $copy_count package(s)"
    if [ "$copy_count" -ne "$host_count" ]; then
        echo "error: copied RPMDB has $copy_count package(s), host has $host_count" >&2
        echo "hint: the source RPMDB may contain unreadable headers" >&2
        if [ -f "$work/rebuild.err" ]; then
            cat "$work/rebuild.err" >&2
        fi
        if [ -f "$work/clone.err" ]; then
            cat "$work/clone.err" >&2
        fi
        exit 1
    fi
}

reset_root() {
    rm -rf "$root"
    cp -a "$pristine" "$root" || exit 1
}

nevra_set() {
    # Tab-separated on purpose: BDB recovery messages contain spaces and
    # punctuation but no tabs, so they are filtered out.
    rpm --dbpath "$root/var/lib/rpm" -qa \
        --qf '%{NAME}\t%{VERSION}\t%{RELEASE}\t%{ARCH}\n' 2>/dev/null \
        | awk -F'\t' 'NF == 4 { print }' \
        | LC_ALL=C sort
}

# File-tree manifest for --real mode. RPMDB, caches and urpmi/rpm
# configuration are excluded: only package payload and scriptlet effects
# remain.
manifest() {
    local out=$1
    : >"$out"
    while IFS= read -r -d '' path; do
        local rel=${path#"$root"/}
        if [ -L "$path" ]; then
            stat -c "link|%a|%u|%g|$rel" "$path" >>"$out" 2>/dev/null || true
            printf 'link-target|%s|%s\n' "$rel" "$(readlink "$path")" >>"$out"
        elif [ -f "$path" ]; then
            stat -c "file|%a|%u|%g|%s|$rel" "$path" >>"$out" 2>/dev/null || true
            printf 'sha256|%s|%s\n' "$rel" "$(sha256sum "$path" | cut -d' ' -f1)" >>"$out"
        else
            stat -c "entry|%F|%a|%u|%g|$rel" "$path" >>"$out" 2>/dev/null || true
        fi
    done < <(
        find "$root" -mindepth 1 \
            \( -path "$root/var/lib/rpm" \
            -o -path "$root/var/lib/urpmi" \
            -o -path "$root/var/cache" \
            -o -path "$root/var/tmp" \
            -o -path "$root/var/log" \
            -o -path "$root/etc/urpmi" \
            -o -path "$root/etc/rpm" \
            -o -path "$root/proc" \
            -o -path "$root/sys" \
            -o -path "$root/dev" \) -prune -o -print0
    )
    LC_ALL=C sort -o "$out" "$out"
}

installed_in_pristine() {
    rpm --dbpath "$pristine/var/lib/rpm" -q "$1" >/dev/null 2>&1
}

passed=0
failed=0

compare_case() {
    local name=$1
    local ref_code=$2
    local cand_code=$3

    if [ "$ref_code" -ne "$cand_code" ]; then
        echo "FAIL: $name (exit reference=$ref_code candidate=$cand_code)"
        echo "--- reference stdout"; cat "$work/ref.out"
        echo "--- candidate stdout"; cat "$work/cand.out"
        echo "--- reference stderr"; cat "$work/ref.err"
        echo "--- candidate stderr"; cat "$work/cand.err"
        failed=$((failed + 1))
        return
    fi

    if [ "$ref_code" -ne 0 ]; then
        echo "FAIL: $name (both failed with exit $ref_code; the case is not meaningful)"
        echo "--- reference stdout"; cat "$work/ref.out"
        echo "--- candidate stdout"; cat "$work/cand.out"
        echo "--- reference stderr"; cat "$work/ref.err"
        echo "--- candidate stderr"; cat "$work/cand.err"
        failed=$((failed + 1))
        return
    fi

    if ! diff -u "$work/ref.set" "$work/cand.set" >"$work/state.diff"; then
        echo "FAIL: $name (RPMDB state differs)"
        cat "$work/state.diff"
        echo "--- candidate stdout"
        cat "$work/cand.out"
        echo "--- candidate stderr"
        cat "$work/cand.err"
        echo "--- reference stderr (plymouth/LOOP)"
        grep -iE 'plymouth|LOOP' "$work/ref.err" || true
        failed=$((failed + 1))
        return
    fi

    if [ -f "$work/ref.files" ] && [ -f "$work/cand.files" ]; then
        if ! diff -u "$work/ref.files" "$work/cand.files" >"$work/files.diff"; then
            echo "FAIL: $name (file tree differs)"
            head -200 "$work/files.diff"
            echo "--- candidate stdout"
            cat "$work/cand.out"
            echo "--- candidate stderr"
            cat "$work/cand.err"
            failed=$((failed + 1))
            return
        fi
    fi

    echo "OK: $name"
    passed=$((passed + 1))
}

run_install_case() {
    local name=$1
    shift

    rm -f "$work/ref.files" "$work/cand.files"
    reset_root
    echo "== reference: $name"
    set +e
    timeout 300 "$reference_install" --urpmi-root "$root" --auto --justdb "$@" \
        >"$work/ref.out" 2>"$work/ref.err"
    local ref_code=$?
    set -e
    nevra_set >"$work/ref.set"

    reset_root
    echo "== candidate: $name"
    set +e
    timeout 300 "$candidate" install --urpmi-root "$root" --auto --justdb \
        --tx-backend "$tx_backend" "$@" \
        >"$work/cand.out" 2>"$work/cand.err"
    local cand_code=$?
    set -e
    nevra_set >"$work/cand.set"

    compare_case "$name" "$ref_code" "$cand_code"
}

run_install_case_real() {
    local name=$1
    shift

    local scripts_flag="--noscripts"
    if [ "${GOLDEN_REAL_SCRIPTS:-0}" = "1" ]; then
        scripts_flag=""
    fi

    rm -f "$work/ref.files" "$work/cand.files"

    reset_root
    echo "== reference: $name"
    set +e
    timeout 300 "$reference_install" --urpmi-root "$root" --auto \
        $scripts_flag "$@" >"$work/ref.out" 2>"$work/ref.err"
    local ref_code=$?
    set -e
    nevra_set >"$work/ref.set"
    manifest "$work/ref.files"

    reset_root
    echo "== candidate: $name"
    set +e
    timeout 300 "$candidate" install --urpmi-root "$root" --auto \
        $scripts_flag --tx-backend "$tx_backend" "$@" \
        >"$work/cand.out" 2>"$work/cand.err"
    local cand_code=$?
    set -e
    nevra_set >"$work/cand.set"
    manifest "$work/cand.files"

    compare_case "$name" "$ref_code" "$cand_code"
}

run_remove_case_real() {
    local package=$1
    local scripts_flag="--noscripts"
    if [ "${GOLDEN_REAL_SCRIPTS:-0}" = "1" ]; then
        scripts_flag=""
    fi

    rm -f "$work/ref.files" "$work/cand.files"

    # Reference side: install, then remove the same package for real.
    reset_root
    echo "== reference: real install $package (remove prerequisite)"
    set +e
    timeout 300 "$reference_install" --urpmi-root "$root" --auto \
        $scripts_flag "$package" >"$work/ref.out" 2>"$work/ref.err"
    local ref_install_code=$?
    set -e
    if [ "$ref_install_code" -ne 0 ]; then
        echo "FAIL: remove --real $package (reference prerequisite install failed)"
        cat "$work/ref.out" "$work/ref.err"
        failed=$((failed + 1))
        return
    fi

    echo "== reference: remove --real $package"
    set +e
    timeout 300 "$reference_remove" --urpmi-root "$root" --auto \
        $scripts_flag "$package" >"$work/ref.out" 2>"$work/ref.err"
    local ref_code=$?
    set -e
    nevra_set >"$work/ref.set"
    manifest "$work/ref.files"

    # Candidate side: same sequence with urpm-ng.
    reset_root
    echo "== candidate: real install $package (remove prerequisite)"
    set +e
    timeout 300 "$candidate" install --urpmi-root "$root" --auto \
        $scripts_flag --tx-backend "$tx_backend" "$package" \
        >"$work/cand.out" 2>"$work/cand.err"
    local cand_install_code=$?
    set -e
    if [ "$cand_install_code" -ne 0 ]; then
        echo "FAIL: remove --real $package (candidate prerequisite install failed)"
        cat "$work/cand.out" "$work/cand.err"
        failed=$((failed + 1))
        return
    fi

    echo "== candidate: remove --real $package"
    set +e
    timeout 300 "$candidate" remove --urpmi-root "$root" --auto \
        $scripts_flag --tx-backend "$tx_backend" "$package" \
        >"$work/cand.out" 2>"$work/cand.err"
    local cand_code=$?
    set -e
    nevra_set >"$work/cand.set"
    manifest "$work/cand.files"

    compare_case "remove --real $package" "$ref_code" "$cand_code"
}

run_remove_case() {
    local name=$1
    shift

    rm -f "$work/ref.files" "$work/cand.files"
    reset_root
    echo "== reference: $name"
    set +e
    timeout 300 "$reference_remove" --urpmi-root "$root" --auto --justdb "$@" \
        >"$work/ref.out" 2>"$work/ref.err"
    local ref_code=$?
    set -e
    nevra_set >"$work/ref.set"

    reset_root
    echo "== candidate: $name"
    set +e
    timeout 300 "$candidate" remove --urpmi-root "$root" --auto --justdb \
        --tx-backend "$tx_backend" "$@" \
        >"$work/cand.out" 2> >(tee "$work/cand.err" >&2)
    local cand_code=$?
    set -e
    nevra_set >"$work/cand.set"

    compare_case "$name" "$ref_code" "$cand_code"
}

echo "== preparing isolated roots under $work"
prepare

if installed_in_pristine "$install_package"; then
    echo "note: $install_package is already installed; install case will be a no-op"
fi
if [ "$real" -eq 1 ]; then
    if [ "${GOLDEN_REAL_SCRIPTS:-0}" = "1" ]; then
        run_install_case_real "install --real (scripts) $install_package" "$install_package"
    else
        run_install_case_real "install --real --noscripts $install_package" "$install_package"
    fi
    if [ "${GOLDEN_REAL_REMOVE:-1}" = "1" ] && ! installed_in_pristine "$install_package"; then
        run_remove_case_real "$install_package"
    else
        echo "SKIP: remove --real round-trip"
    fi
else
    run_install_case "install --justdb $install_package" "$install_package"
fi

if [ -n "$remove_package" ]; then
    if installed_in_pristine "$remove_package"; then
        run_remove_case "remove --justdb $remove_package" "$remove_package"
    else
        echo "SKIP: remove case ($remove_package is not installed)"
    fi
else
    echo "SKIP: remove case (set GOLDEN_REMOVE_PACKAGE to enable)"
fi

echo
if [ "$failed" -eq 0 ]; then
    echo "OK: $passed transaction case(s) matched"
    exit 0
fi

echo "FAILED: $failed transaction case(s), $passed passed"
exit 1
