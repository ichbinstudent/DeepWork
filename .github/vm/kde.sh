. ./lib.sh
export GH_TOKEN=$INPUT_TOKEN; rm -rf rel2; gh run download 51726751889 -R "$GITHUB_REPOSITORY" -n linux-x86_64 -D rel2
cat $(find rel2 -name '*.rpm' | grep -v debug | head -1) | ./g 'cat > new.rpm; sudo dnf -y install ./new.rpm 2>&1 | tail -2; systemctl is-active deepwork'
u 'systemd-run --user -q --collect deepwork'; sleep 6; s a1
./g 'cat > h.sh; bash h.sh' <<'X'
deepworkctl status | tail -3; deepworkctl add Lock2 --lock random example.org; deepworkctl start Lock2 2; sudo systemctl stop deepwork
echo "== locked"; sudo dnf -y remove deepwork 2>&1 | grep -E "DeepWork|failed|Complete"; systemctl is-active deepwork; sleep 122
sudo systemctl stop deepwork; echo "== not locked"; sudo dnf -y remove deepwork 2>&1 | grep -E "DeepWork|failed|Complete"
sudo find / -xdev -iname '*deepwork*' -not -path '/proc/*' -not -path '/home/*' 2>/dev/null; sudo nft list tables; grep -c example /etc/hosts; sudo cat /etc/firefox/policies/policies.json; systemctl --no-pager list-units --all | grep -i deepw; sudo tail -1 /etc/sudoers; pgrep -a deepwork
X
