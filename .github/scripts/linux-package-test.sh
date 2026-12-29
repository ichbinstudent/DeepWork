#!/usr/bin/env bash
# Install, use, update and remove a DeepWork package in a container, as
# root, and update to it from the latest release, which is what people have.
# Containers have no systemd, so the test runs the service itself.
#   linux-package-test.sh PACKAGE
set -euo pipefail
pkg=$(realpath "$1")
fail() {
    echo "FAILED: $*" >&2
    exit 1
}
ok() { echo "ok: $*"; }

if [[ $pkg == *.pkg.tar.zst ]]; then
    install() { pacman -U --noconfirm "$pkg"; }
    reinstall() { install; }
    remove() { pacman -R --noconfirm deepwork-bin; }
    package_files() { pacman -Qlq deepwork-bin; }
    # Keeps the data, like "remove".
    delete_data() { rm -rf /var/lib/deepwork /etc/deepwork; }
    install_release() {
        local pages=https://ichbinstudent.github.io/DeepWork/pacman/x86_64
        download "$pages/deepwork-bin-$1-1-x86_64.pkg.tar.zst" /tmp/release.pkg.tar.zst
        pacman -U --noconfirm /tmp/release.pkg.tar.zst
    }
    purges=0
elif command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -q >/dev/null
    install() { apt-get install -y -q "$pkg"; }
    reinstall() { apt-get install -y -q --reinstall "$pkg"; }
    remove() { apt-get remove -y -q deepwork; }
    purge() { apt-get purge -y -q deepwork; }
    package_files() { dpkg -L deepwork; }
    # "purge" did it.
    delete_data() { :; }
    install_release() {
        command -v curl >/dev/null || apt-get install -y -q curl ca-certificates
        download "$releases/download/v$1/deepwork_$1-1_amd64.deb" /tmp/release.deb
        apt-get install -y -q /tmp/release.deb
    }
    purges=1
else
    install() { dnf install -y -q "$pkg"; }
    reinstall() { dnf reinstall -y -q "$pkg"; }
    remove() { dnf remove -y -q deepwork; }
    purge() { :; }
    package_files() { rpm -ql deepwork; }
    delete_data() { rm -rf /var/lib/deepwork /etc/deepwork; }
    install_release() {
        download "$releases/download/v$1/deepwork-$1-1.x86_64.rpm" /tmp/release.rpm
        dnf install -y -q /tmp/release.rpm
    }
    purges=0
fi
releases=https://github.com/ichbinstudent/DeepWork/releases
download() { curl -sSfL --retry 3 --retry-all-errors --max-time 120 -o "$2" "$1"; }

# Installing pulls in the dependencies and records who installed it.
SUDO_UID=4242 install || fail "install"
for p in deepwork deepwork-daemon deepworkctl; do
    version_out=$("$p" --version) || fail "$p --version"
    grep -q "^$p [0-9]" <<<"$version_out" || fail "$p --version"
done
version_out=$(/usr/lib/deepwork/deepwork-semantic --version) || fail "deepwork-semantic --version"
grep -q "^deepwork-semantic [0-9]" <<<"$version_out" || fail "deepwork-semantic --version"
ok "installed, programs run (libraries found)"
grep -q 'ExecStart=/usr/bin/deepwork-daemon' /usr/lib/systemd/system/deepwork.service || fail "service unit"
test -f /usr/share/metainfo/io.github.ichbinstudent.DeepWork.metainfo.xml || fail "AppStream metadata"
# Container images skip documentation when installing, so ask the package.
files=$(package_files)
for f in THIRD-PARTY-NOTICES.txt deepworkctl.1.gz deepwork-daemon.8.gz; do
    grep -q "/$f$" <<<"$files" || fail "$f in the package"
done
ok "service unit, desktop metadata and notices installed"
host=io.github.ichbinstudent.deepwork.json
browsers=(/etc/opt/chrome /etc/chromium /etc/opt/edge /usr/lib/mozilla)
if [[ $pkg == *.rpm ]]; then browsers+=(/usr/lib64/mozilla); fi
for dir in "${browsers[@]}"; do
    grep -q '"path": "/usr/lib/deepwork/deepwork-native-host.sh"' "$dir/native-messaging-hosts/$host" ||
        fail "$dir lets browsers connect to the service"
done
# Browsers ask with a length and then JSON.
reply=$(printf '\x0e\0\0\0{"cmd":"ping"}' | /usr/lib/deepwork/deepwork-native-host.sh 2>&1 | tr -d '\0') || true
grep -q '"ok"' <<<"$reply" || fail "the browsers' connection starts: $reply"
test -f /usr/share/deepwork/browser-extension/manifest.json || fail "browser extension"
grep -q '"gecko"' /usr/share/deepwork/browser-extension-firefox/manifest.json || fail "browser extension for Firefox"
overlay=src/coach_overlay.js
test -f "/usr/share/deepwork/browser-extension-firefox/$overlay" || fail "Firefox's extension has $overlay"
test ! -e "/usr/share/deepwork/browser-extension/$overlay" || fail "only Firefox's extension has $overlay"
ok "browser extension and its connection installed"
if grep -q 4242 /etc/deepwork/config.json 2>/dev/null; then
    ok "the installing user (SUDO_UID) may control DeepWork"
elif [[ $purges == 1 ]]; then
    fail "SUDO_UID not recorded"
else
    echo "note: this package manager doesn't pass SUDO_UID to scripts"
fi

start_service() {
    /usr/bin/deepwork-daemon >/tmp/deepwork.log 2>&1 &
    service=$!
    for _ in $(seq 40); do
        deepworkctl status >/dev/null 2>&1 && return
        sleep 0.25
    done
    cat /tmp/deepwork.log
    fail "service doesn't answer"
}
stop_service() {
    kill "$service" 2>/dev/null || true
    wait "$service" 2>/dev/null || true
}
start_service

deepworkctl add Test example.com >/dev/null
deepworkctl start Test 5 >/dev/null
for _ in $(seq 40); do
    grep -q '0.0.0.0 example.com' /etc/hosts && break
    sleep 0.25
done
grep -q '0.0.0.0 example.com' /etc/hosts || {
    cat /tmp/deepwork.log
    fail "hosts file blocks example.com"
}
ok "blocking example.com"

# Use a random lock so the block locks immediately (strict blocks require
# confirmation and wait out a 60s undo grace window before locking).
deepworkctl add Locked --lock random example.org >/dev/null
deepworkctl start Locked 5 >/dev/null
if remove; then fail "removal goes ahead while a block is locked"; fi
test -x /usr/bin/deepwork-daemon || fail "still installed"
ok "removal refused while a block is locked"

reinstall || fail "update (reinstall)"
deepworkctl locked || fail "lock kept through the update"
status_out=$(deepworkctl status) || fail "blocks kept through the update"
grep -q Test <<<"$status_out" || fail "blocks kept through the update"
ok "update keeps blocks and the lock"

# Forget the locked block (the test can't wait for it), then remove.
stop_service
# Stands in for the app in the tray. Containers may come without pkill.
(
    printf deepwork >/proc/self/task/$BASHPID/comm
    while :; do sleep 1; done
) &
app=$!
if remove; then fail "removal goes ahead while a block is locked and the service is stopped"; fi
test -x /usr/bin/deepwork-daemon || fail "still installed"
kill -0 "$app" || fail "the app keeps running when removal is refused"
ok "removal refused by the saved blocks while the service is stopped"
rm /var/lib/deepwork/config.json /var/lib/deepwork/runtime.json
rm -f /var/lib/deepwork/config.json.bak /var/lib/deepwork/runtime.json.bak \
    /var/lib/deepwork/state.json /var/lib/deepwork/state.json.bak
start_service
remove || fail "remove"
stop_service
test ! -e /usr/bin/deepwork-daemon || fail "programs removed"
! grep -q 'example\.' /etc/hosts || fail "hosts file cleaned"
for dir in "${browsers[@]}"; do
    test ! -L "$dir/native-messaging-hosts/$host" || fail "$dir cleaned"
done
test ! -e /usr/lib/deepwork -a ! -e /usr/share/deepwork || fail "browser extension removed"
ok "removed, hosts file clean"
if command -v pkill >/dev/null; then
    ! kill -0 "$app" 2>/dev/null || fail "app closed"
    ok "app closed"
else
    kill "$app"
fi
if [[ $pkg == *.pkg.tar.zst ]]; then
    test -d /var/lib/deepwork || fail "state directory kept after removal"
    test -d /etc/deepwork || fail "configuration directory kept after removal"
elif [[ $purges == 1 ]]; then
    test -d /var/lib/deepwork || fail "data kept after remove"
    purge || fail "purge"
    test ! -e /var/lib/deepwork -a ! -e /etc/deepwork || fail "purge deletes the data"
    ok "purge deletes the data"
fi

# Update from the latest release.
delete_data
command -v curl >/dev/null || { apt-get install -y -q curl ca-certificates || fail "curl"; }
release=$(curl -sSfLI --retry 3 --retry-all-errors -o /dev/null -w '%{url_effective}' "$releases/latest")
release=${release##*/v}
echo "The latest release is $release"
SUDO_UID=4242 install_release "$release" || fail "install the release $release"
version_out=$(deepworkctl --version)
grep -qF "deepworkctl $release" <<<"$version_out" || fail "the release $release runs"
start_service
deepworkctl add Test --lock none list:social example.com app:example >/dev/null
deepworkctl add Locked --lock random example.org >/dev/null
deepworkctl start Locked 30 >/dev/null
stop_service
install || fail "update from $release"
version_out=$(deepworkctl --version)
if [[ $version_out == "deepworkctl $release" ]]; then echo "note: $release is this version"; fi
start_service
deepworkctl locked || fail "the lock is kept through the update from $release"
status_out=$(deepworkctl status) || fail "status after the update from $release"
for block in Test Locked; do
    grep -q "$block" <<<"$status_out" || fail "$block is kept through the update from $release"
done
json=$(deepworkctl status --json)
for part in example.com list:social example.org; do
    grep -qF "${part#list:}" <<<"$json" || fail "$part is kept through the update from $release"
done
deepworkctl start Test 5 >/dev/null || fail "a block from $release starts"
deepworkctl coach start "Write the report" 5 >/dev/null || fail "Focus Coach starts after the update"
review=$(deepworkctl coach stop) || fail "Focus Coach stops after the update"
grep -q "Write the report" <<<"$review" || fail "Focus Coach's review after the update"
if remove; then fail "removal goes ahead while a block from $release is locked"; fi
! grep -q "panicked at" /tmp/deepwork.log || fail "$(cat /tmp/deepwork.log)"
stop_service
ok "updating from $release keeps blocks and the lock"
echo "All package checks passed."
