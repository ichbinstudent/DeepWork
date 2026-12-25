. ./lib.sh
./g 'cat > h.sh; bash h.sh' <<'X'
r() { sudo -n true 2>/dev/null && echo "sudo: yes" || echo "sudo: no"; }
date +%T; r; echo '{"format_version":1,"blocks":[{"config":{"name":"Hard","websites":["example.org"],"lock":"hardcore"}}]}' | deepworkctl import -; deepworkctl start Hard 2 --yes; sleep 65; date +%T; deepworkctl status; r; sudo -n true; pkexec --disable-internal-agent true; echo "pkexec $?"; su -c true </dev/null; deepworkctl stop Hard
sleep 65; date +%T; deepworkctl status; r; systemctl list-timers --all --no-pager | grep -i deepw
echo "== again, with the service stopped before the end"
sudo systemd-run -q --on-active=80 sh -c 'systemctl stop deepwork; systemctl is-active deepwork >/run/dw-stopped; systemctl kill -s KILL deepwork; true'
deepworkctl start Hard 3 --yes; sleep 90; date +%T; r; cat /run/dw-stopped; systemctl is-active deepwork
X
s h1
./g 'cat > h.sh; bash h.sh' <<'X'
for i in $(seq 24); do sudo -n true 2>/dev/null && break; sleep 10; done; date +%T; sudo -n true && echo "sudo is back"; systemctl is-active deepwork; systemctl list-timers --all --no-pager | grep -i deepw; sudo ls /etc/sudoers.d /etc/polkit-1/rules.d | head -20; sudo tail -2 /etc/sudoers; sudo getent shadow root | cut -c1-10
sudo systemctl start deepwork; sleep 3; deepworkctl status; deepworkctl events | tail -3; sudo journalctl -u deepwork -u deepwork-hardcore-release --since -8min --no-pager | tail -12
X
s h2
