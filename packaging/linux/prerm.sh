#!/bin/sh
# Before removing DeepWork (deb: prerm, rpm: %preun). Removal is refused
# while a block is locked; updates go ahead (locks survive them).
set -e
case "$1" in
    remove | 0) ;;
    *) exit 0 ;;
esac
# Whether a block is locked (0) or not (1). Anything else: no answer.
lock_state() {
    lock_rc=0
    /usr/bin/deepworkctl locked >/dev/null 2>&1 || lock_rc=$?
}
lock_state
if [ "$lock_rc" -gt 1 ] && [ -d /run/systemd/system ]; then
    # The service may have been stopped: start it and ask again.
    systemctl start deepwork.service >/dev/null 2>&1 || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        lock_state
        [ "$lock_rc" -gt 1 ] || break
        sleep 1
    done
fi
if [ "$lock_rc" -eq 0 ]; then
    echo "DeepWork: a block is locked or a freeze is running. Remove DeepWork again when it's over." >&2
    exit 1
elif [ "$lock_rc" -ne 1 ]; then
    # --cleanup refuses by itself while a lock is on.
    echo "DeepWork: the service doesn't answer. Looking at the saved blocks instead." >&2
fi
if [ -d /run/systemd/system ]; then
    systemctl stop deepwork.service >/dev/null 2>&1 || true
    # Take the blocks out of the hosts file, browsers and firewall.
    if ! /usr/bin/deepwork-daemon --cleanup; then
        systemctl start deepwork.service >/dev/null 2>&1 || true
        exit 1
    fi
    systemctl disable deepwork.service >/dev/null 2>&1 || true
else
    # Take the blocks out of the hosts file, browsers and firewall.
    /usr/bin/deepwork-daemon --cleanup
fi
# The app quits properly on this signal (and turns notifications back on).
pkill -x deepwork >/dev/null 2>&1 || true
exit 0
