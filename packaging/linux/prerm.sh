#!/bin/sh
# Before removing DeepWork (deb: prerm, rpm: %preun). Removal is refused
# while a block is locked; updates go ahead (locks survive them).
set -e
case "$1" in
    remove | 0) ;;
    *) exit 0 ;;
esac
lock_rc=0
/usr/bin/deepworkctl locked >/dev/null 2>&1 || lock_rc=$?
if [ "$lock_rc" -eq 0 ]; then
    echo "DeepWork: a block is locked or a freeze is running. Remove DeepWork again when it's over." >&2
    exit 1
elif [ "$lock_rc" -ne 1 ]; then
    echo "DeepWork: cannot reach the DeepWork service to verify lock state (exit $lock_rc). Start deepwork.service and try again." >&2
    exit 1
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
exit 0
