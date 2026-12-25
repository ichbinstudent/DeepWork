. ./lib.sh
./g 'sudo dnf -y install ./new.rpm 2>&1 | tail -1; systemctl is-active deepwork'
./g 'cat > h.sh; bash h.sh' <<'X'
(Xvfb :5 -screen 0 800x600x24 & sleep 1; DISPLAY=:5 openbox & sleep 1; DISPLAY=:5 xterm -T "my secret page" -e sleep 900 & DISPLAY=:5 xterm -T "other" -e sleep 900 & wait) >/dev/null 2>&1 &
sleep 14; deepworkctl import t.json; deepworkctl stop Titles; pgrep -a xterm; deepworkctl start Titles 5; sleep 4; echo "after start:"; pgrep -a xterm; deepworkctl events | tail -2
DISPLAY=:5 xterm -T "again a Secret" -e sleep 900 >/dev/null 2>&1 & sleep 4; echo "opened again:"; pgrep -a xterm; deepworkctl events | tail -1
top -b -n 2 -d 10 -p $(pgrep -d, -x deepwork-daemon) | grep deepwork
pkill xterm; pkill openbox; pkill Xvfb; sleep 1; sudo systemctl stop deepwork
X
