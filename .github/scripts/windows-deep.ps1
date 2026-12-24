# Temporary: how fast do running browsers follow policy changes?
param([string]$Setup)
$ErrorActionPreference = 'Continue'
$shots = Join-Path $env:RUNNER_TEMP 'deep'; New-Item -ItemType Directory -Force $shots | Out-Null
$dir = "$env:ProgramFiles\DeepWork"; $ctl = "$dir\deepworkctl.exe"
$env:NODE_NO_WARNINGS = '1'; $probe = Join-Path $PSScriptRoot 'deep-probe.mjs'
function Section([string]$t) { Write-Host "`n======== $t  [$(Get-Date -Format HH:mm:ss)]" }
function Ctl { $o = & $ctl @args 2>&1 | Out-String; Write-Host "> $args  (exit $LASTEXITCODE)`n$($o.TrimEnd())" }
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Threading;
public static class G {
  [DllImport("userenv.dll", SetLastError=true)] public static extern bool RefreshPolicyEx(bool machine, uint opts);
  [DllImport("userenv.dll", SetLastError=true)] public static extern bool RegisterGPNotification(IntPtr e, bool machine);
  public static AutoResetEvent Watch(bool machine) { var e = new AutoResetEvent(false); Console.WriteLine("register " + machine + ": " + RegisterGPNotification(e.SafeWaitHandle.DangerousGetHandle(), machine)); return e; }
  public static string Refresh(uint o) { var s = System.Diagnostics.Stopwatch.StartNew(); bool r = RefreshPolicyEx(true, o); return "RefreshPolicyEx(" + o + "): " + r + " error " + Marshal.GetLastWin32Error() + " in " + s.ElapsedMilliseconds + " ms"; }
}
'@
Section 'names in the policy libraries'
foreach ($f in 'gpapi.dll', 'gpsvc.dll', 'userenv.dll') {
    $t = [Text.Encoding]::Unicode.GetString([IO.File]::ReadAllBytes("$env:SystemRoot\System32\$f")); $t2 = [Text.Encoding]::Unicode.GetString(([IO.File]::ReadAllBytes("$env:SystemRoot\System32\$f") | Select-Object -Skip 1))
    foreach ($x in $t, $t2) { [regex]::Matches($x, '[\x20-\x7e]{6,120}') | ForEach-Object Value | Where-Object { $_ -match 'Global|has been applied|policy.*(event|applied|mutex)' } | Select-Object -Unique | ForEach-Object { "$f : $_" } }
}
Get-Service gpsvc | Format-Table Name, Status, StartType | Out-String | Write-Host

Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 4
$ports = @(); $port = 9400
foreach ($b in @("$env:ProgramFiles\Google\Chrome\Application\chrome.exe", "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe")) {
    if (-not (Test-Path $b)) { continue }
    $port++; $ports += $port
    Start-Process $b -ArgumentList "--remote-debugging-port=$port", "--user-data-dir=$env:RUNNER_TEMP\prof-$port", '--no-first-run', '--no-default-browser-check', '--do-not-de-elevate', 'about:blank'
}
Start-Sleep 10
$ev = [G]::Watch($true); $evu = [G]::Watch($false)
Ctl add Web --lock none example.com; Ctl export "$shots\e.json"
$j = Get-Content "$shots\e.json" -Raw | ConvertFrom-Json; $j.blocks[0].config.name = 'Only'; $j.blocks[0].config.website_mode = 'allow'; $j.blocks[0].config.websites = @('example.org'); $j.blocks[0].id = 'onlyonlyonly'
$j | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 "$shots\only.json"; Ctl import --mode merge "$shots\only.json"
node $probe 5 'https://example.com/' @ports
$ev.WaitOne(0) | Out-Null
Section 'a block starts while the browsers run'; Ctl start Web 30; $s = [Diagnostics.Stopwatch]::StartNew(); $w = Start-ThreadJob { param($e, $s) "  notified: $($e.WaitOne(90000)) after $($s.ElapsedMilliseconds) ms" } -ArgumentList $ev, $s
node $probe 90 'https://example.com/' @ports; Receive-Job $w -Wait
Section 'it ends'; Ctl stop Web; Start-Sleep 31; Ctl stop Web; $s = [Diagnostics.Stopwatch]::StartNew(); $w = Start-ThreadJob { param($e, $s) "  notified: $($e.WaitOne(90000)) after $($s.ElapsedMilliseconds) ms" } -ArgumentList $ev, $s
node $probe 90 'https://example.com/' @ports; Receive-Job $w -Wait
Section 'a block that allows only some websites'; Ctl start Only 30; $s = [Diagnostics.Stopwatch]::StartNew(); $w = Start-ThreadJob { param($e, $s) "  notified: $($e.WaitOne(90000)) after $($s.ElapsedMilliseconds) ms" } -ArgumentList $ev, $s
node $probe 90 'https://example.net/' @ports; Receive-Job $w -Wait
Section 'refresh from here'; foreach ($o in 1, 0) { [G]::Refresh($o); $s = [Diagnostics.Stopwatch]::StartNew(); "  notified: $($ev.WaitOne(60000)) after $($s.ElapsedMilliseconds) ms" }
node $probe 20 'https://example.net/' @ports
Section 'gpupdate'; $s = [Diagnostics.Stopwatch]::StartNew(); gpupdate /target:computer /force; "  took $($s.ElapsedMilliseconds) ms; notified: $($ev.WaitOne(30000)) after $($s.ElapsedMilliseconds) ms"
node $probe 20 'https://example.net/' @ports
Section 'policy service log'
Get-WinEvent -LogName 'Microsoft-Windows-GroupPolicy/Operational' -MaxEvents 60 -ErrorAction SilentlyContinue | Sort-Object TimeCreated | ForEach-Object { "$($_.TimeCreated.ToString('HH:mm:ss.fff')) $($_.Id) $(($_.Message -split "`r?`n")[0])" }
reg query HKLM\Software\Policies\Google\Chrome /s
exit 0
