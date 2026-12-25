. ./lib.sh
./g 'sudo journalctl --since 02:55 --no-pager | grep -vE "sshd|sudo\[|systemd\[1\]: (Start|Stop)|audit" | grep -iE "lock|greet|pam|faillock|unix_chkpwd|auth|deepwork" | tail -70; faillock --user tester; sudo faillock --user tester; ps aux | grep -E "greet|kscreenlocker|chkpwd" | grep -v grep; ls /etc/pam.d | grep -i kde; cat /etc/pam.d/kde'
