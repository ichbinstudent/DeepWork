. ./w.sh
k shift; sleep 4; s a1; k esc; sleep 3; s a2
export GH_TOKEN=$INPUT_TOKEN; rm -rf rel2; gh run download 51719942434 -R "$GITHUB_REPOSITORY" -n windows-x64 -D rel2 && cp $(find rel2 -name '*x64-setup.exe') files/setup.exe
r 200 <<'P'
(New-Object Net.WebClient).DownloadFile('http://10.0.2.2:8000/files/setup.exe', 'C:\vm\setup.exe')
$p = Start-Process C:\vm\setup.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -PassThru; $null = $p.Handle; $null = $p.WaitForExit(120000); "setup: $($p.ExitCode)"; Start-Sleep 6
Get-Process deepwork* | Format-Table Name, Id, SessionId, StartTime
"killing the service: its helper has to go too"
$d = Get-Process deepwork-daemon | ? SessionId -eq 0; $g = Get-Process deepwork-daemon | ? SessionId -ne 0; "service $($d.Id) helper $($g.Id)"
Start-Process taskkill -ArgumentList "/F /PID $($d.Id)" -Wait -WindowStyle Hidden; Start-Sleep 1; "old helper gone: $(-not (Get-Process -Id $g.Id -ErrorAction SilentlyContinue))"
Start-Sleep 8; Get-Process deepwork* | Format-Table Name, Id, SessionId, StartTime
Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 4
P
r 40 <<'P'
Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe"; Start-Sleep 6
P
s b1
