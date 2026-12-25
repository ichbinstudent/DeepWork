# restart with blocks on
. ./w.sh
r 60 <<'P'
$env:Path += ';C:\Program Files\DeepWork'
Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe"; Start-Sleep 8
deepworkctl start Work 60; deepworkctl start Strict 90 --yes
Start-Sleep 3; deepworkctl status; Get-Content C:\Windows\System32\drivers\etc\hosts -Tail 12
Get-Date; (Get-CimInstance Win32_OperatingSystem).LastBootUpTime
schtasks /query /tn DeepWork 2>&1; Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run, HKLM:\Software\Microsoft\Windows\CurrentVersion\Run | Out-String
P
s i1; c 1062 776; sleep 2; s i2; k esc
r 20 <<'P'
shutdown /r /t 3; "restarting"
P
sleep 20; python3 host.py wait 300; sleep 25; s i3
r 60 <<'P'
$env:Path += ';C:\Program Files\DeepWork'
deepworkctl status; Get-Date; (Get-CimInstance Win32_OperatingSystem).LastBootUpTime; Get-Content C:\Windows\System32\drivers\etc\hosts -Tail 12
Get-Process deepwork* | Format-Table Name, Id, SessionId, StartTime; Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 10
@(Get-ChildItem HKLM:\SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig -ErrorAction SilentlyContinue).Count
foreach ($n in 'example.com','example.net','www.wikipedia.org') { "$n " + ((Resolve-DnsName $n -Type A -ErrorAction SilentlyContinue).IPAddress -join ' ') }
P
