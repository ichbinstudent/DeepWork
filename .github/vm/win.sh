. ./w.sh
export GH_TOKEN=$INPUT_TOKEN; rm -rf rel2; gh run download 51726751889 -R "$GITHUB_REPOSITORY" -n windows-x64 -D rel2 && cp $(find rel2 -name '*x64-setup.exe') files/setup.exe
r 420 <<'P'
$ctl = 'C:\Program Files\DeepWork\deepworkctl.exe'; $un = 'C:\Program Files\DeepWork\unins000.exe'
function U($t) { "== $t"; $l = "C:\vm\un-$([guid]::NewGuid()).log"; $p = Start-Process $un -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES',"/LOG=$l" -PassThru; $null = $p.Handle; $null = $p.WaitForExit(90000); Start-Sleep 4; "exit $($p.ExitCode), installed: $(Test-Path $ctl), service: $((Get-Service DeepWork -ErrorAction SilentlyContinue).Status)"; Get-Content $l -ErrorAction SilentlyContinue | Select-String 'locked|cleanup|sc.exe start' | Select-Object -Last 5 | % { $_.Line.Substring(26) } }
(New-Object Net.WebClient).DownloadFile('http://10.0.2.2:8000/files/setup.exe', 'C:\vm\setup.exe')
$p = Start-Process C:\vm\setup.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -PassThru; $null = $p.Handle; $null = $p.WaitForExit(120000); "setup: $($p.ExitCode)"; Start-Sleep 5
& $ctl add Lock --lock random example.org; & $ctl start Lock 3; & $ctl status; $end = (Get-Date).AddSeconds(190)
sc.exe stop DeepWork | Out-Null; Start-Sleep 3; U 'stopped, locked'
sc.exe config DeepWork start= disabled | Out-Null; sc.exe stop DeepWork | Out-Null; Start-Sleep 3; U "can't start, locked"
while ((Get-Date) -lt $end) { Start-Sleep 2 }
sc.exe stop DeepWork | Out-Null; Start-Sleep 3; U "can't start, not locked"
"left: $(Get-ChildItem 'C:\Program Files\DeepWork' -ErrorAction SilentlyContinue | Measure-Object | % Count) files, $(Get-Process deepwork* -ErrorAction SilentlyContinue | Measure-Object | % Count) processes"; Get-Content C:\Windows\System32\drivers\etc\hosts | Select-String 'example|w3' | Measure-Object | % Count
(Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig' -ErrorAction SilentlyContinue | Measure-Object).Count
P
s u1
