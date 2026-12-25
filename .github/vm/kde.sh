. ./lib.sh
s a0; ./g 'cat /sys/class/drm/card*-*/status /sys/class/drm/card*-*/dpms; sudo journalctl -b --since 04:06 --no-pager | grep -iE "drm|kwin|virtio" | tail -20; date +%T; deepworkctl status; deepworkctl events | tail -3; pgrep -a deepwork'
# restart with two blocks running
./g 'deepworkctl stop On; deepworkctl start On 60; sudo systemctl reboot'; sleep 45
for i in $(seq 40); do ./g true 2>/dev/null && break; sleep 3; done; sleep 25; ./g 'uptime; systemctl is-active deepwork; deepworkctl status; deepworkctl events; pgrep -a deepwork; ls ~/.config/autostart /etc/xdg/autostart | grep -i deepw'; s b1
u 'systemd-run --user -q --collect deepwork'; sleep 6; s b2
c 177 200; sleep 2; s b3
