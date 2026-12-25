. ./lib.sh
k esc; sleep 1; c 982 769 right; sleep 1.5; c 1055 648; sleep 3; s m2
c 1147 40; sleep 2; s m3
u 'cat ~/.config/deepwork/*.json; busctl --user tree org.freedesktop.portal.Desktop | tail -3; busctl --user introspect org.freedesktop.portal.Desktop /org/freedesktop/portal/desktop | grep -E "interface" | grep -iE "GlobalSh|Background|Notif"'
./g 'date +%T; deepworkctl freeze --yes 1; date +%T'; sleep 3; s f1; sleep 10; k esc; sleep 1; t test; k ret; sleep 4; s f2; ./g 'date +%T; loginctl list-sessions; loginctl show-session $(loginctl list-sessions --no-legend | head -1 | awk "{print \$1}") -p LockedHint'; sleep 48; s f3; ./g 'date +%T; deepworkctl events | tail -4'; k esc; sleep 1; t test; k ret; sleep 4; s f4
