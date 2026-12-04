#!/bin/sh
set -eu

if /usr/bin/deepworkctl locked >/dev/null 2>&1; then
    echo "DeepWork: a block is locked or a freeze is running. Remove DeepWork again when it ends." >&2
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
