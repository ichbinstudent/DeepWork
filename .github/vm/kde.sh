. ./lib.sh
export GH_TOKEN=$INPUT_TOKEN; rm -rf rel2; gh run download 51718516621 -R "$GITHUB_REPOSITORY" -n linux-x86_64 -D rel2; ls rel2 | head
cat $(find rel2 -name '*.rpm' | grep -v debug | head -1) | ./g 'cat > new.rpm; sudo dnf -y reinstall ./new.rpm 2>&1 | tail -4 || true; sudo dnf -y install ./new.rpm 2>&1 | tail -3; rpm -q deepwork; systemctl is-active deepwork; pkill -x deepwork; sleep 1; true'
s a0; k esc; sleep 5; k ctrl-a; k backspace; t test; sleep 1; k ret; sleep 5
u 'systemd-run --user -q --collect deepwork'; sleep 6; s a1
./g 'deepworkctl events | tail -3; deepworkctl status; deepworkctl add News --lock none example.org app:kwrite; deepworkctl start News 3'; sleep 4; s a2
u 'systemd-run --user -q --collect kwrite'; sleep 4; s a3; sleep 8; u 'systemd-run --user -q --collect kwrite'; sleep 3; s a4
# a freeze: warning, then the end
./g 'deepworkctl freeze --yes 1'; sleep 12; k esc; sleep 6; t test; sleep 1; k ret; sleep 45; k esc; sleep 6; t test; sleep 1; k ret; sleep 5; s b1; ./g 'loginctl show-session 1 -p LockedHint; deepworkctl events | tail -5'
sleep 60; s b2
# suspend: News2 ends meanwhile, Work2 goes on, Later2 starts meanwhile
./g 'deepworkctl add End --lock none example.com; deepworkctl add Later --lock none w3.org; deepworkctl add On --lock none example.net; deepworkctl start End 2; deepworkctl start On 60; deepworkctl start Later --at $(date -d "+2 min" +%H:%M) 30; deepworkctl status; cat /sys/power/mem_sleep; date +%T; sudo systemd-run --on-active=4 systemctl suspend'
sleep 20; python3 host.py qmp '{"execute":"query-status"}'; sleep 130; python3 host.py qmp '{"execute":"system_wakeup"}'; date +%T; sleep 6; s c1; ./g 'date +%T; deepworkctl status; deepworkctl events | tail -5; grep -E "example.com|w3.org|example.net" /etc/hosts | head -6; sudo journalctl -u deepwork --since -5min --no-pager | tail -5; sudo journalctl -k --since -5min --no-pager | grep -i "suspend" | tail -3'
k esc; sleep 5; k ctrl-a; k backspace; t test; sleep 1; k ret; sleep 5; s c2
