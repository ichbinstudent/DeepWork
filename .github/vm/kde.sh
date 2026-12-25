. ./lib.sh
./g 'deepworkctl help | head -60; ls ~/.config/autostart /etc/xdg/autostart | grep -i deep'
./g 'deepworkctl add Work example.com --app kcalc --app konsole --lock none; deepworkctl add --help; which kcalc konsole kwrite dolphin'
u 'systemd-run --user -q --collect konsole; sleep 4'; s a1
./g 'deepworkctl start Work 60; sleep 4'; s a2; ./g 'sleep 4; pgrep -a konsole; getent hosts example.com; deepworkctl status'
u 'systemd-run --user -q --collect konsole; sleep 2'; s a3
c 982 769 right; sleep 2; s a4; k esc
