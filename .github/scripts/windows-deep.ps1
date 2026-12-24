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
  public static void Click(int x, int y, bool right) { SetCursorPos(x, y); System.Threading.Thread.Sleep(150);
    mouse_event(right ? 8u : 2u, 0, 0, 0, UIntPtr.Zero); System.Threading.Thread.Sleep(60); mouse_event(right ? 16u : 4u, 0, 0, 0, UIntPtr.Zero); }
  public static void Key(params byte[] k) { foreach (var x in k) keybd_event(x, 0, 0, UIntPtr.Zero); System.Threading.Thread.Sleep(50);
    Array.Reverse(k); foreach (var x in k) keybd_event(x, 0, 2, UIntPtr.Zero); }
}
'@
$script:i = 0
function Shot([string]$n) {
    try {
        $script:i++; $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
        [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
        $bmp.Save((Join-Path $shots ('{0:00}-{1}.png' -f $script:i, $n)))
    } catch { Write-Host "no shot $n : $($_.Exception.Message)" }
}
function H([string]$t) { Write-Host "`n======== $t  [$(Get-Date -Format HH:mm:ss)]" }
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
    Write-Host "tray icon: '$($e.Current.Name)'"; ClickOn $e $right; Start-Sleep 2; $true
}
function MenuItems { foreach ($top in $A::RootElement.FindAll($S::Children, (New-Object System.Windows.Automation.PropertyCondition $A::ClassNameProperty, '#32768'))) {
    "[" + (@($top.FindAll($S::Descendants, [System.Windows.Automation.Condition]::TrueCondition) | ForEach-Object { $_.Current.Name }) -join ' | ') + "]" } }
function App { @(Get-Process deepwork -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }) }

H 'system'; (Get-CimInstance Win32_OperatingSystem).Caption; (Get-CimInstance Win32_OperatingSystem).Version; [System.Windows.Forms.Screen]::PrimaryScreen.Bounds.ToString()
# The ARM machine sits on the first sign-in screen.
Get-Process WWAHost, CloudExperienceHost*, UserOOBEBroker -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer.exe; Start-Sleep 8 }
Shot 'desktop'

H 'installer windows'
$p = Start-Process $Setup -PassThru; Start-Sleep 6; Shot 'setup-1'
foreach ($n in 2..6) { [M]::Key(0x0D); Start-Sleep ($n -eq 3 ? 12 : 5); Shot "setup-$n"; if ($p.HasExited) { break } }
if (-not $p.WaitForExit(30000)) { Shot 'setup-stuck'; Get-Process *setup* | Stop-Process -Force; Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES' -Wait }
Start-Sleep 6; Shot 'after-setup'; Ctl status
Get-Process deepwork* | Format-Table Id, ProcessName, SessionId | Out-String | Write-Host

H 'first start and window'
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

H 'command line'
Ctl --version; Ctl lists; Ctl add Web --lock none example.com wikipedia.org; Ctl add Web --lock none x.com; Ctl add Bad 'not a site'; Ctl start Nope 5; Ctl start Web abc
Ctl clone Web 'Web 2'; Ctl export "$shots\export.json"; Ctl export -; Ctl events; Ctl locked; Ctl freeze show; Ctl stop Web; Ctl break Web 5; Ctl list create Mine example.net; Ctl list edit Mine --add example.edu; Ctl list delete Mine; Ctl delete 'Web 2'
$j = Get-Content "$shots\export.json" -Raw | ConvertFrom-Json
Write-Host "export: $(($j | Get-Member -MemberType NoteProperty).Name -join ', ')"

H 'notification and tray while a block runs'
Ctl start Web 30; Start-Sleep 2; Shot 'notification'; Start-Sleep 7
if (Tray $true) { MenuItems; Shot 'tray-menu'
    $m = Find '^(Web|Start a block)' 'MenuItem'; if ($m) { ClickOn $m; Start-Sleep 1; MenuItems; Shot 'tray-submenu' }
    [M]::Key(0x1B); [M]::Key(0x1B) }

H 'browsers'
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
$j.blocks = @($j.blocks | Where-Object name -eq 'Web'); $j.blocks[0].name = 'Only'; $j.blocks[0].website_mode = 'allow'; $j.blocks[0].websites = @('example.org'); $j.blocks[0].id = 'onlyonlyonly'
$j | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 "$shots\only.json"; Ctl import --mode merge "$shots\only.json"; Ctl start Only 30; Start-Sleep 5
foreach ($q in 9401..$port) { node $node $q 'https://example.org/'; node $node $q 'https://example.net/' }
Ctl status; StopBlock Only
Get-Process chrome, msedge, firefox -ErrorAction SilentlyContinue | Stop-Process -Force

H 'tray: start a block, close and open the window'
$w = App | Select-Object -First 1
if ($w) { [M]::PostMessage($w.MainWindowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null; Start-Sleep 3; Write-Host "closed: $(@(App).Count) window(s), $(@(Get-Process deepwork).Count) process(es)" }
if (Tray $false) { Start-Sleep 2; Write-Host "after a click on the icon: $(@(App).Count) window(s)"; Shot 'reopened' }
if (Tray $true) { MenuItems; $m = Find '^Start a block' 'MenuItem'
    if ($m) { ClickOn $m; Start-Sleep 1; $m = Find '^Web' 'MenuItem'; if ($m) { ClickOn $m; Start-Sleep 1; Shot 'tray-start'; MenuItems; $m = Find '^25 min' 'MenuItem'; if ($m) { ClickOn $m; Start-Sleep 3 } } }
    [M]::Key(0x1B); [M]::Key(0x1B); [M]::Key(0x1B) }
Ctl status; Shot 'started-from-tray'
if (Tray $true) { $m = Find 'mini-timer' 'MenuItem'; if ($m) { ClickOn $m; Start-Sleep 3; Shot 'mini-timer' } }
StopBlock Web

H 'apps by window title, and all but some'
Ctl export "$shots\e2.json"; $j = Get-Content "$shots\e2.json" -Raw | ConvertFrom-Json
$j.blocks = @($j.blocks | Where-Object name -eq 'Web'); $j.blocks[0].name = 'Titles'; $j.blocks[0].websites = @(); $j.blocks[0].window_titles = @('*Notepad*'); $j.blocks[0].id = 'titlestitles'
$j | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 "$shots\t.json"; Ctl import --mode merge "$shots\t.json"
Start-Process notepad.exe; Start-Process mspaint.exe -ErrorAction SilentlyContinue; Start-Sleep 4; Shot 'before-title-block'; Ctl start Titles 5; Start-Sleep 14; Shot 'after-title-block'
Get-Process notepad, mspaint -ErrorAction SilentlyContinue | Format-Table Id, ProcessName, MainWindowTitle | Out-String | Write-Host; StopBlock Titles

H 'a standard user'
$pw = 'Dw-' + [guid]::NewGuid().ToString('N').Substring(0, 12) + '!A'
net user dwstd $pw /add | Out-Null; New-Item -ItemType Directory -Force C:\t | Out-Null; icacls C:\t /grant 'Everyone:(OI)(CI)F' | Out-Null
$cred = New-Object pscredential "$env:COMPUTERNAME\dwstd", (ConvertTo-SecureString $pw -AsPlainText -Force)
function AsUser([string]$cmd) {
    $p = Start-Process cmd.exe -ArgumentList '/d', '/c', "$cmd > C:\t\o.txt 2>&1" -Credential $cred -WorkingDirectory C:\t -PassThru -WindowStyle Hidden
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

H 'clock changes with a locked block'
foreach ($h in 3, -8, 5) { Set-Date (Get-Date).AddHours($h) | Out-Null; Start-Sleep 4; Write-Host "clock $h h: $((Quiet status) -split "`n" | Select-String 'Lock')" }
Write-Host "hosts: $(@(Get-Content $hosts | Select-String 'example.com').Count) entries"

H 'service: kill, stop and start with a locked block'
Stop-Process -Name deepwork-daemon -Force; Start-Sleep 5; Ctl status
Restart-Service DeepWork -Force; Start-Sleep 5; Ctl status

H 'every filter list'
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

H 'dark, other pages and dialogs'
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize AppsUseLightTheme 0 -Type DWord
Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1
$env:DEEPWORK_DEBUG_SIZE = '1000x760'; New-Item -ItemType Directory -Force "$shots\dark" | Out-Null
$env:DEEPWORK_DEBUG_PAGES = 'focus,freeze,stats,settings'; $env:DEEPWORK_DEBUG_SHOT = "$shots\dark"; $p = Start-Process "$dir\deepwork.exe" -PassThru; if (-not $p.WaitForExit(60000)) { $p.Kill() }
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize AppsUseLightTheme 1 -Type DWord
New-Item -ItemType Directory -Force "$shots\light" | Out-Null; $env:DEEPWORK_DEBUG_SHOT = "$shots\light"; $p = Start-Process "$dir\deepwork.exe" -PassThru; if (-not $p.WaitForExit(60000)) { $p.Kill() }
Remove-Item Env:DEEPWORK_DEBUG_PAGES
foreach ($o in 'new', 'edit', 'start', 'lists', 'shortcuts') { $env:DEEPWORK_DEBUG_OPEN = $o; $env:DEEPWORK_DEBUG_SHOT = "$shots\dialog-$o.png"; $p = Start-Process "$dir\deepwork.exe" -PassThru; if (-not $p.WaitForExit(60000)) { $p.Kill(); Write-Host "$o : no end" } }
Remove-Item Env:DEEPWORK_DEBUG_OPEN, Env:DEEPWORK_DEBUG_SHOT, Env:DEEPWORK_DEBUG_SIZE

H 'global shortcut'
$prefs = "$env:LOCALAPPDATA\deepwork\settings.json"; Get-Content $prefs -ErrorAction SilentlyContinue
$k = Get-Content $prefs -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json
if ($k) { $k.global_shortcut.enabled = $true; $k | ConvertTo-Json -Depth 10 | Set-Content -Encoding ascii $prefs }
Start-Process "$dir\deepwork.exe" -ArgumentList '--background'; Start-Sleep 6; Write-Host "in the background: $(@(App).Count) window(s)"
[M]::Key(0x11, 0x12, 0x44); Start-Sleep 4; Write-Host "after Ctrl+Alt+D: $(@(App).Count) window(s)"; Shot 'shortcut'; Ctl status

H 'uninstaller while locked, then freeze'
$p = Start-Process "$dir\unins000.exe" -PassThru; Start-Sleep 6; Shot 'uninstall-locked-1'; [M]::Key(0x0D); Start-Sleep 4; Shot 'uninstall-locked-2'
Get-Process _iu*, unins* -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Write-Host "LogonUI before: $(@(Get-Process LogonUI -ErrorAction SilentlyContinue).Count)"
Ctl freeze --yes 1; Start-Sleep 12; Write-Host "LogonUI during: $(@(Get-Process LogonUI -ErrorAction SilentlyContinue).Count)"; Ctl status; Start-Sleep 55; Ctl status; Ctl events
Get-Content "$env:ProgramData\DeepWork\deepwork.log" -Tail 60
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Level = 1, 2 } -MaxEvents 15 -ErrorAction SilentlyContinue | Where-Object { $_.Message -match 'deepwork' } | Format-List TimeCreated, Message | Out-String | Write-Host
exit 0
