#!/usr/bin/env bash
# Uses the app at random for SECONDS with each SEED, all at the same time, each together with a
# service of its own that leaves the system alone:
#   gui-monkey.sh SECONDS SEED...
# On Linux, run it with with-display.sh. On Windows (in MSYS2), its windows are on the screen.
set -euo pipefail
seconds=$1
shift
cargo build --locked -p deepwork-daemon
app=$(cargo test --locked -p deepwork --no-run --message-format=json |
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -n 1)
app=${app//\\\\//} # C:\\... in JSON
bin=${CARGO_TARGET_DIR:-target}/debug
work=$(mktemp -d)
trap 'rm -rf "$work" || true' EXIT

use_app() {
    local seed=$1 home=$work/$1 service status=0
    mkdir "$home"
    export DEEPWORK_SOCKET=$home/socket DEEPWORK_SYNC_HOME=$home/sync RUST_BACKTRACE=1
    export XDG_CONFIG_HOME=$home/config XDG_DATA_HOME=$home/data
    if [[ ${OS:-} == Windows_NT ]]; then
        DEEPWORK_SOCKET="\\\\.\\pipe\\deepwork-monkey-$seed"
    fi
    # It blocks what is installed, which may be the terminal that this runs in.
    "$bin/deepwork-daemon" --sandbox "$home/system" --keep-apps --socket "$DEEPWORK_SOCKET" \
        >"$home/service.log" 2>&1 &
    service=$!
    for _ in $(seq 50); do
        "$bin/deepworkctl" status >/dev/null 2>&1 && break
        sleep 0.1
    done
    # Something to begin with: idle, on, and locked blocks.
    {
        "$bin/deepworkctl" add Social --lock none list:social news.test
        "$bin/deepworkctl" add Games --lock cooldown --cooldown 5 app:game
        "$bin/deepworkctl" add Video --lock none video.test
        "$bin/deepworkctl" add Locked --lock random forum.test
        "$bin/deepworkctl" start Video 90
        "$bin/deepworkctl" start Locked 90
    } >"$home/setup.log"
    # The proxy that isn't there keeps it from downloading anything.
    https_proxy=http://127.0.0.1:9 http_proxy=http://127.0.0.1:9 \
        DEEPWORK_MONKEY=$seed DEEPWORK_MONKEY_SECONDS=$seconds timeout $((seconds + 60)) \
        "$app" survives_random_use --nocapture >"$home/app.log" 2>&1 || status=$?
    "$bin/deepworkctl" status >/dev/null || status=1
    ! grep -q "panicked at" "$home/service.log" || status=1
    kill "$service" || true
    return "$status"
}

runs=()
for seed in "$@"; do
    use_app "$seed" &
    runs+=($!)
done
failed=0
for seed in "$@"; do
    if wait "${runs[0]}"; then
        grep "^monkey $seed:" "$work/$seed/app.log"
    else
        failed=1
        echo "FAILED: random use $seed. The last lines of the app:"
        tail -n 220 "$work/$seed/app.log" || true
        echo "The last lines of the service:"
        tail -n 40 "$work/$seed/service.log" || true
    fi
    runs=("${runs[@]:1}")
done
exit "$failed"
