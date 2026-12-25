. ./lib.sh
wheel() { for i in $(seq $1); do python3 host.py qmp '{"execute":"input-send-event","arguments":{"events":[{"type":"btn","data":{"button":"wheel-down","down":true}}]}}' '{"execute":"input-send-event","arguments":{"events":[{"type":"btn","data":{"button":"wheel-down","down":false}}]}}' >/dev/null; done; }
k esc; sleep 1; c 560 60 move; c 560 600 move; wheel 25; sleep 2; s a1
