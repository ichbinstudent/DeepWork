#!/usr/bin/env bash
# Lint an Arch Linux PKGBUILD template or built *.pkg.tar.zst package with namcap.
# Prints all namcap output (keeping W: warnings visible and non-blocking) and exits
# non-zero if namcap fails or emits any E: error line.
#   lint-arch-package.sh TARGET [TARGET ...]
set -euo pipefail

if [[ $# -eq 0 ]]; then
    echo "Usage: $0 <PKGBUILD|*.pkg.tar.zst> [...]" >&2
    exit 1
fi

if ! command -v namcap >/dev/null 2>&1; then
    echo "error: 'namcap' is not installed or not in PATH" >&2
    exit 1
fi

work_root=$(mktemp -d)
trap 'rm -rf -- "$work_root"' EXIT

dummy_sha256='0000000000000000000000000000000000000000000000000000000000000000'
failed=0
stage_index=0

run_namcap() {
    local target=$1
    local output rc=0

    output=$(namcap "$target" 2>&1) || rc=$?
    if [[ -n $output ]]; then
        printf '%s\n' "$output"
    fi

    if [[ $rc -ne 0 ]] || grep -Eq '(^|[[:space:]])E:' <<<"$output"; then
        failed=1
    fi
}

stage_pkgbuild() {
    local src_pkgbuild=$1
    local src_dir stage rendered_pkgbuild source_count install_script i

    stage_index=$((stage_index + 1))
    stage="$work_root/pkgbuild-$stage_index"
    mkdir -p -- "$stage"

    src_dir=$(dirname -- "$src_pkgbuild")
    rendered_pkgbuild="$stage/PKGBUILD"
    sed 's/@VERSION@/0.0.0/g' "$src_pkgbuild" >"$rendered_pkgbuild"

    if [[ -f $src_dir/deepwork.install ]]; then
        cp -- "$src_dir/deepwork.install" "$stage/"
    fi

    install_script=$(bash -c 'source "$1" 2>/dev/null && printf "%s" "${install:-}"' _ "$rendered_pkgbuild" || true)
    if [[ -n $install_script && -f $src_dir/$install_script && ! -e $stage/$install_script ]]; then
        cp -- "$src_dir/$install_script" "$stage/"
    fi

    if ! grep -Eq '^[[:space:]]*(sha256sums|sha512sums|b2sums|md5sums|sha1sums|sha224sums|sha384sums)=' "$rendered_pkgbuild"; then
        source_count=$(bash -c 'source "$1" 2>/dev/null && printf "%s" "${#source[@]}"' _ "$rendered_pkgbuild" || true)
        if [[ $source_count =~ ^[1-9][0-9]*$ ]]; then
            {
                printf '\nsha256sums=('
                for ((i = 0; i < source_count; i++)); do
                    if [[ $i -gt 0 ]]; then
                        printf ' '
                    fi
                    printf "'%s'" "$dummy_sha256"
                done
                printf ')\n'
            } >>"$rendered_pkgbuild"
        fi
    fi

    printf '%s\n' "$rendered_pkgbuild"
}

for target in "$@"; do
    if [[ ! -f $target ]]; then
        echo "error: target not found: $target" >&2
        failed=1
        continue
    fi

    base=$(basename -- "$target")
    if [[ $base == PKGBUILD ]]; then
        staged=$(stage_pkgbuild "$target")
        run_namcap "$staged"
    elif [[ $base == *.pkg.tar.zst ]]; then
        run_namcap "$target"
    else
        echo "error: unsupported target '$target' (expected PKGBUILD or *.pkg.tar.zst)" >&2
        failed=1
    fi
done

exit "$failed"
