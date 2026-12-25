#!/usr/bin/env bash
# Remove DeepWork. Refuses while a block is locked or a freeze is running.
#   --purge   also delete blocks, statistics and settings
set -euo pipefail

PURGE=0
if [[ $# -eq 1 && $1 == --purge ]]; then
    PURGE=1
elif [[ $# -gt 0 ]]; then
    echo "usage: [PREFIX=/usr/local] uninstall.sh [--purge]"
    echo "  --purge   also delete blocks, statistics and settings"
    [[ $1 == --help || $1 == -h ]] && exit 0
    exit 2
fi

PREFIX="${PREFIX:-/usr/local}"
BINDIR="$PREFIX/bin"
DATADIR="$PREFIX/share"
# Run a command as root with sudo, doas or run0 (or $SUDO).
if [[ -z "${SUDO:-}" ]]; then
    for c in sudo doas run0; do
        command -v "$c" >/dev/null && SUDO=$c && break
    done
fi
[[ -n "${SUDO:-}" ]] || { echo "Needs sudo, doas or run0 (or set SUDO)." >&2; exit 1; }

if [[ ! -x "$BINDIR/deepworkctl" ]]; then
    echo "Cannot verify lock state: $BINDIR/deepworkctl was not found. Aborting uninstall." >&2
    exit 1
fi

# Whether a block is locked (0) or not (1). Anything else: no answer.
lock_state() {
    lock_rc=0
    "$BINDIR/deepworkctl" locked >/dev/null 2>&1 || lock_rc=$?
}
lock_state
if [[ $lock_rc -gt 1 && -d /run/systemd/system ]]; then
    # The service may have been stopped: start it and ask again.
    $SUDO systemctl start deepwork.service >/dev/null 2>&1 || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        lock_state
        [[ $lock_rc -gt 1 ]] || break
        sleep 1
    done
fi
if [[ $lock_rc -eq 0 ]]; then
    echo "A block is locked or a freeze is running. Uninstall again when it's over." >&2
    "$BINDIR/deepworkctl" status || true
    exit 1
elif [[ $lock_rc -ne 1 ]]; then
    # --cleanup refuses by itself while a lock is on.
    echo "The DeepWork service doesn't answer. Looking at the saved blocks instead." >&2
fi

pkill -x deepwork 2>/dev/null || true
if [[ -d /run/systemd/system ]]; then
    $SUDO systemctl stop deepwork.service 2>/dev/null || true
    # Remove our /etc/hosts section and browser policies.
    if ! $SUDO "$BINDIR/deepwork-daemon" --cleanup; then
        $SUDO systemctl start deepwork.service 2>/dev/null || true
        exit 1
    fi
    $SUDO systemctl disable deepwork.service 2>/dev/null || true
else
    # Remove our /etc/hosts section and browser policies.
    $SUDO "$BINDIR/deepwork-daemon" --cleanup
fi

$SUDO rm -f "$BINDIR/deepwork" "$BINDIR/deepwork-daemon" "$BINDIR/deepworkctl" \
    "$DATADIR/applications/io.github.ichbinstudent.DeepWork.desktop" \
    "$DATADIR/icons/hicolor/scalable/apps/io.github.ichbinstudent.DeepWork.svg" \
    "$DATADIR/metainfo/io.github.ichbinstudent.DeepWork.metainfo.xml" \
    "$DATADIR/man/man1/deepwork.1" "$DATADIR/man/man1/deepworkctl.1" \
    "$DATADIR/man/man8/deepwork-daemon.8" \
    /etc/xdg/autostart/io.github.ichbinstudent.DeepWork-autostart.desktop \
    /etc/systemd/system/deepwork.service
$SUDO rm -rf "$PREFIX/lib/deepwork" "$DATADIR/deepwork" "$DATADIR/doc/deepwork"
# The browser extension's connection to the service.
for dir in /etc/opt/chrome /etc/chromium /etc/opt/edge /usr/lib/mozilla /usr/lib64/mozilla; do
    $SUDO rm -f "$dir/native-messaging-hosts/io.github.ichbinstudent.deepwork.json"
    $SUDO rmdir "$dir/native-messaging-hosts" "$dir" 2>/dev/null || true
done
$SUDO systemctl daemon-reload

if [[ $PURGE -eq 1 ]]; then
    $SUDO rm -rf /var/lib/deepwork /etc/deepwork
    echo "DeepWork and all its data were removed."
else
    echo "DeepWork was removed. Your blocks are kept in /var/lib/deepwork (use --purge to delete them)."
fi
