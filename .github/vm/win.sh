# Until restart: shut down with Fast Startup, then a real restart; hibernate
cat >> w.sh <<'L'
on() { for i in $(seq 90); do sudo kill -0 $(sudo cat pid) 2>/dev/null || break; sleep 1; done; echo "[off after $i s]"; sleep 2; bash /vm/win-start.sh; python3 host.py wait 300; }
st() { r 60 <<'P'
& 'C:\Program Files\DeepWork\deepworkctl.exe' status; "now $((Get-Date).ToString('HH:mm:ss')) boot $((Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString('HH:mm:ss'))"
Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-Kernel-Boot'; Id=27} -MaxEvents 1 | % { "$($_.TimeCreated.ToString('HH:mm:ss')) $($_.Message)" }
P
}
L
. ./w.sh
r 90 <<'P'
powercfg /a | Out-String
$ctl = 'C:\Program Files\DeepWork\deepworkctl.exe'
$j = '{"format_version":1,"blocks":[{"config":{"name":"Boot","websites":["example.edu"],"lock":"restart"}}]}'
[IO.File]::WriteAllText('C:\vm\b.json', $j); & $ctl import --help; & $ctl import C:\vm\b.json --merge; & $ctl start Boot 120 --yes; Start-Sleep 2; & $ctl status
P
sleep 65; echo "== Fast Startup"
r 20 <<'P'
shutdown /s /hybrid /t 3
P
on; sleep 20; st; s j1
echo "== real restart"
r 20 <<'P'
shutdown /r /t 3
P
sleep 20; python3 host.py wait 300; sleep 20; st
