. ./w.sh
r 90 <<'P'
$ctl = 'C:\Program Files\DeepWork\deepworkctl.exe'
& $ctl import C:\vm\b.json; & $ctl start Boot 120 --yes; & $ctl add Short --lock none example.edu; & $ctl add Later --lock none w3.org
Start-Sleep 2; & $ctl status
P
sleep 62; r 30 <<'P'
& 'C:\Program Files\DeepWork\deepworkctl.exe' unlock Boot 2>&1; & 'C:\Program Files\DeepWork\deepworkctl.exe' stop Boot 2>&1
P
echo "== Fast Startup"
r 20 <<'P'
shutdown /s /hybrid /t 3
P
on; sleep 20; st
echo "== real restart"
r 20 <<'P'
shutdown /r /t 3
P
sleep 20; python3 host.py wait 300; sleep 20; st; s j2
echo "== hibernate: Short ends meanwhile, Later starts meanwhile"
r 30 <<'P'
$ctl = 'C:\Program Files\DeepWork\deepworkctl.exe'
& $ctl start Short 2; & $ctl start Later --at (Get-Date).AddMinutes(2).ToString('HH:mm') 30; & $ctl status
Start-Process -FilePath "$env:ProgramFiles\DeepWork\deepwork.exe"
Start-Process cmd -ArgumentList '/c timeout 6 & shutdown /h' -WindowStyle Hidden; "sleeping $((Get-Date).ToString('HH:mm:ss'))"
P
for i in $(seq 90); do sudo kill -0 $(pgrep -f 'qemu-system-x86_64 -name win' | head -1) 2>/dev/null || break; sleep 1; done; echo "[off after $i s]"; sleep 125; date +%T; bash win-start.sh; for i in 1 2 3 4 5 6; do sleep 4; s k$i; done; python3 host.py wait 200; st; s k7
r 30 <<'P'
& 'C:\Program Files\DeepWork\deepworkctl.exe' events | Select-Object -Last 8; Get-Process deepwork* | Format-Table Name, SessionId, StartTime
Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 6; Get-Content C:\Windows\System32\drivers\etc\hosts | Select-String 'edu|w3' | Select-Object -First 6
P
