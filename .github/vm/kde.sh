. ./lib.sh
export GH_TOKEN=$INPUT_TOKEN; rm -rf rel2; gh run download 51728949189 -R "$GITHUB_REPOSITORY" -n linux-x86_64 -D rel2
cat $(find rel2 -name '*.rpm' | grep -v debug | head -1) | ./g 'cat > new.rpm; sudo dnf -y install ./new.rpm xorg-x11-server-Xvfb openbox xterm 2>&1 | tail -2; systemctl is-active deepwork'
./g 'cat > h.sh; bash h.sh' <<'X'
caps() { deepworkctl status --json | python3 -c 'import json,sys; c=json.load(sys.stdin)["capabilities"]; print("titles", c["window_titles"], "active window", c["foreground_metering"], "idle", c["idle_detection"])'; }
sudo ss -xlp | grep X11-unix; ps -eo pid,comm | grep -i -E "xwayland|kwin"; caps; sleep 12; echo "Wayland, service started later:"; caps
echo '{"format_version":1,"blocks":[{"config":{"name":"Titles","websites":[],"window_titles":["*secret*"]}}]}' > t.json; deepworkctl import t.json
(Xvfb :5 -screen 0 800x600x24 & sleep 1; DISPLAY=:5 openbox & sleep 1; DISPLAY=:5 xterm -T "my secret page" & DISPLAY=:5 xterm -T "other" & wait) >/dev/null 2>&1 &
sleep 14; echo "X11 session started after the service:"; caps; deepworkctl import t.json; pgrep -a xterm; deepworkctl start Titles 5; sleep 4; echo "after start:"; pgrep -a xterm; deepworkctl events | tail -2
top -b -n 2 -d 10 -p $(pgrep -d, -x deepwork-daemon) | tail -1
pkill xterm; pkill openbox; pkill Xvfb; sleep 32; echo "X11 session over:"; caps; deepworkctl stop Titles
sudo systemctl reboot
X
sleep 40; for i in $(seq 40); do ./g true 2>/dev/null && break; sleep 3; done; sleep 30
./g 'deepworkctl status --json | python3 -c "import json,sys; c=json.load(sys.stdin)[\"capabilities\"]; print(\"after a restart: titles\", c[\"window_titles\"], \"active window\", c[\"foreground_metering\"])"; pgrep -a Xwayland; sudo systemctl stop deepwork; sleep 1; sudo dnf -y remove deepwork 2>&1 | grep -E "DeepWork|failed|Complete"; sudo find / -xdev -iname "*deepwork*" -not -path "/proc/*" -not -path "/home/*" 2>/dev/null; pgrep -a deepwork'
