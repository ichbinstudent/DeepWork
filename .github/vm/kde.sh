. ./lib.sh
k esc; sleep 1; t test; k ret; sleep 3; s a0
u 'kwriteconfig6 --file kscreenlockerrc --group Daemon --key Autolock false; kwriteconfig6 --file powerdevilrc --group AC --group Display --key TurnOffDisplayWhenIdle false; kwriteconfig6 --file powerdevilrc --group AC --group Display --key DimDisplayWhenIdle false; systemctl --user restart plasma-powerdevil; dbus-send --session --dest=org.freedesktop.ScreenSaver /ScreenSaver org.kde.screensaver.configure'
./g 'deepworkctl stop Work; sleep 31; deepworkctl stop Work'
u 'systemd-run --user -q --collect konsole; sleep 4'; s a1
./g 'deepworkctl start Work 60; sleep 4'; s a2; ./g 'sleep 4; pgrep -a konsole; getent hosts example.com; deepworkctl status'
u 'systemd-run --user -q --collect konsole; sleep 2'; s a3
c 982 769 right; sleep 2; s a4; k esc
