# install Plasma
bash /vm/kde-start.sh
for i in $(seq 60); do ./g true && break; sleep 3; done
./g 'cat /etc/fedora-release; sudo dnf -y -q group install kde-desktop 2>&1 | tail -3; sudo dnf -y -q install konsole firefox plasma-login-manager python3-dbus 2>&1 | tail -3; systemctl list-unit-files | grep -iE "sddm|login-manager|display-manager"; ls /usr/share/wayland-sessions /usr/share/xsessions; rpm -q plasma-desktop kwin gtk4 libadwaita'
python3 host.py shot installed
