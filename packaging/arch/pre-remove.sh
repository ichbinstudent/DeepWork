#!/bin/sh
set -eu

lock_rc=0
/usr/bin/deepworkctl locked >/dev/null 2>&1 || lock_rc=$?
if [ "$lock_rc" -eq 0 ]; then
    echo "DeepWork: a block is locked or a freeze is running. Remove DeepWork again when it ends." >&2
    exit 1
elif [ "$lock_rc" -ne 1 ]; then
    echo "DeepWork: cannot reach the DeepWork service to verify lock state (exit $lock_rc). Start deepwork.service and try again." >&2
    exit 1
fi

if [ -d /run/systemd/system ]; then
    systemctl stop deepwork.service
    if ! /usr/bin/deepwork-daemon --cleanup; then
        systemctl start deepwork.service
        exit 1
    fi
    systemctl disable deepwork.service
else
    /usr/bin/deepwork-daemon --cleanup
fi
