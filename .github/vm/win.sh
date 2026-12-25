. ./w.sh
s a1; pgrep -af 'qemu-system-x86_64 -name win' | cut -c1-120; python3 host.py qmp '{"execute":"query-status"}'
