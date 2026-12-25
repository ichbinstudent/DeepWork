# update while blocks run, then sleep
. ./w.sh
export GH_TOKEN=$INPUT_TOKEN; rm -rf rel2; gh run download 51718516621 -R "$GITHUB_REPOSITORY" -n windows-x64 -D rel2 && cp $(find rel2 -name '*x64-setup.exe') files/setup.exe
r 200 <<'P'
Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe"; Start-Sleep 5
(New-Object Net.WebClient).DownloadFile('http://10.0.2.2:8000/files/setup.exe', 'C:\vm\setup.exe')
$p = Start-Process C:\vm\setup.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -PassThru; $null = $p.Handle; $null = $p.WaitForExit(120000); "setup: $($p.ExitCode)"; Start-Sleep 6
Get-Process deepwork* | Format-Table Name, Id, SessionId, StartTime
P
st; s m1
echo "== sleep"
r 30 <<'P'
$ctl = 'C:\Program Files\DeepWork\deepworkctl.exe'
powercfg /h off
& $ctl start Short 2
Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe"; Start-Sleep 3
Start-Process powershell -ArgumentList '-NoProfile -Command "Start-Sleep 5; Add-Type -AssemblyName System.Windows.Forms; [Windows.Forms.Application]::SetSuspendState(0, $true, $false)"' -WindowStyle Hidden; "sleeping $((Get-Date).ToString('HH:mm:ss'))"
P
sleep 20; python3 host.py qmp '{"execute":"query-status"}'; sleep 140; python3 host.py qmp '{"execute":"query-status"}' '{"execute":"system_wakeup"}'; date +%T; for i in 1 2 3 4; do sleep 2; s n$i; done; python3 host.py wait 60; st; sleep 5; s n5
r 30 <<'P'
& 'C:\Program Files\DeepWork\deepworkctl.exe' events | Select-Object -Last 6; Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 8
Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-Power-Troubleshooter'} -MaxEvents 1 -ErrorAction SilentlyContinue | % Message | Select-Object -First 4
P
