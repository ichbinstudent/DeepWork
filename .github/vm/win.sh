# install Windows
nohup python3 /vm/host.py serve > /vm/serve.log 2>&1 &
bash /vm/win-start.sh std
for i in $(seq 25); do python3 host.py key ret; sleep 0.4; done
for i in 1 2 3; do sleep 30; python3 host.py shot boot$i; done
for i in $(seq 4 28); do [ -f seen ] && break; sleep 60; python3 host.py shot install$i; done
python3 host.py wait 600
echo 'systeminfo | select -first 6; whoami /groups | findstr Label; Get-PSDrive C | select Used, Free; powercfg /a' | python3 host.py run 120
python3 host.py shot desktop
