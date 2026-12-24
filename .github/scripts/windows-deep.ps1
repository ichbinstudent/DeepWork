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
    $e = Find '^DeepWork' 'Button|ListItem|Pane'
    if (-not $e -or $e.Current.BoundingRectangle.Width -lt 4) {
        $c = Find 'hidden icons|Show Hidden' 'Button'
        if ($c) { ClickOn $c; Start-Sleep 2 } else { Write-Host 'no chevron' }
        $e = Find '^DeepWork' 'Button|ListItem|Pane'
    }
    if (-not $e) { Write-Host 'tray icon not found'; return $false }
    Write-Host "tray icon: '$($e.Current.Name)'"
    if ($script:hover) { $r = $e.Current.BoundingRectangle; [M]::SetCursorPos([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2)) | Out-Null; Start-Sleep 2; Shot 'tray-hover'; $script:hover = $false }
    ClickOn $e $right; Start-Sleep 2; $true
}
function MenuItems { Write-Host "menu: $([M]::Menus($null) -join ' | ')" }
function Pick([string]$t) { Write-Host "pick '$t': $([M]::Menus($t) -join ' | ')"; Start-Sleep 2 }
function App { @(Get-Process deepwork -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }) }

Section 'system'; (Get-CimInstance Win32_OperatingSystem).Caption; (Get-CimInstance Win32_OperatingSystem).Version; [System.Windows.Forms.Screen]::PrimaryScreen.Bounds.ToString()
# The ARM machine sits on the first sign-in screen.
Get-Process WWAHost, CloudExperienceHost*, UserOOBEBroker -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer.exe; Start-Sleep 8 }
Start-Sleep 5; Shot 'desktop'; [M]::Key(0x1B); Start-Sleep 1
if (@(Get-Process StartMenuExperienceHost, SearchHost -ErrorAction SilentlyContinue).Count) { [M]::Click(900, 20, $false); Start-Sleep 1 }
Shot 'desktop-2'

Section 'installer windows'
function Front($q) { $q = Get-Process -Id $q.Id -ErrorAction SilentlyContinue; foreach ($z in Get-Process | Where-Object { $_.MainWindowTitle -like 'Setup - DeepWork*' }) { [M]::SetForegroundWindow($z.MainWindowHandle) | Out-Null } }
$p = Start-Process $Setup -PassThru; Start-Sleep 6; Front $p; Shot 'setup-1'
foreach ($n in 2..6) { Front $p; [M]::Key(0x0D); Start-Sleep ($n -eq 3 ? 12 : 5); Shot "setup-$n"; if ($p.HasExited) { break } }
if (-not $p.WaitForExit(30000)) { Shot 'setup-stuck'; Get-Process *setup* | Stop-Process -Force; Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES' -Wait }
Start-Sleep 6; Shot 'after-setup'; Ctl status
Get-Process deepwork* | Format-Table Id, ProcessName, SessionId | Out-String | Write-Host

Section 'first start and window'
if (-not (App)) { Start-Process "$dir\deepwork.exe"; Start-Sleep 7 }
Shot 'first-window'
$w = (App | Select-Object -First 1)
if ($w) {
    [M]::ShowWindow($w.MainWindowHandle, 3) | Out-Null; Start-Sleep 2; Shot 'maximized'
    [M]::ShowWindow($w.MainWindowHandle, 9) | Out-Null; Start-Sleep 1
    [M]::MoveWindow($w.MainWindowHandle, 40, 20, 420, 700, $true) | Out-Null; Start-Sleep 2; Shot 'narrow'
    [M]::MoveWindow($w.MainWindowHandle, 40, 20, 1000, 700, $true) | Out-Null; Start-Sleep 2; Shot 'normal'
    Start-Process "$dir\deepwork.exe"; Start-Sleep 4; Write-Host "after a second start: $(@(Get-Process deepwork).Count) process(es), $(@(App).Count) window(s)"
}

Section 'command line'
Ctl --version; Ctl lists; Ctl add Web --lock none example.com wikipedia.org; Ctl add Bad 'not a site'; Ctl start Nope 5; Ctl start Web abc
Ctl clone Web 'Web 2'; Ctl export "$shots\export.json"; Ctl events; Ctl locked; Ctl freeze show; Ctl stop Web; Ctl break Web 5; Ctl list create Mine example.net; Ctl list edit Mine --add example.edu; Ctl list delete Mine; Ctl delete 'Web 2'
$j = Get-Content "$shots\export.json" -Raw | ConvertFrom-Json
Write-Host "export: $(($j | Get-Member -MemberType NoteProperty).Name -join ', ')"

Section 'notification and tray while a block runs'
Ctl start Web 30; Start-Sleep 2; Shot 'notification'; Start-Sleep 7
$script:hover = $true
if (Tray $true) { MenuItems; Shot 'tray-menu'; Pick 'Web'; MenuItems; Shot 'tray-submenu'; [M]::Key(0x1B); [M]::Key(0x1B); [M]::Key(0x1B) }

Section 'browsers'
$env:NODE_NO_WARNINGS = '1'
$node = Join-Path $PSScriptRoot 'deep.mjs'
$port = 9400
foreach ($b in @("$env:ProgramFiles\Google\Chrome\Application\chrome.exe", "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe", "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe")) {
    if (-not (Test-Path $b)) { continue }
    $n = [IO.Path]::GetFileNameWithoutExtension($b); $port++
    Write-Host "-- $n $((Get-Item $b).VersionInfo.ProductVersion)"
    Start-Process $b -ArgumentList "--remote-debugging-port=$port", "--user-data-dir=$env:RUNNER_TEMP\prof-$n", '--no-first-run', '--no-default-browser-check', '--do-not-de-elevate', '--window-size=1000,700', 'about:blank'; Start-Sleep 7
    node $node $port 'https://example.com/' "$shots\$n-blocked.png"; node $node $port 'https://en.wikipedia.org/wiki/Focus'; node $node $port 'http://example.com/'; node $node $port 'https://example.org/' "$shots\$n-open.png"
    node $node $port "$(if ($n -eq 'msedge') { 'edge' } else { 'chrome' })://policy/" "$shots\$n-policy.png"
    Shot "$n-window"
}
$ff = "$env:ProgramFiles\Mozilla Firefox\firefox.exe"
if (Test-Path $ff) {
    Write-Host "-- firefox $((Get-Item $ff).VersionInfo.ProductVersion)"
    foreach ($u in @(@('blocked', 'https://example.com/'), @('open', 'https://example.org/'), @('policies', 'about:policies'))) {
        $q = Start-Process $ff -ArgumentList '--headless', '--no-remote', '--profile', "$env:RUNNER_TEMP\ff-$($u[0])", '--window-size', '900,600', '--screenshot', "$shots\firefox-$($u[0]).png", $u[1] -PassThru
        New-Item -ItemType Directory -Force "$env:RUNNER_TEMP\ff-$($u[0])" | Out-Null
        if (-not $q.WaitForExit(60000)) { Write-Host "firefox $($u[0]): no end"; Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force }
    }
}
StopBlock Web; Start-Sleep 3
Write-Host 'after the block:'; foreach ($q in 9401..$port) { node $node $q 'https://example.com/' }
Write-Host '-- a tab opened before the block, then the block starts'
Ctl start Web 30; Start-Sleep 5; foreach ($q in 9401..$port) { node $node $q 'https://example.com/' }; Shot 'browser-after-start'
StopBlock Web
Write-Host '-- only some websites allowed'
$j.blocks = @($j.blocks | Where-Object { $_.config.name -eq 'Web' }); $j.blocks[0].config.name = 'Only'; $j.blocks[0].config.website_mode = 'allow'; $j.blocks[0].config.websites = @('example.org'); $j.blocks[0].id = 'onlyonlyonly'
$j | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 "$shots\only.json"; Ctl import --mode merge "$shots\only.json"; Ctl start Only 30; Start-Sleep 5
foreach ($q in 9401..$port) { node $node $q 'https://example.org/'; node $node $q 'https://example.net/' }
Ctl status; StopBlock Only
Get-Process chrome, msedge, firefox -ErrorAction SilentlyContinue | Stop-Process -Force

Section 'tray: start a block, close and open the window'
$w = App | Select-Object -First 1
if ($w) { [M]::PostMessage($w.MainWindowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null; Start-Sleep 3; Write-Host "closed: $(@(App).Count) window(s), $(@(Get-Process deepwork).Count) process(es)" }
if (Tray $false) { Start-Sleep 2; Write-Host "after a click on the icon: $(@(App).Count) window(s)"; Shot 'reopened' }
if (Tray $true) { MenuItems; Pick 'Start a block'; Shot 'tray-start-1'; Pick 'Web'; Shot 'tray-start-2'; MenuItems; Pick '25 min'; Start-Sleep 2; [M]::Key(0x1B); [M]::Key(0x1B); [M]::Key(0x1B) }
Ctl status; Shot 'started-from-tray'
if (Tray $true) { MenuItems; Pick 'Show mini-timer'; Shot 'mini-timer'
    foreach ($w in $A::RootElement.FindAll($S::Children, [System.Windows.Automation.Condition]::TrueCondition)) { try { if ($w.Current.ProcessId -in @(Get-Process deepwork).Id) { $h = [IntPtr]$w.Current.NativeWindowHandle; Write-Host "window '$($w.Current.Name)' $($w.Current.BoundingRectangle) on top: $(([M]::GetWindowLong($h, -20) -band 8) -ne 0)" } } catch {} } }
StopBlock Web

Section 'apps by window title, and all but some'
Ctl export "$shots\e2.json"; $j = Get-Content "$shots\e2.json" -Raw | ConvertFrom-Json
$j.blocks = @($j.blocks | Where-Object { $_.config.name -eq 'Web' }); $j.blocks[0].config.name = 'Titles'; $j.blocks[0].config.websites = @(); $j.blocks[0].config.window_titles = @('*Notepad*'); $j.blocks[0].id = 'titlestitles'
$j | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 "$shots\t.json"; Ctl import --mode merge "$shots\t.json"
Start-Process notepad.exe; Start-Process mspaint.exe -ErrorAction SilentlyContinue; Start-Sleep 4; Shot 'before-title-block'; Ctl start Titles 5; Start-Sleep 14; Shot 'after-title-block'
Get-Process notepad, mspaint -ErrorAction SilentlyContinue | Format-Table Id, ProcessName, MainWindowTitle | Out-String | Write-Host; StopBlock Titles

Section 'a standard user'
$pw = 'Dw-' + [guid]::NewGuid().ToString('N').Substring(0, 12) + '!A'
New-LocalUser dwstd -Password (ConvertTo-SecureString $pw -AsPlainText -Force) | Out-Null; Add-LocalGroupMember -Group Users -Member dwstd; New-Item -ItemType Directory -Force C:\t | Out-Null; icacls C:\t /grant 'Everyone:(OI)(CI)F' | Out-Null
$cred = New-Object pscredential "$env:COMPUTERNAME\dwstd", (ConvertTo-SecureString $pw -AsPlainText -Force)
function AsUser([string]$cmd) {
    Remove-Item C:\t\o.txt -ErrorAction SilentlyContinue; Set-Content -Encoding ascii C:\t\c.cmd "@$cmd"
    $p = Start-Process cmd.exe -ArgumentList '/d /c "C:\t\c.cmd > C:\t\o.txt 2>&1"' -Credential $cred -WorkingDirectory C:\t -PassThru -WindowStyle Hidden
    if (-not $p.WaitForExit(60000)) { Write-Host 'no end' }
    Write-Host "user> $cmd  (exit $($p.ExitCode))`n$((Get-Content C:\t\o.txt -Raw -ErrorAction SilentlyContinue))"
}
Ctl add Lock --lock strict example.com app:charmap; Ctl start Lock 60 --yes; Start-Sleep 62
AsUser 'whoami'; $c = '"C:\Program Files\DeepWork\deepworkctl.exe"'
AsUser "$c status"; AsUser "$c stop Lock"; AsUser 'sc stop DeepWork'; AsUser 'taskkill /f /im deepwork-daemon.exe'; AsUser "echo x>> $hosts"; AsUser 'del /f C:\ProgramData\DeepWork\runtime.json'; AsUser 'type C:\ProgramData\DeepWork\config.json'
AsUser 'dir C:\ProgramData\DeepWork'; AsUser 'reg delete HKLM\Software\Policies\Google\Chrome /f'; AsUser 'ren "C:\Program Files\DeepWork" x'; AsUser 'tzutil /s "Tokyo Standard Time"'
Start-Sleep 3; Ctl status; tzutil /s 'UTC'
$sid = (New-Object Security.Principal.NTAccount 'dwstd').Translate([Security.Principal.SecurityIdentifier]).Value
& "$dir\deepwork-daemon.exe" --allow-user $sid; sc.exe stop DeepWork | Out-Null; Start-Sleep 4; sc.exe start DeepWork | Out-Null; Start-Sleep 5
AsUser "$c status"; AsUser "$c stop Lock"; AsUser "$c delete Lock"

Section 'clock changes with a locked block'
foreach ($h in 3, -8, 5) { Set-Date (Get-Date).AddHours($h) | Out-Null; Start-Sleep 4; Write-Host "clock $h h: $((Quiet status) -split "`n" | Select-String 'Lock')" }
Write-Host "hosts: $(@(Get-Content $hosts | Select-String 'example.com').Count) entries"

Section 'service: kill, stop and start with a locked block'
Stop-Process -Name deepwork-daemon -Force; Start-Sleep 5; Ctl status
Restart-Service DeepWork -Force; Start-Sleep 5; Ctl status

Section 'every filter list'
$t = Measure-Command { [void][System.Net.Dns]::GetHostAddresses('example.org') }; Write-Host "name lookup before: $([int]$t.TotalMilliseconds) ms"
$ids = @((Quiet lists) -split "`n" | ForEach-Object { if ($_ -match '\blist:([a-z0-9_-]+)') { "list:$($Matches[1])" } elseif ($_ -match '^\s*([a-z][a-z0-9_-]+)\s{2,}') { "list:$($Matches[1])" } } | Select-Object -Unique)
Write-Host "lists: $ids"; Ctl add All --lock none @ids; $t = Measure-Command { Quiet start All 30 }; Write-Host "started in $([int]$t.TotalMilliseconds) ms"; Start-Sleep 6; Ctl status
Write-Host "hosts file: $((Get-Item $hosts).Length) bytes, $(@(Get-Content $hosts).Count) lines"
Clear-DnsClientCache; foreach ($n in 'example.org', 'example.net', 'www.microsoft.com') { $t = Measure-Command { try { [void][System.Net.Dns]::GetHostAddresses($n) } catch { Write-Host "$n $($_.Exception.Message)" } }; Write-Host "lookup $n : $([int]$t.TotalMilliseconds) ms" }
Get-Process deepwork-daemon | Format-Table Id, CPU, WorkingSet64 | Out-String | Write-Host
$d = Get-MpComputerStatus -ErrorAction SilentlyContinue; Write-Host "Defender: AV $($d.AntivirusEnabled), real-time $($d.RealTimeProtectionEnabled)"
$mp = Get-ChildItem "$env:ProgramData\Microsoft\Windows Defender\Platform\*\MpCmdRun.exe", "$env:ProgramFiles\Windows Defender\MpCmdRun.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
if ($mp -and $d.AntivirusEnabled) { foreach ($k in 1..3) { & $mp -Scan -ScanType 3 -File $hosts; if ($LASTEXITCODE -ne 2) { break }; Start-Sleep 10 }; & $mp -Scan -ScanType 3 -File $dir; Get-MpThreatDetection | Format-List | Out-String | Write-Host; Get-MpThreat | Format-List ThreatName, Resources | Out-String | Write-Host }
Write-Host "still blocking: $(@(Get-Content $hosts).Count) lines"; StopBlock All; Start-Sleep 3; Write-Host "hosts file after: $(@(Get-Content $hosts).Count) lines"; Ctl diagnostics

Section 'dark, other pages and dialogs'
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize AppsUseLightTheme 0 -Type DWord
Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1
$env:DEEPWORK_DEBUG_SIZE = '1000x760'; New-Item -ItemType Directory -Force "$shots\dark" | Out-Null
$env:DEEPWORK_DEBUG_PAGES = 'focus,freeze,stats,settings'; $env:DEEPWORK_DEBUG_SHOT = "$shots\dark"; $p = Start-Process "$dir\deepwork.exe" -PassThru; if (-not $p.WaitForExit(60000)) { $p.Kill() }
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize AppsUseLightTheme 1 -Type DWord
New-Item -ItemType Directory -Force "$shots\light" | Out-Null; $env:DEEPWORK_DEBUG_SHOT = "$shots\light"; $p = Start-Process "$dir\deepwork.exe" -PassThru; if (-not $p.WaitForExit(60000)) { $p.Kill() }
Remove-Item Env:DEEPWORK_DEBUG_PAGES
foreach ($o in 'new', 'edit', 'start', 'lists', 'shortcuts') { $env:DEEPWORK_DEBUG_OPEN = $o; $env:DEEPWORK_DEBUG_SHOT = "$shots\dialog-$o.png"; $p = Start-Process "$dir\deepwork.exe" -PassThru; if (-not $p.WaitForExit(60000)) { $p.Kill(); Write-Host "$o : no end" } }
Remove-Item Env:DEEPWORK_DEBUG_OPEN, Env:DEEPWORK_DEBUG_SHOT, Env:DEEPWORK_DEBUG_SIZE

Section 'typing in the app'
$w = App | Select-Object -First 1; if (-not $w) { Start-Process "$dir\deepwork.exe"; Start-Sleep 7; $w = App | Select-Object -First 1 }
if ($w) { [M]::SetForegroundWindow($w.MainWindowHandle) | Out-Null; Start-Sleep 1; [M]::Key(0x11, 0x4E); Start-Sleep 2; [System.Windows.Forms.SendKeys]::SendWait('Typed'); Start-Sleep 1; [M]::Key(0x11, 0x53); Start-Sleep 2; Shot 'typed-empty'
    [M]::Key(0x1B); Start-Sleep 2; Shot 'typed-leave'; [M]::Key(0x1B); Start-Sleep 1 }
Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1

Section 'display scaling'
foreach ($k in @(@(1920, 1080, 2, '150'), @(1920, 1080, 1, '125'), @(1920, 1080, 3, '175'))) {
    Write-Host "$($k[3]) %: $([M]::Size($k[0], $k[1])), $([M]::Scale($k[2]))"; Start-Sleep 4
    Start-Process "$dir\deepwork.exe"; Start-Sleep 7; $w = App | Select-Object -First 1; $r = New-Object M+RECT
    if ($w) { [M]::GetWindowRect($w.MainWindowHandle, [ref]$r) | Out-Null; Write-Host "window: $($r.R - $r.L) x $($r.B - $r.T), dpi $([M]::GetDpiForWindow($w.MainWindowHandle))" }
    Shot "scaled-$($k[3])"; if ($k[3] -eq '150' -and (Tray $true)) { Shot 'scaled-menu'; Pick 'Show mini-timer'; Shot 'scaled-mini-timer' }
    Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1
}
[M]::Scale(0); [M]::Size(1024, 768)

Section 'global shortcut'
$prefs = "$env:LOCALAPPDATA\deepwork\settings.json"; Get-Content $prefs -ErrorAction SilentlyContinue
$k = Get-Content $prefs -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
if ($k) { $k.global_shortcut.enabled = $true; $k | ConvertTo-Json -Depth 10 | Set-Content -Encoding ascii $prefs }
Start-Process "$dir\deepwork.exe" -ArgumentList '--background'; Start-Sleep 6; Write-Host "in the background: $(@(App).Count) window(s)"
[M]::Key(0x11, 0x12, 0x44); Start-Sleep 4; Write-Host "after Ctrl+Alt+D: $(@(App).Count) window(s)"; Shot 'shortcut'; Ctl status

Section 'browsers listed'
foreach ($f in "$env:ProgramFiles\BraveSoftware\Brave-Browser\Application\brave.exe", "$env:ProgramFiles\Chromium\Application\chrome.exe", "$env:ProgramFiles\Google\Chrome\Application\chrome.exe", "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Mozilla Firefox\firefox.exe") { Write-Host "$(Test-Path $f) $f" }
(Quiet diagnostics) -split "`n" | Select-String 'detected'

Section 'uninstaller while locked, then freeze'
$p = Start-Process "$dir\unins000.exe" -PassThru; Start-Sleep 6; Shot 'uninstall-locked-1'; [M]::Key(0x0D); Start-Sleep 4; Shot 'uninstall-locked-2'
Get-Process _iu*, unins* -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Write-Host "before: $((Get-Process LogonUI, LockApp -ErrorAction SilentlyContinue).ProcessName -join ', ')"
Ctl freeze --yes 1; Start-Sleep 12; Write-Host "during: $((Get-Process LogonUI, LockApp -ErrorAction SilentlyContinue).ProcessName -join ', ')"; query session; Shot 'frozen'; Ctl status; Start-Sleep 55; Ctl status; Ctl events
Get-Content "$env:ProgramData\DeepWork\deepwork.log" -Tail 60
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Level = 1, 2 } -MaxEvents 15 -ErrorAction SilentlyContinue | Where-Object { $_.Message -match 'deepwork' } | Format-List TimeCreated, Message | Out-String | Write-Host
exit 0
