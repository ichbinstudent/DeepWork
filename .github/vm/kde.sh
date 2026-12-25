. ./lib.sh
s a0; pgrep -af 'qemu-system-x86_64 -name kde' | cut -c1-120; ./g 'uptime; systemctl is-active deepwork; deepworkctl status; deepworkctl events; pgrep -a deepwork' 2>&1; sudo tail -c 1500 serial.log
