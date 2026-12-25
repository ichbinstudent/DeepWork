. ./lib.sh
./g 'cat > h.sh; bash h.sh' <<'X'
date +%T; sudo -n true && echo "sudo is back"; sudo tail -2 /etc/sudoers; sudo journalctl -u deepwork-hardcore-release --since 04:25 --no-pager | tail -4
sudo dnf -y remove deepwork 2>&1 | tail -22; sudo deepwork-daemon --cleanup; echo "cleanup: $?"
sudo systemctl start deepwork; sleep 3; deepworkctl status; deepworkctl events | tail -5; sudo journalctl -u deepwork --since 04:34 --no-pager | tail -6
X
