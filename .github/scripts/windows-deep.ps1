# Temporary: policy notifications, HTTP/3 and freezing.
param([string]$Setup)
$ErrorActionPreference = 'Continue'
$shots = Join-Path $env:RUNNER_TEMP 'deep'; New-Item -ItemType Directory -Force $shots | Out-Null
$dir = "$env:ProgramFiles\DeepWork"; $ctl = "$dir\deepworkctl.exe"
$env:NODE_NO_WARNINGS = '1'; $probe = Join-Path $PSScriptRoot 'deep-probe.mjs'
function Section([string]$t) { Write-Host "`n======== $t  [$(Get-Date -Format HH:mm:ss)]" }
function Ctl { $o = & $ctl @args 2>&1 | Out-String; Write-Host "> $args  (exit $LASTEXITCODE)`n$($o.TrimEnd())" }
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
function Shot([string]$n) { try { $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds; $i = New-Object Drawing.Bitmap $b.Width, $b.Height; $g = [Drawing.Graphics]::FromImage($i); $g.CopyFromScreen(0, 0, $i.Size); $i.Save("$shots\$n.png"); $g.Dispose(); $i.Dispose() } catch { Write-Host "no shot $n : $_" } }
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Threading;
public static class G {
  [DllImport("userenv.dll", SetLastError=true)] public static extern bool RefreshPolicyEx(bool machine, uint opts);
  [DllImport("userenv.dll", SetLastError=true)] public static extern bool RegisterGPNotification(IntPtr e, bool machine);
  [DllImport("ntdll.dll")] public static extern int NtUpdateWnfStateData(ref ulong name, IntPtr buf, int len, IntPtr type, IntPtr scope, uint match, uint check);
  [DllImport("wtsapi32.dll", SetLastError=true)] public static extern bool WTSQuerySessionInformationW(IntPtr h, uint id, int cls, out IntPtr buf, out uint len);
  [DllImport("kernel32.dll")] public static extern uint WTSGetActiveConsoleSessionId();
  public static AutoResetEvent Watch(bool machine) { var e = new AutoResetEvent(false); Console.WriteLine("register " + machine + ": " + RegisterGPNotification(e.SafeWaitHandle.DangerousGetHandle(), machine)); return e; }
  public static string Wnf(ulong n) { return "publish " + n.ToString("x16") + ": 0x" + NtUpdateWnfStateData(ref n, IntPtr.Zero, 0, IntPtr.Zero, IntPtr.Zero, 0, 0).ToString("x8"); }
  public static string Flags(uint id) { IntPtr p; uint l; if (!WTSQuerySessionInformationW(IntPtr.Zero, id, 25, out p, out l)) return "error " + Marshal.GetLastWin32Error(); return "session " + id + " bytes " + l + " level " + Marshal.ReadInt32(p) + " state " + Marshal.ReadInt32(p, 12) + " flags " + Marshal.ReadInt32(p, 16); }
}
'@
Section 'notification names'
foreach ($f in 'gpapi.dll', 'gpsvc.dll', 'userenv.dll', 'profext.dll') {
    $p = "$env:SystemRoot\System32\$f"; if (-not (Test-Path $p)) { continue }
    $b = [IO.File]::ReadAllBytes($p); $s = [Text.Encoding]::Latin1.GetString($b); $i = 0
    while (($i = $s.IndexOf([string][char]0x2A + [char]0x1E + [char]0x89 + [char]0x0D, $i)) -ge 0) { "$f : $([BitConverter]::ToUInt64($b, $i - 4).ToString('x16'))"; $i += 4 }
    "$f imports: " + (([regex]::Matches($s, '(Nt|Rtl)[A-Za-z]*Wnf[A-Za-z]*') | ForEach-Object Value | Select-Object -Unique) -join ', ')
}
$ev = [G]::Watch($true); $evu = [G]::Watch($false)
foreach ($n in 0x0D891E2AA3BC0875, 0x0D891E2AA3BC1075) { [G]::Wnf([uint64]$n); "  machine: $($ev.WaitOne(3000)), user: $($evu.WaitOne(3000))" }

Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 4
$ports = @(); $port = 9400
foreach ($b in @("$env:ProgramFiles\Google\Chrome\Application\chrome.exe", "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe")) {
    if (-not (Test-Path $b)) { continue }
    $port++; $ports += $port
    Start-Process $b -ArgumentList "--remote-debugging-port=$port", "--user-data-dir=$env:RUNNER_TEMP\prof-$port", '--no-first-run', '--no-default-browser-check', '--do-not-de-elevate', 'about:blank'
}
Start-Sleep 10
Ctl add Web --lock none example.com youtube.com; Ctl export "$shots\e.json"
$j = Get-Content "$shots\e.json" -Raw | ConvertFrom-Json; $j.blocks[0].config.name = 'Only'; $j.blocks[0].config.website_mode = 'allow'; $j.blocks[0].config.websites = @('example.org'); $j.blocks[0].id = 'onlyonlyonly'
$j | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 "$shots\only.json"; Ctl import --mode merge "$shots\only.json"
Section 'before'; node $probe 6 'https://example.com/' @ports; node $probe 6 'https://www.youtube.com/' @ports
netstat -ano -p udp | Select-Object -First 5
Section 'a block starts while the browsers run'; Ctl start Web 30
$w = Start-ThreadJob { param($n, $p, $u) node $p 50 $u 9401 9402 } -ArgumentList 0, $probe, 'https://www.youtube.com/'
node $probe 50 'https://example.com/' @ports; 'youtube:'; Receive-Job $w -Wait
Section 'published now'; [G]::Wnf([uint64]0x0D891E2AA3BC0875)
node $probe 20 'https://example.com/' @ports; node $probe 6 'https://www.youtube.com/' @ports
Section 'it ends'; Ctl stop Web; Start-Sleep 31; Ctl stop Web; [G]::Wnf([uint64]0x0D891E2AA3BC0875)
node $probe 20 'https://example.com/' @ports
Section 'a block that allows only some websites'; Ctl start Only 30; [G]::Wnf([uint64]0x0D891E2AA3BC0875)
node $probe 20 'https://example.net/' @ports; node $probe 5 'https://example.org/' @ports
Section 'freeze'
foreach ($k in 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System', 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System', 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon', 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization') { Get-ItemProperty $k -ErrorAction SilentlyContinue | Out-String -Width 200 | ForEach-Object { ($_ -split "`r?`n" | Where-Object { $_ -match 'Lock|Logon|Shell|Password|User' }) -replace '(Password\s*:).*', '$1 (set)' } }
$id = [G]::WTSGetActiveConsoleSessionId(); [G]::Flags($id); $env:USERNAME; whoami
& "$dir\deepwork-daemon.exe" --lock-screen; "lock helper: exit $LASTEXITCODE"
foreach ($t in 1..5) { Start-Sleep 1; "$t s: $([G]::Flags($id)) $((Get-Process LogonUI, LockApp -ErrorAction SilentlyContinue | ForEach-Object Name) -join ' ')" }
Shot 'locked'
Get-WinEvent -FilterHashtable @{ LogName = 'System', 'Application'; StartTime = (Get-Date).AddMinutes(-1) } -ErrorAction SilentlyContinue | Select-Object -First 15 | ForEach-Object { "$($_.TimeCreated.ToString('HH:mm:ss')) $($_.ProviderName) $($_.Id) $(($_.Message -split "`r?`n")[0])" }
Ctl freeze --yes 1; Start-Sleep 8; [G]::Flags($id); Shot 'frozen'; Get-Content "$env:ProgramData\DeepWork\deepwork.log" -Tail 6
Start-Sleep 60
Section 'disconnecting the session'; tsdiscon $id; Start-Sleep 5; query session; [G]::Flags($id); Shot 'disconnected'
exit 0
