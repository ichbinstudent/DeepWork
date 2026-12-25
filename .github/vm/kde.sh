. ./lib.sh
./g 'which gwenview okular kcalc kate; deepworkctl events | tail -12'
u 'systemd-run --user -q --collect konsole'; for i in 1 2 3 4 5; do sleep 0.6; s b$i; done
./g 'deepworkctl events | tail -5; journalctl -u deepwork --no-pager | tail'
u 'systemd-run --user -q --collect kwrite'; for i in 6 7 8 9; do sleep 1; s b$i; done
./g 'deepworkctl events | tail -5; ls /usr/share/applications | grep -i kwr'
