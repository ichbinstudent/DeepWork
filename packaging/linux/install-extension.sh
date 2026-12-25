#!/usr/bin/env bash
# Install the browser extension, and what browsers need to start its
# connection to the service. Used by install.sh and the packages.
#   install-extension.sh PREFIX [ROOT]   (ROOT: a folder that stands in for /)
# Run it from the folder that has extension/.
set -euo pipefail
prefix=$1
root=${2:-}
host=io.github.ichbinstudent.deepwork
lib=$prefix/lib/deepwork

install -Dm755 extension/native-messaging/deepwork-native-host.sh "$root$lib/deepwork-native-host.sh"

# Browsers only take a folder with a manifest.json, and Firefox needs another
# one than the others.
for browser in chromium firefox; do
    dir=$root$prefix/share/deepwork/browser-extension
    manifest=extension/manifest.json
    if [[ $browser == firefox ]]; then
        dir+=-firefox
        manifest=extension/manifest.firefox.json
    fi
    rm -rf "$dir"
    install -Dm644 "$manifest" "$dir/manifest.json"
    install -Dm644 -t "$dir" extension/*.html extension/*.css extension/*.js
    install -Dm644 -t "$dir/icons" extension/icons/*
    install -Dm644 -t "$dir/src" extension/src/*
    # Only Firefox shows the coach's question in the page.
    [[ $browser == firefox ]] || rm "$dir/src/coach_overlay.js"
    sed "s|\"path\": .*|\"path\": \"$lib/deepwork-native-host.sh\",|" \
        "extension/native-messaging/$host.$browser.json" >"$root$lib/native-host-$browser.json"
    chmod 644 "$root$lib/native-host-$browser.json"
done

# Where browsers look. Brave and Vivaldi use Chrome's or Chromium's folder.
link() {
    install -dm755 "$root$1"
    ln -sfn "$lib/native-host-$2.json" "$root$1/$host.json"
}
link /etc/opt/chrome/native-messaging-hosts chromium
link /etc/chromium/native-messaging-hosts chromium
link /etc/opt/edge/native-messaging-hosts chromium
link /usr/lib/mozilla/native-messaging-hosts firefox
# Fedora's Firefox looks here instead. On Arch it's the same folder.
if [[ -z $root && -d /usr/lib64/mozilla && ! -L /usr/lib64 ]]; then
    link /usr/lib64/mozilla/native-messaging-hosts firefox
fi
