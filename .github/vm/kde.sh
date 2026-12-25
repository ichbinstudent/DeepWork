. ./lib.sh
s a0; k esc; sleep 5; k ctrl-a; k backspace; t test; sleep 1; k ret; sleep 5; s a1
# once more: freeze a minute, unlock slowly
./g 'deepworkctl freeze --yes 1'; sleep 12; k esc; sleep 6; t test; sleep 1; k ret; sleep 1; s b1; sleep 4; s b2; ./g 'loginctl show-session 1 -p LockedHint;date +%T'; sleep 45; k esc; sleep 6;  t test; sleep 1; k ret; sleep 5; s b3;  ./g 'loginctl show-session 1 -p LockedHint; date +%T; sudo journalctl --since -3min --no-pager | grep -E "worker|Worker|deepwork-daemon"'
