# Temporary: does a block reach a Firefox that is already open?
param([string]$Setup)
$ErrorActionPreference = 'Continue'
$out = "$env:RUNNER_TEMP\deep"; New-Item -ItemType Directory -Force $out | Out-Null
$ctl = "$env:ProgramFiles\DeepWork\deepworkctl.exe"; $fx = "$PSScriptRoot\deep-fx.mjs"; $env:NODE_NO_WARNINGS = '1'
$pol = 'HKLM:\SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig'
function Now([string]$what) { "$([DateTime]::UtcNow.ToString('HH:mm:ss.f')) $what" }
function Firefox([string]$name, [string[]]$prefs) {
    Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 2
    $prof = "$env:RUNNER_TEMP\ff-$name"; New-Item -ItemType Directory $prof | Out-Null
    @('user_pref("browser.shell.checkDefaultBrowser", false);', 'user_pref("datareporting.policy.dataSubmissionEnabled", false);', 'user_pref("network.http.http3.disable_when_third_party_roots_found", false);') + $prefs | Set-Content "$prof\user.js"
    Start-Process "$env:ProgramFiles\Mozilla Firefox\firefox.exe" -ArgumentList '--headless', '--no-remote', '--profile', $prof, '--remote-debugging-port', '9333', 'about:blank'; Start-Sleep 12
}
function Rules { "  rules: $(@(Get-ChildItem $pol -ErrorAction SilentlyContinue).Count)" }
function Stop-Web { & $ctl stop Web 2>&1 | Select-Object -First 1; Start-Sleep 31; & $ctl stop Web }
function Txt([string]$n) { "  TXT $n $([bool](Resolve-DnsName $n -Type TXT -DnsOnly -ErrorAction SilentlyContinue))" }
"$((Get-CimInstance Win32_OperatingSystem).Caption) $([Environment]::OSVersion.Version) $((Get-Item "$env:ProgramFiles\Mozilla Firefox\firefox.exe").VersionInfo.ProductVersion)"
Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 4; Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force
Copy-Item -Recurse "$env:ProgramFiles\DeepWork" "$out\installed"
Rules
$urls = 'https://example.com/', 'https://discord.com/', 'https://www.youtube.com/', 'https://www.reddit.com/', 'https://example.org/', 'https://en.wikipedia.org/wiki/Main_Page'
& $ctl add Web --lock none example.com discord.com youtube.com reddit.com
foreach ($run in 'default', 'doh') {
    Now "==== Firefox: $run"
    Firefox $run $(if ($run -eq 'doh') { 'user_pref("network.trr.mode", 2);', 'user_pref("network.trr.uri", "https://mozilla.cloudflare-dns.com/dns-query");' })
    $secs = if ($run -eq 'doh') { 200 } else { 480 }
    $p = Start-Process node -ArgumentList (@($fx, $secs) + $urls) -RedirectStandardOutput "$out\$run.txt" -RedirectStandardError "$out\$run.err" -PassThru -WindowStyle Hidden
    Start-Sleep 25; Now 'the block starts'; & $ctl start Web 30; Start-Sleep 5; & $ctl status; Rules; Txt example.com; Txt example.org
    Start-Sleep $(if ($run -eq 'doh') { 90 } else { 360 }); Now 'the block ends'; Stop-Web; Now 'ended'; Start-Sleep 2; Rules; Txt example.com
    $p.WaitForExit(200000) | Out-Null; Get-Content "$out\$run.txt", "$out\$run.err"
}
Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force
Get-Content "$env:ProgramData\DeepWork\deepwork.log" -Tail 25
# The settings page, with a click on each tab.
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class M { [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r); [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h); public struct R { public int L, T, Ri, B; }
  public static void Click(int x, int y) { SetCursorPos(x, y); System.Threading.Thread.Sleep(200); mouse_event(2, 0, 0, 0, UIntPtr.Zero); mouse_event(4, 0, 0, 0, UIntPtr.Zero); } }
'@
[M]::SetProcessDPIAware() | Out-Null
$env:DEEPWORK_DEBUG_PAGE = 'settings'; $env:DEEPWORK_DEBUG_SIZE = '1000x700'; $app = Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe" -PassThru; Start-Sleep 10; $app.Refresh()
$r = New-Object M+R; [M]::GetWindowRect($app.MainWindowHandle, [ref]$r) | Out-Null; "window $($r.L),$($r.T) $($r.Ri),$($r.B)"; [M]::SetForegroundWindow($app.MainWindowHandle) | Out-Null
function Shot([string]$n) { $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds; $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height; [Drawing.Graphics]::FromImage($bmp).CopyFromScreen(0, 0, 0, 0, $bmp.Size); $bmp.Save("$out\$n.png") }
Shot 'tab0'; foreach ($i in 1..4) { [M]::Click($r.L + 230 + 0.77 * ($r.Ri - $r.L - 0) * ($i - 0.5) / 4, $r.T + 75); Start-Sleep 2; Shot "tab$i" }
Stop-Process $app
$un = Start-Process "$env:ProgramFiles\DeepWork\unins000.exe" -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -PassThru; $un.WaitForExit(60000) | Out-Null; Start-Sleep 8; Now 'uninstalled'; Rules
exit 0
