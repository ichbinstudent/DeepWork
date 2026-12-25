# Temporary: a closer look at DeepWork on real Windows. Prints what happens.
param([string]$Setup)
$ErrorActionPreference = 'Continue'
$shots = Join-Path $env:RUNNER_TEMP 'deep'; New-Item -ItemType Directory -Force $shots | Out-Null
$dir = "$env:ProgramFiles\DeepWork"; $ctl = "$dir\deepworkctl.exe"; $hosts = "$env:SystemRoot\System32\drivers\etc\hosts"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class M {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int t, bool r);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr p, IntPtr a, string c, string n);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint f, uint t, out IntPtr r);
  [DllImport("user32.dll")] public static extern int GetMenuItemCount(IntPtr m);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetMenuString(IntPtr m, uint i, System.Text.StringBuilder s, int n, uint f);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetMenuItemRect(IntPtr w, IntPtr m, uint i, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  public static System.Collections.Generic.List<string> Menus(string click) {
    var o = new System.Collections.Generic.List<string>(); IntPtr w = IntPtr.Zero;
    while ((w = FindWindowEx(IntPtr.Zero, w, "#32768", null)) != IntPtr.Zero) {
      if (!IsWindowVisible(w)) continue; IntPtr m; SendMessageTimeout(w, 0x1E1, IntPtr.Zero, IntPtr.Zero, 2, 2000, out m); if (m == IntPtr.Zero) continue;
      for (uint i = 0; i < GetMenuItemCount(m); i++) { var s = new System.Text.StringBuilder(200); GetMenuString(m, i, s, 200, 0x400); RECT r;
        if (!GetMenuItemRect(IntPtr.Zero, m, i, out r)) GetMenuItemRect(w, m, i, out r);
        o.Add(s.ToString()); if (click != null && s.ToString().StartsWith(click)) { Click((r.L + r.R) / 2, (r.T + r.B) / 2, false); o.Add("(clicked " + r.L + "," + r.T + ")"); return o; } }
      o.Add("--"); }
    return o; }
  [DllImport("user32.dll")] static extern int GetDisplayConfigBufferSizes(uint f, out uint p, out uint m);
  [DllImport("user32.dll")] static extern int QueryDisplayConfig(uint f, ref uint p, byte[] pa, ref uint m, byte[] ma, IntPtr t);
  [DllImport("user32.dll")] static extern int DisplayConfigGetDeviceInfo(byte[] h);
  [DllImport("user32.dll")] static extern int DisplayConfigSetDeviceInfo(byte[] h);
  // Display scaling as in the Settings app: 0 = 100 %, 1 = 125 %, 2 = 150 %, ...
  public static string Scale(int step) { uint p, m; GetDisplayConfigBufferSizes(2, out p, out m); var pa = new byte[p * 72]; var ma = new byte[m * 64];
    int e = QueryDisplayConfig(2, ref p, pa, ref m, ma, IntPtr.Zero); if (e != 0) return "query " + e;
    var g = new byte[32]; BitConverter.GetBytes(-3).CopyTo(g, 0); BitConverter.GetBytes(32).CopyTo(g, 4); Array.Copy(pa, 0, g, 8, 12); e = DisplayConfigGetDeviceInfo(g);
    int min = BitConverter.ToInt32(g, 20), cur = BitConverter.ToInt32(g, 24), max = BitConverter.ToInt32(g, 28);
    var s = new byte[24]; BitConverter.GetBytes(-4).CopyTo(s, 0); BitConverter.GetBytes(24).CopyTo(s, 4); Array.Copy(pa, 0, s, 8, 12); BitConverter.GetBytes(step + min).CopyTo(s, 20);
    return "get " + e + " (min " + min + ", now " + cur + ", max " + max + "), set " + DisplayConfigSetDeviceInfo(s); }
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] public struct DEVMODE { [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string n; public short sv, dv, size, extra; public int fields;
    public int x, y, o, fo; public short color, duplex, yres, tt, collate; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string form; public short logpix; public int bpp, w, h, flags, freq, a, b, c, d, e, f, g, i; }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool EnumDisplaySettings(string d, int i, ref DEVMODE m);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int ChangeDisplaySettings(ref DEVMODE m, int f);
  public static string Size(int w, int h) { var m = new DEVMODE(); m.size = (short)Marshal.SizeOf(typeof(DEVMODE)); EnumDisplaySettings(null, -1, ref m); m.w = w; m.h = h; m.fields = 0x180000; return "size " + ChangeDisplaySettings(ref m, 0); }
  public static void Click(int x, int y, bool right) { SetCursorPos(x, y); System.Threading.Thread.Sleep(150);
    mouse_event(right ? 8u : 2u, 0, 0, 0, UIntPtr.Zero); System.Threading.Thread.Sleep(60); mouse_event(right ? 16u : 4u, 0, 0, 0, UIntPtr.Zero); }
  public static void Key(params byte[] k) { foreach (var x in k) keybd_event(x, 0, 0, UIntPtr.Zero); System.Threading.Thread.Sleep(50);
    Array.Reverse(k); foreach (var x in k) keybd_event(x, 0, 2, UIntPtr.Zero); }
}
'@
[M]::SetProcessDpiAwarenessContext([IntPtr]-4) | Out-Null
$script:i = 0
function Shot([string]$n) {
    try {
        $script:i++; $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
        [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
        $bmp.Save((Join-Path $shots ('{0:00}-{1}.png' -f $script:i, $n)))
    } catch { Write-Host "no shot $n : $($_.Exception.Message)" }
}
function Section([string]$t) { Write-Host "`n======== $t  [$(Get-Date -Format HH:mm:ss)]" }
function Ctl { $o = & $ctl @args 2>&1 | Out-String; Write-Host "> $args  (exit $LASTEXITCODE)`n$($o.TrimEnd())" }
function Quiet { & $ctl @args 2>&1 | Out-String }
function StopBlock($n) { Quiet stop $n | Out-Null; Start-Sleep 31; Write-Host (Quiet stop $n).Trim() }
$A = [System.Windows.Automation.AutomationElement]; $S = [System.Windows.Automation.TreeScope]
function Find([string]$pattern, [string]$type = '') {
    foreach ($top in $A::RootElement.FindAll($S::Children, [System.Windows.Automation.Condition]::TrueCondition)) {
        if ($top.Current.ClassName -notmatch 'Tray|Overflow|#32768|Notify|Popup|XamlIsland|Shell') { continue }
        foreach ($e in $top.FindAll($S::Descendants, [System.Windows.Automation.Condition]::TrueCondition)) {
            try { if ($e.Current.Name -match $pattern -and ($type -eq '' -or $e.Current.ControlType.ProgrammaticName -match $type)) { return $e } } catch {}
        }
    }
}
function ClickOn($e, [bool]$right = $false) { $r = $e.Current.BoundingRectangle; [M]::Click([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2), $right) }
function Tray([bool]$right) {
    $e = Find '^DeepWork(?!.*running window)' 'Button|ListItem|Pane'
    if (-not $e -or $e.Current.BoundingRectangle.Width -lt 4) {
        $c = Find 'hidden icons|Show Hidden' 'Button'
        if ($c) { ClickOn $c; Start-Sleep 2 } else { Write-Host 'no chevron' }
        $e = Find '^DeepWork(?!.*running window)' 'Button|ListItem|Pane'
    }
    if (-not $e) { Write-Host 'tray icon not found'; return $false }
    Write-Host "tray icon: '$($e.Current.Name)'"
    if ($script:hover) { $r = $e.Current.BoundingRectangle; [M]::SetCursorPos([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2)) | Out-Null; Start-Sleep 2; Shot 'tray-hover'; $script:hover = $false }
    ClickOn $e $right; Start-Sleep 2; $true
}
function MenuItems { Write-Host "menu: $([M]::Menus($null) -join ' | ')" }
function Pick([string]$t) { Write-Host "pick '$t': $([M]::Menus($t) -join ' | ')"; Start-Sleep 2 }
function App { @(Get-Process deepwork -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }) }

$probe = Join-Path $PSScriptRoot 'deep-probe.mjs'; $ffprobe = Join-Path $PSScriptRoot 'deep-ff.mjs'; $env:NODE_NO_WARNINGS = '1'
Get-Process WWAHost, CloudExperienceHost*, UserOOBEBroker -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer.exe; Start-Sleep 8 }
Start-Sleep 3; [M]::Key(0x1B); Start-Sleep 1
Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 4; Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force

Section 'manifests'
foreach ($exe in 'deepwork.exe', 'deepwork-daemon.exe', 'deepworkctl.exe') { $t = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes("$dir\$exe")); $m = [regex]::Matches($t, '(?s)<assembly\s.*?</assembly>'); "$exe : $($m.Count)"; $m | ForEach-Object { ($_.Value -replace '\s+', ' ').Substring(0, 200) } }

Section 'first window by display scaling'
foreach ($k in @(@(1920, 1080, 2, '150'), @(1920, 1080, 1, '125'), @(1920, 1080, 0, '100'), @(1366, 768, 0, 'small'))) {
    Write-Host "$($k[3]): $([M]::Size($k[0], $k[1])), $([M]::Scale($k[2]))"; Start-Sleep 4
    Remove-Item "$env:LOCALAPPDATA\deepwork\settings.json" -ErrorAction SilentlyContinue
    Start-Process "$dir\deepwork.exe"; Start-Sleep 7; $w = App | Select-Object -First 1; $r = New-Object M+RECT
    if ($w) { [M]::GetWindowRect($w.MainWindowHandle, [ref]$r) | Out-Null; Write-Host "window: $($r.R - $r.L) x $($r.B - $r.T) at $($r.L),$($r.T), dpi $([M]::GetDpiForWindow($w.MainWindowHandle))" }
    Shot "first-$($k[3])"
    if ($k[3] -in '150', '100') {
        if ($w) { [M]::PostMessage($w.MainWindowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null; Start-Sleep 2 }
        $script:hover = $true; if (Tray $true) { Shot "tray-menu-$($k[3])"; MenuItems; Pick 'Show mini-timer'; Start-Sleep 2; Shot "mini-timer-$($k[3])" }
    }
    Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1
}
[M]::Scale(0); [M]::Size(1024, 768)

Section 'browsers that already run'
$ports = @(); $port = 9400
foreach ($b in @("$env:ProgramFiles\Google\Chrome\Application\chrome.exe", "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe")) {
    if (-not (Test-Path $b)) { continue }
    $port++; $ports += $port
    Start-Process $b -ArgumentList "--remote-debugging-port=$port", "--user-data-dir=$env:RUNNER_TEMP\prof-$port", '--no-first-run', '--no-default-browser-check', '--do-not-de-elevate', 'about:blank'
}
$prof = "$env:RUNNER_TEMP\ffprof"; New-Item -ItemType Directory -Force $prof | Out-Null
'user_pref("browser.shell.checkDefaultBrowser", false);', 'user_pref("datareporting.policy.dataSubmissionEnabled", false);', 'user_pref("network.http.http3.disable_when_third_party_roots_found", false);' | Set-Content "$prof\user.js"
Start-Process "$env:ProgramFiles\Mozilla Firefox\firefox.exe" -ArgumentList '--headless', '--no-remote', '--profile', $prof, '--remote-debugging-port', '9333', 'about:blank'
Start-Sleep 15
function Watch([int]$secs, [string]$url) {
    $f = Start-ThreadJob { param($n, $s, $u) node $n $s $u } -ArgumentList $ffprobe, $secs, $url
    node $probe $secs $url @ports; Receive-Job $f -Wait
}
Ctl add Web --lock none example.com youtube.com; Ctl export "$shots\e.json"
$j = Get-Content "$shots\e.json" -Raw | ConvertFrom-Json; $j.blocks[0].config.name = 'Only'; $j.blocks[0].config.website_mode = 'allow'; $j.blocks[0].config.websites = @('example.org'); $j.blocks[0].id = 'onlyonlyonly'
$j | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 "$shots\only.json"; Ctl import --mode merge "$shots\only.json"
$start = Start-ThreadJob { param($c) Start-Sleep 12; & $c start Web 30; Get-Date -Format HH:mm:ss.f } -ArgumentList $ctl
Write-Host "example.com, a block starts 12 s in ($(Get-Date -Format HH:mm:ss.f))"; Watch 345 'https://example.com/'; Receive-Job $start -Wait
Write-Host 'youtube.com'; Watch 6 'https://www.youtube.com/'
netsh wfp show filters file="$shots\wfp.xml" | Out-Null; Write-Host "filters named DeepWork: $(([regex]::Matches((Get-Content "$shots\wfp.xml" -Raw), '<name>DeepWork</name>')).Count)"; Remove-Item "$shots\wfp.xml"
Quiet stop Web | Out-Null; Start-Sleep 31
$stop = Start-ThreadJob { param($c) Start-Sleep 5; & $c stop Web; Get-Date -Format HH:mm:ss.f } -ArgumentList $ctl
Write-Host "the block ends 5 s in ($(Get-Date -Format HH:mm:ss.f))"; Watch 20 'https://example.com/'; Receive-Job $stop -Wait
netsh wfp show filters file="$shots\wfp.xml" | Out-Null; Write-Host "filters named DeepWork: $(([regex]::Matches((Get-Content "$shots\wfp.xml" -Raw), '<name>DeepWork</name>')).Count)"; Remove-Item "$shots\wfp.xml"
$start = Start-ThreadJob { param($c) Start-Sleep 5; & $c start Only 30; Get-Date -Format HH:mm:ss.f } -ArgumentList $ctl
Write-Host "only example.org allowed 5 s in ($(Get-Date -Format HH:mm:ss.f))"; Watch 20 'https://example.net/'; Receive-Job $start -Wait; Watch 4 'https://example.org/'
StopBlock Only
$start = Start-ThreadJob { param($c) Start-Sleep 10; & $c start Web 30; Get-Date -Format HH:mm:ss.f } -ArgumentList $ctl
Write-Host "youtube.com, a block starts 10 s in ($(Get-Date -Format HH:mm:ss.f))"; Watch 30 'https://www.youtube.com/'; Receive-Job $start -Wait
StopBlock Web; Get-Process chrome, msedge, firefox -ErrorAction SilentlyContinue | Stop-Process -Force

Section 'until restart'
$j.blocks[0].config.name = 'Until'; $j.blocks[0].config.website_mode = 'block'; $j.blocks[0].id = 'untiluntilun'; $j.blocks[0].config.lock = 'restart'
$j | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 "$shots\until.json"; Ctl import --mode merge "$shots\until.json"; Ctl start Until 30 --yes; reg query HKLM\SOFTWARE\DeepWork /s; Ctl status
Restart-Service DeepWork -Force; Start-Sleep 4; Write-Host 'after a service restart:'; Ctl status; Ctl stop Until
Stop-Process -Name deepwork-daemon -Force; Start-Sleep 5; Write-Host 'after a kill:'; Ctl status
Stop-Service DeepWork -Force; reg delete HKLM\SOFTWARE\DeepWork\Volatile /f; Start-Service DeepWork; Start-Sleep 4; Write-Host 'as after a restart of Windows:'; Ctl status

Section 'freeze'
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class W {
  [DllImport("wtsapi32.dll", SetLastError=true)] public static extern bool WTSQuerySessionInformationW(IntPtr h, uint id, int cls, out IntPtr buf, out uint len);
  [DllImport("kernel32.dll")] public static extern uint WTSGetActiveConsoleSessionId();
  public static string Flags() { IntPtr p; uint l; if (!WTSQuerySessionInformationW(IntPtr.Zero, WTSGetActiveConsoleSessionId(), 25, out p, out l)) return "error"; return "state " + Marshal.ReadInt32(p, 12) + ", " + (Marshal.ReadInt32(p, 16) == 0 ? "locked" : "unlocked"); }
}
'@
function LockState([int]$n) { foreach ($t in 1..$n) { Start-Sleep 1; "  $t s: $([W]::Flags()) $((Get-Process LogonUI, LockApp -ErrorAction SilentlyContinue | ForEach-Object Name) -join ' ')" } }
$sys = 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'; if (-not (Test-Path $sys)) { New-Item $sys -Force | Out-Null }
$wl = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
Set-ItemProperty $wl ForceAutoLogon '0'; Set-ItemProperty $wl AutoAdminLogon '0'
Write-Host 'locking turned off (DisableLockWorkstation):'; Set-ItemProperty $sys DisableLockWorkstation 1 -Type DWord; Start-Sleep 1
query session
Ctl freeze --yes 1; foreach ($n in 1..4) { Start-Sleep 4; query session; "console: $([W]::Flags())" }
Get-Content "$env:ProgramData\DeepWork\deepwork.log" -Tail 4; Ctl status; Start-Sleep 50; Ctl status; query session

Section 'uninstall'
Start-Process "$dir\unins000.exe" -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 5
reg query HKLM\SOFTWARE\DeepWork /s; reg query HKLM\SOFTWARE\Policies\Google /s; Test-Path $dir; Get-Service DeepWork -ErrorAction SilentlyContinue; Get-ChildItem "$env:ProgramData\DeepWork" -Recurse -ErrorAction SilentlyContinue | ForEach-Object FullName
exit 0
