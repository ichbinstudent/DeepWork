. ./w.sh
r 200 <<'P'
$ctl = 'C:\Program Files\DeepWork\deepworkctl.exe'; $un = 'C:\Program Files\DeepWork\unins000.exe'
"$(Get-Date) service: $((Get-Service DeepWork).Status) $((Get-Service DeepWork).StartType)"
$l = "C:\vm\un-last.log"; $p = Start-Process $un -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES',"/LOG=$l" -PassThru; $null = $p.Handle; $null = $p.WaitForExit(90000); Start-Sleep 5
"exit $($p.ExitCode), installed: $(Test-Path $ctl), service: $((Get-Service DeepWork -ErrorAction SilentlyContinue).Status)"; Get-Content $l | Select-String 'locked|cleanup|sc.exe|fail|error' | Select-Object -Last 12 | % { $_.Line.Substring(26) }
"left: $(Get-ChildItem 'C:\Program Files\DeepWork' -ErrorAction SilentlyContinue | Measure-Object | % Count) files, $(Get-Process deepwork* -ErrorAction SilentlyContinue | Measure-Object | % Count) processes"; "hosts: $(Get-Content C:\Windows\System32\drivers\etc\hosts | Select-String 'example|w3|DeepWork' | Measure-Object | % Count)"
"rules: $((Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig' -ErrorAction SilentlyContinue | Measure-Object).Count)"; Get-ChildItem 'C:\ProgramData\Microsoft\Windows\Start Menu' -Recurse -Filter '*DeepWork*' | % FullName; (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment').Path; Resolve-DnsName example.com -Type A | % IPAddress
P
s u1
