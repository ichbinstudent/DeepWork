# tray icon, menu, window
cat > lib.sh <<'L'
s() { python3 /vm/host.py shot "$1"; }
c() { python3 /vm/host.py click "$@"; }
k() { python3 /vm/host.py key "$@"; }
t() { python3 /vm/host.py type "$1"; }
u() { ./g "export XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus WAYLAND_DISPLAY=\$(basename \$(ls /run/user/1000/wayland-? | head -1)); $*"; }
L
. ./lib.sh
c 364 679; sleep 2; s a0
D=$(find /vm/release -name '*linux-x86_64.tar.gz' ! -name '*debug*'); echo "$D"
./g 'cat > /run/user/1000/deepwork/tray-icons/deepwork-active-symbolic.svg; cp /run/user/1000/deepwork/tray-icons/deepwork-active-symbolic.svg /run/user/1000/deepwork/tray-icons/hicolor/scalable/status/' <<'X'
<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><style type="text/css" id="current-color-scheme">.ColorScheme-Text{color:#222}</style><path class="ColorScheme-Text" fill="currentColor" fill-rule="evenodd" d="M8 .5 2 2.75v4.5c0 3.9 2.6 6.9 6 8.25 3.4-1.35 6-4.35 6-8.25v-4.5zM5.2 6.6 4 7.8l2.9 2.9 5.1-5.1-1.2-1.2-3.9 3.9z"/></svg>

X
./g 'cat > /run/user/1000/deepwork/tray-icons/deepwork-break-symbolic.svg; cp /run/user/1000/deepwork/tray-icons/deepwork-break-symbolic.svg /run/user/1000/deepwork/tray-icons/hicolor/scalable/status/' <<'X'
<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><style type="text/css" id="current-color-scheme">.ColorScheme-Text{color:#222}</style><path class="ColorScheme-Text" fill="currentColor" fill-rule="evenodd" d="M1.5 6h10v4a4 4 0 0 1-4 4h-2a4 4 0 0 1-4-4zm10 1h1a2.2 2.2 0 0 1 0 4.4h-1.3c.2-.45.3-.9.3-1.4V9.6h1a.8.8 0 0 0 0-1.6h-1zM4 1h1.4v3.5H4zm3 0h1.4v3.5H7z"/></svg>

X
./g 'cat > /run/user/1000/deepwork/tray-icons/deepwork-frozen-symbolic.svg; cp /run/user/1000/deepwork/tray-icons/deepwork-frozen-symbolic.svg /run/user/1000/deepwork/tray-icons/hicolor/scalable/status/' <<'X'
<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><style type="text/css" id="current-color-scheme">.ColorScheme-Text{color:#222}</style><g class="ColorScheme-Text" fill="currentColor"><rect x="7.2" y="0.5" width="1.6" height="15" rx=".8"/><rect x="7.2" y="0.5" width="1.6" height="15" rx=".8" transform="rotate(60 8 8)"/><rect x="7.2" y="0.5" width="1.6" height="15" rx=".8" transform="rotate(-60 8 8)"/><path d="M5.6 1.7 8 4.1l2.4-2.4 1 1L8 6.1 4.6 2.7zm0 12.6L8 11.9l2.4 2.4 1-1L8 9.9l-3.4 3.4z"/></g></svg>

X
./g 'cat > /run/user/1000/deepwork/tray-icons/deepwork-idle-symbolic.svg; cp /run/user/1000/deepwork/tray-icons/deepwork-idle-symbolic.svg /run/user/1000/deepwork/tray-icons/hicolor/scalable/status/' <<'X'
<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><style type="text/css" id="current-color-scheme">.ColorScheme-Text{color:#222}</style><path class="ColorScheme-Text" fill="currentColor" fill-rule="evenodd" d="M8 1a7 7 0 1 0 0 14A7 7 0 0 0 8 1zm0 2a5 5 0 1 1 0 10A5 5 0 0 1 8 3zm0 3a2 2 0 1 0 0 4 2 2 0 0 0 0-4z"/></svg>

X
./g 'cat > /run/user/1000/deepwork/tray-icons/deepwork-locked-symbolic.svg; cp /run/user/1000/deepwork/tray-icons/deepwork-locked-symbolic.svg /run/user/1000/deepwork/tray-icons/hicolor/scalable/status/' <<'X'
<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><style type="text/css" id="current-color-scheme">.ColorScheme-Text{color:#222}</style><path class="ColorScheme-Text" fill="currentColor" fill-rule="evenodd" d="M8 .5 2 2.75v4.5c0 3.9 2.6 6.9 6 8.25 3.4-1.35 6-4.35 6-8.25v-4.5zM8 4.5a1.9 1.9 0 0 0-1 3.52V11h2V8.02A1.9 1.9 0 0 0 8 4.5z"/></svg>

X
./g 'cat > /run/user/1000/deepwork/tray-icons/deepwork-offline-symbolic.svg; cp /run/user/1000/deepwork/tray-icons/deepwork-offline-symbolic.svg /run/user/1000/deepwork/tray-icons/hicolor/scalable/status/' <<'X'
<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><style type="text/css" id="current-color-scheme">.ColorScheme-Text{color:#222}</style><path class="ColorScheme-Text" fill="currentColor" fill-rule="evenodd" d="M8 1a7 7 0 1 0 0 14A7 7 0 0 0 8 1zM3 8a5 5 0 0 1 8.03-3.97l-7 7A4.98 4.98 0 0 1 3 8zm1.97 3.97 7-7A5 5 0 0 1 4.97 11.97z"/></svg>

X
./g 'ls -la /run/user/1000/deepwork/tray-icons'
u 'systemctl --user restart plasma-plasmashell; sleep 6; echo $WAYLAND_DISPLAY; systemctl --user show-environment | grep -E "DISPLAY|DESKTOP|XDG"'
s a1
c 982 769; sleep 4; s a2
c 982 769 right; sleep 2; s a3
