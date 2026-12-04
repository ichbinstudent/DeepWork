#!/usr/bin/env bash
# sign-arch-repository.sh PACKAGE PUBLIC_KEY_ASC OUT_DIR
# The corresponding signing key must already be in the caller's GPG keyring.
set -euo pipefail

package=$(realpath -- "$1")
public_key=$(realpath -- "$2")
fingerprint=$(gpg --batch --with-colons --show-keys "$public_key" |
    awk -F: '$1 == "fpr" && !seen++ { print $10 }')
test -n "$fingerprint"

mkdir -p -- "$3/x86_64"
cp -- "$public_key" "$3/deepwork-pacman.asc"
cd "$3/x86_64"
cp -- "$package" .
name=${package##*/}
gpg --batch --local-user "$fingerprint" --detach-sign "$name"
repo-add --sign --key "$fingerprint" deepwork.db.tar.gz "$name"

# Pages artifacts must contain regular files, not repo-add's symlinks.
for file in deepwork.{db,files}{,.sig}; do
    if [[ -L $file ]]; then
        target=$(readlink "$file")
        rm -- "$file"
        cp -- "$target" "$file"
    fi
done
gpg --batch --verify "$name.sig" "$name"
gpg --batch --verify deepwork.db.sig deepwork.db
