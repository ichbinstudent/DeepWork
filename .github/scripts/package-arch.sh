#!/usr/bin/env bash
# Run as an unprivileged user on Arch: package-arch.sh RELEASE_TARBALL OUT_DIR
set -euo pipefail

root=$(cd -- "$(dirname -- "$0")/../.." && pwd)
tarball=$(realpath -- "$1")
name=${tarball##*/}
if [[ ! $name =~ ^deepwork-([0-9]+\.[0-9]+\.[0-9]+)-linux-x86_64\.tar\.gz$ ]]; then
    echo "Expected a stable DeepWork Linux x86_64 release tarball, got $name" >&2
    exit 1
fi
version=${BASH_REMATCH[1]}
mkdir -p -- "$2"
out=$(realpath -- "$2")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

cp -- "$tarball" "$work/"
cp -- "$root"/packaging/arch/{deepwork.install,pre-remove.sh,deepwork-remove.hook} "$work/"
cp -- "$root"/packaging/linux/{postinst.sh,man/*} "$work/"
sed "s/@VERSION@/$version/" "$root/packaging/arch/PKGBUILD" >"$work/PKGBUILD"
cd "$work"
makepkg --geninteg >>PKGBUILD
# The payload is prebuilt. Run makepkg without installing runtime dependencies.
PKGDEST="$out" PKGEXT=.pkg.tar.zst makepkg --nodeps --noconfirm --holdver
