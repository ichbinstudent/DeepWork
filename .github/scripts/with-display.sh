#!/usr/bin/env bash
# Runs a command that opens GTK windows, on a display that nobody sees:
#   with-display.sh COMMAND [ARGUMENT...]
# Without one, the GTK tests would pass without testing anything.
set -euo pipefail
runtime=$(mktemp -d)
# The display puts its socket into XDG_RUNTIME_DIR, and the tests look for it there.
export XDG_RUNTIME_DIR=$runtime XDG_CONFIG_HOME=$runtime/config XDG_DATA_HOME=$runtime/data
gtk4-broadwayd :7 >"$runtime/broadway.log" 2>&1 &
display=$!
trap 'kill "$display" 2>/dev/null || true; rm -rf "$runtime"' EXIT
export GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 GSK_RENDERER=cairo GTK_A11Y=test
export DEEPWORK_TEST_DISPLAY=1
for _ in $(seq 100); do
    [[ -S $runtime/broadway8.socket ]] && break
    sleep 0.1
done
if [[ ! -S $runtime/broadway8.socket ]]; then
    echo "with-display.sh: the display didn't start:" >&2
    cat "$runtime/broadway.log" >&2
    exit 1
fi
dbus-run-session -- "$@"
