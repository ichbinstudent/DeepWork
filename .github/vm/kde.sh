. ./lib.sh
./g 'pkill kwrite; cat > n.sh' <<'X'
n() { gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications --method org.freedesktop.Notifications.Notify DeepWork $1 "" "$2" body "[]" "{'desktop-entry': <'io.github.ichbinstudent.DeepWork'>}" -- -1 | grep -oE "[0-9]+" | tail -1; }
i=$(n 0 first); sleep 9; n $i second; sleep 1.5
X
u 'bash n.sh'; s n1
u '. ./n.sh; gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications --method org.freedesktop.Notifications.CloseNotification $i; n 0 third; sleep 1.5'; s n2
# mini timer
c 982 769 right; sleep 1; s m1
