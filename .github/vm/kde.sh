# sign in, install the package
ls -R /vm/release | grep -E "rpm|deb|setup" | head
RPM=$(find /vm/release -name '*.rpm' ! -name '*debug*' | head -1)
scp -q -i key -P 2222 -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null $RPM tester@127.0.0.1:deepwork.rpm
./g 'ls -la /etc/systemd/system/display-manager.service /etc/plasmalogin* /usr/lib/plasmalogin* 2>&1 | head -20
sudo dnf -y -q install ./deepwork.rpm 2>&1 | tail -15; systemctl is-active deepwork; id; cat /etc/deepwork/config.json
sudo mkdir -p /etc/plasmalogin.conf.d; printf "[Autologin]\nUser=tester\nSession=plasma\n" | sudo tee /etc/plasmalogin.conf.d/auto.conf; sudo systemctl set-default graphical.target; sudo reboot'
sleep 25; for i in $(seq 40); do ./g true && break; sleep 2; done; sleep 25
python3 host.py shot login
./g 'loginctl list-sessions; ps aux | grep -E "kwin|plasmashell|deepwork" | grep -v grep | cut -c1-150; systemctl status deepwork --no-pager | tail -12; systemctl is-active firewalld; id; deepworkctl status'
