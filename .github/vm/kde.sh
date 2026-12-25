. ./lib.sh
python3 host.py qmp '{"execute":"quit"}'; sleep 4; sed -i 's/-device virtio-vga,xres=1280,yres=800/-device VGA,vgamem_mb=32,xres=1280,yres=800/' kde-start.sh; bash kde-start.sh
for i in $(seq 60); do ./g true 2>/dev/null && break; sleep 3; done; sleep 30; ./g 'uptime; systemctl is-active deepwork; deepworkctl status; deepworkctl events; pgrep -a deepwork; ls ~/.config/autostart /etc/xdg/autostart | grep -i deepw'; s b1
u 'systemd-run --user -q --collect deepwork'; sleep 6; s b2; c 177 200; sleep 2; s b3
./g 'deepworkctl start End 2; date +%T; sudo systemd-run --on-active=4 systemctl suspend'
sleep 20; python3 host.py qmp '{"execute":"query-status"}'; sleep 110; python3 host.py qmp '{"execute":"system_wakeup"}'; date +%T; sleep 6; s c1; k esc; sleep 5; k ctrl-a; k backspace; t test; sleep 1; k ret; sleep 5; s c2; ./g 'date +%T; deepworkctl events | tail -4'
