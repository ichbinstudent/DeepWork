# the new installer on a clean Windows, and a restart with blocks on
. ./w.sh
export GH_TOKEN=$INPUT_TOKEN; rm -rf rel2; gh run download 51713315630 -R "$GITHUB_REPOSITORY" -n windows-x64 -D rel2 && cp $(find rel2 -name '*x64-setup.exe') files/setup.exe; ls -la files
r 300 <<'P'
Get-Process *setup*, deepwork* -ErrorAction SilentlyContinue | Stop-Process -Force
(New-Object Net.WebClient).DownloadFile('http://10.0.2.2:8000/files/setup.exe', 'C:\vm\setup.exe')
$p = Start-Process C:\vm\setup.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -PassThru; $null = $p.Handle; $null = $p.WaitForExit(120000); "setup: $($p.ExitCode)"
Start-Sleep 5; Get-Service DeepWork | Format-Table Name, Status, StartType
Get-Process deepwork* | Format-Table Name, Id, SessionId
$env:Path += ';C:\Program Files\DeepWork'
deepworkctl add Work --lock none example.com example.org
deepworkctl add Strict --lock strict example.net
deepworkctl list 
deepworkctl status
Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 10
P
s h1
