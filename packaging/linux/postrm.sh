#!/bin/sh
# After removing DeepWork (deb: postrm, rpm: %postun). `apt purge` also
# deletes blocks, statistics and settings; with rpm they stay in
# /var/lib/deepwork and /etc/deepwork.
set -e
if [ "$1" = purge ]; then
    rm -rf /var/lib/deepwork /etc/deepwork
fi
# The links from postinst.sh, unless this is an update.
if [ ! -e /usr/lib/deepwork/native-host-chromium.json ]; then
    for dir in /etc/opt/chrome /etc/opt/edge; do
        rm -f "$dir/native-messaging-hosts/io.github.ichbinstudent.deepwork.json"
        rmdir "$dir/native-messaging-hosts" "$dir" 2>/dev/null || true
    done
fi
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || true
fi
gtk-update-icon-cache -q -t /usr/share/icons/hicolor 2>/dev/null || true
update-desktop-database -q /usr/share/applications 2>/dev/null || true
exit 0
