. ./lib.sh
./g 'cat > h.sh; bash h.sh' <<'X'
date +%T; sudo -n true && echo "sudo is back"; systemctl is-active deepwork; systemctl list-timers --all --no-pager | grep -i deepw; sudo tail -2 /etc/sudoers; sudo journalctl -u deepwork-hardcore-release --since -20min --no-pager | tail -6
sudo systemctl start deepwork; sleep 3; deepworkctl status; deepworkctl events | tail -3;  systemctl list-timers --all --no-pager | grep -i deepw
sudo ls /etc/sudoers.d /etc/polkit-1/rules.d; pkexec --disable-internal-agent true; echo "pkexec $?"
echo "== remove"; deepworkctl stop Work; sleep 31; deepworkctl stop Work; sudo dnf -y remove deepwork 2>&1 | tail -3; systemctl is-active deepwork; pgrep -a deepwork; sudo find / -xdev \( -iname '*deepwork*' -o -path '*DeepWork*' \) -not -path '/proc/*' -not -path '/home/*' 2>/dev/null | head; sudo nft list tables; grep -c example /etc/hosts; ls -la ~/.config | grep -i deepw; ls /etc/firefox/policies /etc/opt/chrome/policies/managed 2>&1
X
s h2
