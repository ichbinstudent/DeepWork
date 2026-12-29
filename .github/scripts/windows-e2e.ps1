# End-to-end test of the Windows installer on a CI runner (runs as
# administrator): install, block a site, check the hosts file, Chrome's policy
# and the app, crash the service, update with a locked block, try to
# uninstall and downgrade, uninstall, and check that nothing is left behind.
param(
    # The installer to test (package-windows.ps1).
    [Parameter(Mandatory)][string]$Setup,
    # Pre-built window helper (compiled natively in CI to skip .NET compile).
    [string]$WindowedExe = '',
    # Skip slow PR-only checks (Defender scan, informational FPS log).
    [switch]$Fast
)
$ErrorActionPreference = 'Stop'

$dir = Join-Path $env:ProgramFiles 'DeepWork'
$data = Join-Path $env:ProgramData 'DeepWork'
$ctl = Join-Path $dir 'deepworkctl.exe'
$hosts = Join-Path $env:SystemRoot 'System32\drivers\etc\hosts'
$chrome = 'HKLM:\SOFTWARE\Policies\Google\Chrome'
$chromeBefore = Test-Path $chrome
$programs = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs'
$uninstallKey = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{6F0E5B2A-6A8B-4D7E-9C59-2E3D1C4B7A10}_is1'
$logs = Join-Path $env:RUNNER_TEMP 'shots'
New-Item -ItemType Directory -Force $logs | Out-Null
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value

function Check([bool]$ok, [string]$what) {
    if (-not $ok) {
        Write-Host "FAILED: $what" -ForegroundColor Red
        if (Test-Path "$data\deepwork.log") { Get-Content "$data\deepwork.log" }
        exit 1
    }
    Write-Host "ok: $what"
}
function Save-Screen([string]$file) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
    $bmp.Save($file)
}
function Blocklist {
    # The service can remove the key at any time, so it may not exist.
    $p = Get-ItemProperty "$chrome\URLBlocklist" -ErrorAction SilentlyContinue
    if (-not $p) { return @() }
    @($p.PSObject.Properties | Where-Object { $_.Name -match '^\d+$' } | ForEach-Object Value)
}
# Names whose lookups Windows refuses because of DeepWork.
function HiddenNames {
    $table = 'HKLM:\SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig'
    Get-ChildItem $table -ErrorAction SilentlyContinue |
        Where-Object PSChildName -like '{DEE9B10C-*' | ForEach-Object { $_.GetValue('Name') }
}
# Whether Windows finds DNS records that the hosts file doesn't cover.
function FindsRecord([string]$name) {
    [bool](Resolve-DnsName $name -Type TXT -DnsOnly -ErrorAction SilentlyContinue)
}
function CanConnect([string]$ip) {
    $client = New-Object System.Net.Sockets.TcpClient
    try { $client.ConnectAsync($ip, 443).Wait(3000) } catch { $false } finally { $client.Dispose() }
}
function Ctl {
    $ErrorActionPreference = 'Continue'
    $out = & $ctl @args 2>&1 | Out-String
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    Write-Host "> deepworkctl $args`n$out"
    if ($code -ne 0) { Check $false "deepworkctl $args (exit $code)" }
    $out
}

function Install([string]$exe, [string]$name) {
    $log = Join-Path $logs "$name.log"
    $p = Start-Process $exe -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=$log" -PassThru
    if (-not $p.WaitForExit(180000)) {
        try { Save-Screen (Join-Path $logs "desktop-$name.png") } catch { Write-Host "note: Save-Screen failed: $($_.Exception.Message)" }
        if (Test-Path $log) { Get-Content $log -ErrorAction SilentlyContinue | Write-Host }
        if (-not $p.HasExited) { try { $p.Kill() } catch {} }
        Check $false "$name installer finished in time"
    }
    Write-Host "$name exit code: $($p.ExitCode)"
    $p.ExitCode
}
$script:uninstallCount = 0
function Uninstall([string[]]$extra) {
    $script:uninstallCount++
    $name = "uninstall-$script:uninstallCount"
    $log = Join-Path $logs "$name.log"
    $p = Start-Process (Join-Path $dir 'unins000.exe') -ArgumentList (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=$log") + $extra) -PassThru
    if (-not $p.WaitForExit(120000)) {
        try { Save-Screen (Join-Path $logs "desktop-$name.png") } catch { Write-Host "note: Save-Screen failed: $($_.Exception.Message)" }
        if (Test-Path $log) { Get-Content $log -ErrorAction SilentlyContinue | Write-Host }
        if (-not $p.HasExited) { try { $p.Kill() } catch {} }
        Check $false "$name finished in time"
    }
    # The uninstaller hands over to a copy of itself (_unins.tmp; _iu*.tmp in
    # older versions of Inno Setup) and exits first. Give the helper a brief
    # moment to appear if it has not already, then wait for it to exit.
    $helper = '_unins*', '_iu*'
    Wait-Until { [bool](Get-Process -Name $helper -ErrorAction SilentlyContinue) } 1 | Out-Null
    if (-not (Wait-Until { -not (Get-Process -Name $helper -ErrorAction SilentlyContinue) } 60)) {
        try { Save-Screen (Join-Path $logs "desktop-$name-iu.png") } catch { Write-Host "note: Save-Screen failed: $($_.Exception.Message)" }
        $lingering = @(Get-Process -Name $helper -ErrorAction SilentlyContinue)
        foreach ($proc in $lingering) {
            Write-Host "lingering uninstaller process: $($proc.ProcessName) (PID $($proc.Id))"
        }
        if (Test-Path $log) { Get-Content $log -ErrorAction SilentlyContinue | Write-Host }
        $lingering | Stop-Process -Force -ErrorAction SilentlyContinue
        Check $false "$name helper exited in time"
    }
    $p.ExitCode
}
function Wait-Until([scriptblock]$cond, [int]$seconds = 15) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        if (& $cond) { return $true }
        Start-Sleep -Milliseconds 250
    }
    [bool](& $cond)
}
function Start-BlockExit([string]$name) {
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $ctl stop $name 2>&1 | Out-String
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = 'Stop'
    }
    Write-Host "> deepworkctl stop $name`n$out"
    if ($code -eq 0) {
        return [pscustomobject]@{
            Name      = $name
            StartedAt = Get-Date
            Stopped   = $true
        }
    }
    Check ($out -match 'Exit ready') "deepworkctl stop $name starts exit cooldown"
    [pscustomobject]@{
        Name      = $name
        StartedAt = Get-Date
        Stopped   = $false
    }
}
function Complete-BlockExit(
    [psobject]$exit,
    [int]$CooldownSeconds = 30,
    [int]$PollTimeoutSeconds = 15
) {
    if ($exit.Stopped) { return }
    $name = $exit.Name
    $elapsed = [math]::Max(0.0, ((Get-Date) - $exit.StartedAt).TotalSeconds)
    $remaining = [int][math]::Max(0, [math]::Ceiling($CooldownSeconds - $elapsed))
    if ($remaining -gt 0) {
        Start-Sleep -Seconds $remaining
    }
    $state = @{ LastOut = '' }
    $tryStop = {
        $ErrorActionPreference = 'Continue'
        try {
            $state.LastOut = & $ctl stop $name 2>&1 | Out-String
            $ok = $LASTEXITCODE -eq 0
        } finally {
            $ErrorActionPreference = 'Stop'
        }
        $ok
    }
    $stopped = Wait-Until $tryStop $PollTimeoutSeconds
    if (-not $stopped -and $state.LastOut -match 'Exit ready') {
        Write-Host "note: exit cooldown for $name expired; waiting ${CooldownSeconds}s for fresh cooldown"
        if ($CooldownSeconds -gt 0) {
            Start-Sleep -Seconds $CooldownSeconds
        }
        $stopped = Wait-Until $tryStop $PollTimeoutSeconds
    }
    Check $stopped "deepworkctl stop $name succeeds after cooldown"
}
function Stop-Block([string]$name) {
    $exit = Start-BlockExit $name
    Complete-BlockExit $exit
}
# The mini-timer during a Focus Coach session.
function Save-MiniTimer([string]$name) {
    Ctl coach start 'Write the report' --tag writing 5 | Out-Null
    $shot = Join-Path $logs "$name.png"
    Remove-Item $shot -Force -ErrorAction SilentlyContinue
    $log = Join-Path $logs "$name.log"
    $env:DEEPWORK_DEBUG_MINI_SHOT = $shot
    $p = Start-Process (Join-Path $dir 'deepwork.exe') -PassThru -RedirectStandardError $log -RedirectStandardOutput "$log.out"
    $ended = $p.WaitForExit(60000)
    if (-not $ended) { $p.Kill() }
    Remove-Item Env:DEEPWORK_DEBUG_MINI_SHOT
    Get-Content $log -ErrorAction SilentlyContinue
    Check ($ended -and (Test-Path $shot)) "screenshot of $name"
    Check ((Ctl coach stop) -match 'Write the report') 'the Focus Coach session ends with its review'
}
# What a browser with the extension does: it keeps deepwork-daemon.exe running to
# talk to the service, and starts it again as soon as it ends.
$browserLoop = Join-Path $env:RUNNER_TEMP 'browser.ps1'
Set-Content -Encoding ascii $browserLoop @'
$start = [Diagnostics.ProcessStartInfo]::new($args[0], '--native-host chrome-extension://affbhkbblidmmbokjacjjbeglikdnmmf/')
$start.UseShellExecute = $false
$start.RedirectStandardInput = $true
$start.RedirectStandardOutput = $true
while ($true) {
    try { [Diagnostics.Process]::Start($start).WaitForExit() } catch { }
    Start-Sleep -Milliseconds 100
}
'@
function Get-BrowserHosts {
    @(Get-CimInstance Win32_Process -Filter "Name = 'deepwork-daemon.exe'" | Where-Object { $_.CommandLine -match '--native-host' })
}
function Start-Browser {
    $browser = Start-Process pwsh -ArgumentList '-NoProfile', '-File', $browserLoop, "`"$(Join-Path $dir 'deepwork-daemon.exe')`"" -PassThru -WindowStyle Hidden
    Check (Wait-Until { (Get-BrowserHosts).Count -gt 0 } 20) 'a browser with the extension runs'
    $browser
}
function Stop-Browser($browser) {
    $browser | Stop-Process -Force
    Get-BrowserHosts | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
}
function ServiceUp {
    for ($i = 0; $i -lt 40; $i++) {
        $s = Get-Service DeepWork -ErrorAction SilentlyContinue
        if ($s -and $s.Status -eq 'Running') {
            $ErrorActionPreference = 'Continue'
            & $ctl status *> $null
            $ok = $LASTEXITCODE -eq 0
            $ErrorActionPreference = 'Stop'
            if ($ok) { return $true }
        }
        Start-Sleep -Milliseconds 500
    }
    $false
}
function Get-DaemonProcesses {
    @(Get-CimInstance Win32_Process -Filter "Name='deepwork-daemon.exe'" -ErrorAction SilentlyContinue)
}
function Wait-DefenderReady([int]$TimeoutSeconds = 60) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    $startAttempted = $false
    while ($true) {
        $svc = Get-Service WinDefend -ErrorAction SilentlyContinue
        if ($svc -and $svc.Status -eq 'Running') {
            return $true
        }
        if ($svc -and $svc.Status -eq 'Stopped' -and -not $startAttempted) {
            Write-Host 'note: WinDefend service is stopped; attempting to start it'
            Start-Service WinDefend -ErrorAction SilentlyContinue
            $startAttempted = $true
        }
        if ((Get-Date) -ge $deadline) {
            $status = if ($svc) { $svc.Status } else { 'missing' }
            Write-Host "note: WinDefend service not ready after ${TimeoutSeconds}s (status: $status)"
            return $false
        }
        Start-Sleep -Seconds 2
    }
}
function Invoke-DefenderScan(
    [string]$Path,
    [int]$MaxAttempts = 4,
    [int[]]$RetryDelaysSeconds = @(5, 10, 20)
) {
    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        try {
            Start-MpScan -ScanType CustomScan -ScanPath $Path -ErrorAction Stop
            return
        } catch {
            $errType = if ($_.Exception) { $_.Exception.GetType().FullName } else { 'UnknownError' }
            Write-Host "note: Start-MpScan failed on attempt $attempt/$MaxAttempts ($($errType): $($_.Exception.Message)); falling back to MpCmdRun.exe"
        }

        $platformGlob = Join-Path $env:ProgramData 'Microsoft\Windows Defender\Platform\*\MpCmdRun.exe'
        $mpCmdRun = Get-ChildItem -Path $platformGlob -ErrorAction SilentlyContinue |
            Sort-Object -Property LastWriteTimeUtc, FullName -Descending |
            Select-Object -First 1 -ExpandProperty FullName
        if (-not $mpCmdRun) {
            $fallback = Join-Path $env:ProgramFiles 'Windows Defender\MpCmdRun.exe'
            if (Test-Path $fallback) {
                $mpCmdRun = $fallback
            }
        }
        Check ([bool]$mpCmdRun) "MpCmdRun.exe is available for Defender scan of $Path"

        $ErrorActionPreference = 'Continue'
        try {
            $out = & $mpCmdRun -Scan -ScanType 3 -File $Path 2>&1 | Out-String
            $code = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = 'Stop'
        }
        Write-Host "> $mpCmdRun -Scan -ScanType 3 -File $Path`n$out"

        if ($code -eq 0) {
            Check $true "Microsoft Defender scan of $Path (exit 0)"
            return
        }

        $isTransientRpc = $out -match '(0x800106ba|0x800706ba|RPC server is unavailable)'
        if (-not $isTransientRpc) {
            Check $false "Microsoft Defender scan of $Path (exit $code)"
            return
        }

        if ($attempt -lt $MaxAttempts) {
            $delay = if ($RetryDelaysSeconds.Count -gt 0) {
                $RetryDelaysSeconds[[math]::Min($attempt - 1, $RetryDelaysSeconds.Count - 1)]
            } else {
                5
            }
            Write-Host "note: MpCmdRun.exe hit transient RPC error on attempt $attempt/$MaxAttempts (exit $code); waiting ${delay}s and checking WinDefend before retry"
            if ($delay -gt 0) { Start-Sleep -Seconds $delay }
            Wait-DefenderReady | Out-Null
            continue
        }

        if ($env:TEMP) {
            $mpLog = Join-Path $env:TEMP 'MpCmdRun.log'
            if (Test-Path $mpLog) {
                Write-Host "note: tail of $mpLog"
                Get-Content -Path $mpLog -Tail 40 -ErrorAction SilentlyContinue | Write-Host
            }
        }
        Check $false "Microsoft Defender scan of $Path failed after $MaxAttempts attempts due to transient RPC error (exit $code)"
        return
    }
}

Check ((Install $Setup 'install') -eq 0) 'the installer succeeds'
Check (ServiceUp) 'the service runs and answers'
$svc = Get-CimInstance Win32_Service -Filter "Name='DeepWork'"
Check ($svc.StartMode -eq 'Auto' -and $svc.StartName -eq 'LocalSystem') 'service starts with Windows, as SYSTEM'
Check ((sc.exe qfailure DeepWork | Out-String) -match 'RESTART') 'service restarts after a crash'
Check ((Get-ItemProperty $uninstallKey).DisplayVersion -eq $version) "Settings > Apps lists DeepWork $version"
Check ([Environment]::GetEnvironmentVariable('Path', 'Machine') -split ';' -contains $dir) 'deepworkctl is on the PATH'
Check ((& $ctl --version) -match [regex]::Escape($version)) 'deepworkctl --version'
Check ((& (Join-Path $dir 'deepwork-semantic.exe') --version) -match [regex]::Escape($version)) 'deepwork-semantic --version'
foreach ($exe in 'deepwork.exe', 'deepwork-daemon.exe', 'deepworkctl.exe', 'deepwork-semantic.exe') {
    $info = (Get-Item (Join-Path $dir $exe)).VersionInfo
    Check ($info.ProductVersion -eq $version -and $info.ProductName -eq 'DeepWork') "$exe has version information"
    # Two would mean that Windows may go by the compiler's.
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes((Join-Path $dir $exe)))
    $manifests = [regex]::Matches($text, '(?s)<assembly\s[^>]*urn:schemas-microsoft-com:asm\.v1.*?</assembly>')
    Check ($manifests.Count -eq 1 -and $manifests[0].Value -match 'longPathAware') "$exe has our manifest and no other ($($manifests.Count))"
}
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
Check ((Get-Content "$data\config.json" -Raw) -match [regex]::Escape($me)) 'the installing user may control DeepWork (full SID)'
Check (Test-Path (Join-Path $dir 'LICENSE')) 'license installed'
foreach ($file in 'manifest.json', 'block.html', 'popup.html', 'tokens.css', 'src\background.js') {
    foreach ($folder in 'browser-extension', 'browser-extension-firefox') {
        Check (Test-Path (Join-Path $dir "$folder\$file")) "browser extension installed: $folder\$file"
    }
}
Check ((Get-Content (Join-Path $dir 'browser-extension-firefox\manifest.json') -Raw) -match '"gecko"') "Firefox's extension has its own manifest"
$nativeHostKeys = 'Google\Chrome', 'Chromium', 'Microsoft\Edge', 'Mozilla' | ForEach-Object { "HKLM:\Software\$_\NativeMessagingHosts\io.github.ichbinstudent.deepwork" }
foreach ($key in $nativeHostKeys) {
    $file = (Get-ItemProperty $key -ErrorAction SilentlyContinue).'(default)'
    Check ($file -and (Test-Path (Join-Path $dir (Get-Content $file -Raw | ConvertFrom-Json).path))) "browser extension connection registered: $key"
}
$storeExtension = [regex]::Match((Get-Content windows/deepwork.iss -Raw), '#define StoreExtension "(\w*)"').Groups[1].Value
$extensionLists = 'Google\Chrome', 'BraveSoftware\Brave' | ForEach-Object { "HKLM:\Software\Policies\$_\ExtensionInstallForcelist" }
if ($storeExtension) {
    foreach ($key in $extensionLists) {
        Check ((Get-ItemProperty $key -ErrorAction SilentlyContinue).'7301' -like "$storeExtension;*") "browser adds the extension: $key"
    }
}
# Signed packages: every program we build, the installer and the uninstaller.
if ((Get-AuthenticodeSignature $Setup).SignerCertificate) {
    foreach ($exe in 'deepwork.exe', 'deepwork-daemon.exe', 'deepworkctl.exe', 'deepwork-semantic.exe', 'unins000.exe') {
        Check ([bool](Get-AuthenticodeSignature (Join-Path $dir $exe)).SignerCertificate) "$exe is signed"
    }
} else {
    Write-Host 'note: this installer is not signed'
}
Check (Test-Path (Join-Path $programs 'DeepWork.lnk')) 'Start menu shortcut'
Check ((New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $programs 'StartUp\DeepWork.lnk')).Arguments -eq '--background') 'starts in the tray at sign-in'

# Prepare and start the app-blocking test processes before the website-block
# assertions so their aging past the 10-second YOUNG threshold overlaps.
Write-Host "test runs in session $((Get-Process -Id $PID).SessionId)"
$apps = Join-Path $env:RUNNER_TEMP 'apps'
New-Item -ItemType Directory -Force $apps | Out-Null
foreach ($name in 'blockme', 'keepme') { Copy-Item "$env:SystemRoot\System32\PING.EXE" "$apps\$name.exe" }
function Start-Pinger([string]$name) {
    Start-Process "$apps\$name.exe" -ArgumentList '-n', '600', '127.0.0.1' -WindowStyle Hidden -PassThru
}
# A window that says in a file when it is asked to close.
$asked = Join-Path $apps 'asked.txt'
$shown = Join-Path $apps 'shown.txt'
# Not a console program: closing its console would end it without asking.
if ($WindowedExe -and (Test-Path $WindowedExe)) {
    Copy-Item $WindowedExe "$apps\windowed.exe"
} else {
    $source = Join-Path $apps 'windowed.cs'
    @"
using System;
using System.IO;
using System.Windows.Forms;
static class Program {
    [STAThread]
    static void Main(string[] args) {
        var f = new Form { Text = "deepwork-e2e-window" };
        f.Shown += (s, e) => File.WriteAllText(args[0], "shown");
        f.FormClosing += (s, e) => File.WriteAllText(args[1], "asked");
        Application.Run(f);
    }
}
"@ | Set-Content $source
    $csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    if (Test-Path $csc) {
        & $csc /nologo /target:winexe /r:System.Windows.Forms.dll "/out:$apps\windowed.exe" $source
    } else {
        & "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command "Add-Type -Path '$source' -ReferencedAssemblies System.Windows.Forms -OutputAssembly '$apps\windowed.exe' -OutputType WindowsApplication"
    }
}
Check (Test-Path "$apps\windowed.exe") 'the window program is built'
function Start-Window([string]$shownFile = $shown, [string]$askedFile = $asked) {
    Remove-Item $shownFile, $askedFile -ErrorAction SilentlyContinue
    $p = Start-Process "$apps\windowed.exe" -ArgumentList "`"$shownFile`"", "`"$askedFile`"" -PassThru
    for ($i = 0; $i -lt 300 -and -not (Test-Path $shownFile); $i++) { Start-Sleep -Milliseconds 200 }
    Write-Host "window shown: $(Test-Path $shownFile), after $([math]::Round($i * 0.2, 1)) s"
    $p
}
$open = Start-Window $shown $asked
$running = Start-Pinger 'blockme'
$keep = Start-Pinger 'keepme'
$agedStart = Get-Date

$out = Ctl status
Check ($out -match 'No blocks yet') 'status answers'
Save-MiniTimer 'mini-timer-coach'
$online = (FindsRecord 'example.com') -and (CanConnect '1.1.1.1')
Write-Host "DNS and 1.1.1.1 can be reached: $online"
$out = Ctl add Test --lock none list:gambling example.com
Check ($out -match 'deepworkctl start Test') 'add suggests the name'
Ctl start Test 5 | Out-Null
Wait-Until {
    ((Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.com') -and ((Blocklist) -contains 'example.com')
} 15 | Out-Null
Check ((Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.com') 'hosts file blocks example.com'
Check ((Blocklist) -contains 'example.com') 'Chrome blocklist has example.com'
Check ((HiddenNames) -contains 'www.example.com') 'lookups around the hosts file are refused'
if ($online) {
    Check (Wait-Until { -not (FindsRecord 'example.com') } 10) 'DNS records of example.com are not found'
    Check (Wait-Until { FindsRecord 'example.org' } 10) 'other DNS records are found'
}
Check (-not (CanConnect '1.1.1.1') -and -not (CanConnect '9.9.9.9')) 'encrypted DNS servers cannot be reached'
Check ((Get-ItemProperty $chrome).DnsOverHttpsMode -eq 'off') "Chrome's secure DNS is off"
Check ((Get-Acl $data).Owner -match 'Administrators|S-1-5-32-544') 'data folder belongs to administrators'
Check ((Get-Content "$data\deepwork.log" -Raw) -match 'service started') 'the service writes a readable log'
Check ((Get-Content "$data\state\config.json" -Raw) -match 'example.com') 'administrators can read the state'

# Apps: closed while a block is on, asked to close first if they were open
# for a while, and other programs left alone.
# The service's helper for asking, by itself (uses separate marker files so
# the aged $open window keeps its own shown/asked state).
$helperShown = Join-Path $apps 'helper-shown.txt'
$helperAsked = Join-Path $apps 'helper-asked.txt'
$helperWin = Start-Window $helperShown $helperAsked
$took = Measure-Command { & "$dir\deepwork-daemon.exe" --close-windows $helperWin.Id | Out-Host }
Write-Host "the helper took $([int]$took.TotalMilliseconds) ms"
Check ($helperWin.WaitForExit(10000)) 'the helper closes a window'
Check (Test-Path $helperAsked) 'it asks'
$uac = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System').EnableLUA
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole('Administrators')
Write-Host "UAC: $uac, administrator: $admin"
try { query session } catch { Write-Host 'query session is not available' }
# Wait only until the aged processes pass the 10-second YOUNG threshold.
Wait-Until { ((Get-Date) - $agedStart).TotalSeconds -ge 10.5 } 15 | Out-Null
Check (-not $open.HasExited -and -not $running.HasExited) 'the test programs run'
$out = Ctl add Apps --lock none app:blockme app:windowed.exe
Ctl start Apps 5 | Out-Null
Check ($running.WaitForExit(20000)) 'a running program is closed'
Check ($open.WaitForExit(15000)) 'a program with a window is closed'
Check (Test-Path $asked) 'it was asked to close first'
$again = Start-Pinger 'blockme'
Check ($again.WaitForExit(5000)) 'a blocked program is closed when it starts'
Check (-not $keep.HasExited) 'another program keeps running'
Stop-Process -Id $keep.Id -Force

# Microsoft Defender, where the runner has it running: nothing of ours is
# flagged, and it leaves the blocks in the hosts file alone.
if ($Fast) {
    Write-Host 'note: skipping Microsoft Defender scan in fast PR mode'
} else {
    $defender = Get-MpComputerStatus -ErrorAction SilentlyContinue
    if ($defender -and $defender.AntivirusEnabled -and $defender.RealTimeProtectionEnabled) {
        Update-MpSignature -ErrorAction SilentlyContinue
        Wait-DefenderReady | Out-Null
        Invoke-DefenderScan $dir
        Invoke-DefenderScan $Setup
        $found = @(Get-MpThreatDetection -ErrorAction SilentlyContinue)
        $found | Format-List | Out-String | Write-Host
        Check ($found.Count -eq 0) 'Microsoft Defender finds nothing in DeepWork'
        Wait-Until { -not ((Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.com') } 2 | Out-Null
        Check ((Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.com') 'the hosts file still blocks after the scan'
    } else {
        Write-Host "note: Microsoft Defender isn't running on this runner"
    }
}

# Arm both exit cooldowns after the Defender scan so their 30-second countdowns
# overlap with the independent GUI, app picker, FPS, and crash-restart checks.
$appsExit = Start-BlockExit 'Apps'
$testExit = Start-BlockExit 'Test'

# The app, from the installed copy (MSYS2 isn't on the PATH here, so the
# bundle must be complete). Render every page in one launch.
$shots = Join-Path $env:RUNNER_TEMP 'shots'
New-Item -ItemType Directory -Force $shots | Out-Null
$pages = @('focus', 'coach', 'freeze', 'stats', 'settings')
foreach ($page in $pages) {
    Remove-Item (Join-Path $shots "$page.png") -Force -ErrorAction SilentlyContinue
}
$env:DEEPWORK_DEBUG_PAGES = $pages -join ','
$env:DEEPWORK_DEBUG_SHOT = $shots
$env:DEEPWORK_DEBUG_SIZE = '1000x760'
$log = Join-Path $shots 'pages.log'
$p = Start-Process (Join-Path $dir 'deepwork.exe') -PassThru `
    -RedirectStandardError $log -RedirectStandardOutput "$log.out"
if (-not $p.WaitForExit(60000)) {
    Save-Screen (Join-Path $shots 'desktop-pages.png')
    $p.Kill()
    Get-Content $log, "$log.out" -ErrorAction SilentlyContinue
    Check $false "the app rendered $($pages -join ', ') in time"
}
Get-Content $log -ErrorAction SilentlyContinue
Check ($p.ExitCode -eq 0) "the app exited cleanly after rendering $($pages -join ', ')"
foreach ($page in $pages) {
    Check (Test-Path (Join-Path $shots "$page.png")) "screenshot of $page"
}
# The ARM runner's session sits on Windows' first sign-in (privacy) screen,
# where the notification area refuses icons; check it on x64 only.
$added = (Get-Content $log -Raw) -match 'tray icon added'
if ($env:RUNNER_ARCH -eq 'ARM64') {
    Write-Host "tray icon: $(if ($added) { 'added' } else { 'not checked on this runner' })"
} else {
    Check $added 'tray icon'
}
Remove-Item Env:DEEPWORK_DEBUG_PAGES, Env:DEEPWORK_DEBUG_SHOT, Env:DEEPWORK_DEBUG_SIZE
Save-MiniTimer 'mini-timer-block-and-coach'

# The app picker.
$env:DEEPWORK_DEBUG_OPEN = 'apps'
$env:DEEPWORK_DEBUG_SHOT = Join-Path $shots 'apps.png'
$log = Join-Path $shots 'apps.log'
$notepad = Start-Process notepad.exe -PassThru
Wait-Until { @(Get-Process -Name notepad -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }).Count -gt 0 } 4 | Out-Null
$p = Start-Process (Join-Path $dir 'deepwork.exe') -PassThru -RedirectStandardError $log -RedirectStandardOutput "$log.out"
Check ($p.WaitForExit(60000)) 'the app picker opens'
Get-Content $log
$text = Get-Content $log -Raw
Check ($text -match 'installed apps \((\d+)\)' -and [int]$Matches[1] -ge 5) 'it lists installed apps'
if ($env:RUNNER_ARCH -ne 'ARM64') {
    Check ($text -match 'running apps \(\d+\):.*notepad') 'it lists running apps'
}
Stop-Process -Name notepad -Force -ErrorAction SilentlyContinue
Remove-Item Env:DEEPWORK_DEBUG_OPEN, Env:DEEPWORK_DEBUG_SHOT

# Frame rate with Windows' default timer and with the 1 ms timer the app asks
# for (informational: the runners have no GPU and no real display).
if (-not $Fast) {
    foreach ($mode in 'default', 'fine') {
        $env:DEEPWORK_DEBUG_FPS = '1'
        if ($mode -eq 'default') { $env:DEEPWORK_COARSE_TIMER = '1' } else { Remove-Item Env:DEEPWORK_COARSE_TIMER -ErrorAction SilentlyContinue }
        $log = Join-Path $shots "fps-$mode.log"
        $p = Start-Process (Join-Path $dir 'deepwork.exe') -PassThru -RedirectStandardError $log -RedirectStandardOutput "$log.out"
        if (-not $p.WaitForExit(60000)) { $p.Kill() }
        Write-Host "frame rate, $mode timer: $((Get-Content $log -ErrorAction SilentlyContinue | Select-String '^fps:') -join ' ')"
    }
    Remove-Item Env:DEEPWORK_DEBUG_FPS, Env:DEEPWORK_COARSE_TIMER -ErrorAction SilentlyContinue
}

# A crashed (or killed) service comes back by itself, and its persistent
# --session-guard helper(s) exit with it (via Job Object / stdin EOF) and
# respawn under the new service process.
$beforeProcs = Get-DaemonProcesses
$beforePids = @($beforeProcs | ForEach-Object ProcessId)
$beforeServicePids = @($beforeProcs | Where-Object { $_.SessionId -eq 0 -and $_.CommandLine -match '(^|\s)--service(\s|$)' } | ForEach-Object ProcessId)
Check ($beforeServicePids.Count -eq 1) 'one service process before simulated crash'
Stop-Process -Id $beforeServicePids -Force
$oldExited = Wait-Until {
    @(Get-DaemonProcesses | Where-Object { $_.ProcessId -in $beforePids }).Count -eq 0
} 10
if (-not $oldExited) {
    Get-DaemonProcesses | Format-Table ProcessId, ParentProcessId, SessionId, CommandLine -AutoSize | Out-String | Write-Host
}
Check $oldExited 'old service and --session-guard helper(s) exit after crash'
Check (ServiceUp) 'the service restarts after being killed'
$restartedSvc = Get-CimInstance Win32_Service -Filter "Name='DeepWork'"
$afterProcs = Get-DaemonProcesses
$serviceProcs = @($afterProcs | Where-Object { $_.SessionId -eq 0 -and $_.CommandLine -match '(^|\s)--service(\s|$)' })
$guardProcs = @($afterProcs | Where-Object { $_.SessionId -ne 0 -and $_.CommandLine -match '(^|\s)--session-guard(\s|$)' })
$knownPids = @($serviceProcs | ForEach-Object ProcessId) + @($guardProcs | ForEach-Object ProcessId)
$unexpectedProcs = @($afterProcs | Where-Object { $_.ProcessId -notin $knownPids })
if ($serviceProcs.Count -ne 1 -or $unexpectedProcs.Count -ne 0) {
    $afterProcs | Format-Table ProcessId, ParentProcessId, SessionId, CommandLine -AutoSize | Out-String | Write-Host
}
Check ($serviceProcs.Count -eq 1 -and $serviceProcs[0].ProcessId -eq $restartedSvc.ProcessId) 'only one service process (Session 0)'
Check ($unexpectedProcs.Count -eq 0) 'no unexpected deepwork-daemon processes'
$servicePid = $serviceProcs[0].ProcessId
$mySession = (Get-Process -Id $PID).SessionId
if ($mySession -ne 0) {
    $guardReady = Wait-Until {
        @(Get-DaemonProcesses | Where-Object {
            $_.SessionId -eq $mySession -and
            $_.ParentProcessId -eq $servicePid -and
            $_.CommandLine -match '(^|\s)--session-guard(\s|$)'
        }).Count -eq 1
    } 10
    $afterProcs = Get-DaemonProcesses
    $guardProcs = @($afterProcs | Where-Object { $_.SessionId -ne 0 -and $_.CommandLine -match '(^|\s)--session-guard(\s|$)' })
    if (-not $guardReady) {
        $afterProcs | Format-Table ProcessId, ParentProcessId, SessionId, CommandLine -AutoSize | Out-String | Write-Host
    }
    Check $guardReady "one --session-guard helper running in session $mySession for the restarted service"
}
$uniqueGuardSessions = @($guardProcs | Select-Object -ExpandProperty SessionId -Unique)
$allGuardsOwnedByService = (@($guardProcs | Where-Object { $_.ParentProcessId -ne $servicePid }).Count -eq 0)
if (-not $allGuardsOwnedByService -or $uniqueGuardSessions.Count -ne $guardProcs.Count) {
    $afterProcs | Format-Table ProcessId, ParentProcessId, SessionId, CommandLine -AutoSize | Out-String | Write-Host
}
Check ($allGuardsOwnedByService -and $uniqueGuardSessions.Count -eq $guardProcs.Count) 'at most one --session-guard helper per user session, owned by the service'

Complete-BlockExit $appsExit
$after = Start-Pinger 'blockme'
Wait-Until { $after.HasExited } 2 | Out-Null
Check (-not $after.HasExited) 'the program runs after the block'
Stop-Process -Id $after.Id -Force

Complete-BlockExit $testExit
Wait-Until {
    -not ((Get-Content $hosts -Raw) -match 'example\.com') -and -not ((Blocklist) -contains 'example.com')
} 10 | Out-Null
Check (-not ((Get-Content $hosts -Raw) -match 'example\.com')) 'hosts file is clean again'
Check (-not ((Blocklist) -contains 'example.com')) 'Chrome blocklist is clean again'
Check (-not (HiddenNames)) 'no lookups are refused any more'
if ($online) {
    Check (Wait-Until { FindsRecord 'example.com' } 10) 'DNS records of example.com are found again'
    Check (Wait-Until { CanConnect '1.1.1.1' } 10) 'encrypted DNS servers can be reached again'
}
if (-not $chromeBefore) { Check (-not (Test-Path $chrome)) "Chrome's policy key is gone" }

# Sync over a folder. A second place for what sync remembers stands for a second
# computer (with the same service).
$shared = Join-Path $env:TEMP 'deepwork-e2e-sync'
$otherHome = Join-Path $env:TEMP 'deepwork-e2e-other'
Remove-Item -Recurse -Force $shared, $otherHome -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $shared | Out-Null
Ctl sync setup $shared | Out-Null
$code = (Ctl sync code).Trim()
Check ($code -match '^([0-9A-Z]{5}-){5}[0-9A-Z]{5}$') 'sync has a code for the next computer'
$env:DEEPWORK_SYNC_HOME = $otherHome
$ErrorActionPreference = 'Continue'
$out = $code | & $ctl sync setup --join $shared 2>&1 | Out-String
$joined = $LASTEXITCODE -eq 0
$ErrorActionPreference = 'Stop'
Write-Host "> deepworkctl sync setup --join`n$out"
Check ($joined -and $out -match 'Synced with') 'the next computer joins with the code'
$files = @(Get-ChildItem (Join-Path $shared 'DeepWork Sync') -Filter '*.dwsync')
Check ($files.Count -eq 4) 'each computer has two files in the folder'
$readable = @($files | Where-Object { [IO.File]::ReadAllText($_.FullName) -match 'example\.com|computer' })
Check ($readable.Count -eq 0) 'the files are encrypted'
Ctl sync off --yes | Out-Null
Remove-Item Env:DEEPWORK_SYNC_HOME
Check ((Ctl sync now) -match 'No other computer') 'a computer that turned sync off is gone'
Ctl sync off --yes | Out-Null
$files = @(Get-ChildItem (Join-Path $shared 'DeepWork Sync') -Filter '*.dwsync')
Check ($files.Count -eq 0) 'turning sync off leaves no files behind'
Check ((Ctl status) -match 'Test') 'the blocks stay without sync'
Remove-Item -Recurse -Force $shared, $otherHome -ErrorAction SilentlyContinue

# Updating keeps blocks and a running lock. Use a random lock so it locks
# immediately (strict blocks require --yes and have a 60s undo grace window).
Ctl add Locked --lock random example.org | Out-Null
Ctl start Locked 5 | Out-Null
Wait-Until { (Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.org' } 10 | Out-Null
# The app has turned notifications off for the block. The installer asks it to
# quit, which turns them on again.
$settings = Join-Path $env:LOCALAPPDATA 'deepwork\settings.json'
New-Item -ItemType Directory -Force (Split-Path $settings) | Out-Null
Set-Content -Encoding ascii $settings '{"dnd":{"enabled":true}}'
$toastKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings'
function Toasts { (Get-ItemProperty $toastKey -ErrorAction SilentlyContinue).NOC_GLOBAL_SETTING_TOASTS_ENABLED }
$p = Start-Process (Join-Path $dir 'deepwork.exe') -ArgumentList '--background' -PassThru
Check (Wait-Until { (Toasts) -eq 0 } 30) 'the app turns notifications off during a block'
$browser = Start-Browser
Check ((Install $Setup 'update') -eq 0) 'installing again (update) succeeds while a browser runs'
Check $p.HasExited 'the installer closes the app'
Check (Wait-Until { (Get-BrowserHosts).Count -gt 0 } 20) 'the browser finds DeepWork again after the update'
Check (-not (Test-Path (Join-Path $dir 'deepwork-daemon-old.exe'))) 'the update leaves nothing behind'
Stop-Browser $browser
Check ((Toasts) -eq 1) 'notifications are back on after the update'
Check (ServiceUp) 'the service runs after the update'
$ErrorActionPreference = 'Continue'; & $ctl locked; $locked = $LASTEXITCODE -eq 0; $ErrorActionPreference = 'Stop'
Check $locked 'the block is still locked after the update'
Check ((Ctl status) -match 'Test') 'blocks are kept'
Wait-Until { (Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.org' } 10 | Out-Null
Check ((Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.org') 'still blocking after the update'

# Locked: no uninstall.
Uninstall @() | Out-Null
Check (Test-Path $ctl) 'uninstall is refused while a block is locked'
Check (ServiceUp) 'the service still runs'

# Forget the locked block (the test can't wait for it), then uninstall.
sc.exe failure DeepWork reset= 0 actions= '""' | Out-Null
function Stop-DeepWork {
    for ($i = 0; $i -lt 40; $i++) {
        if ((Get-Service DeepWork).Status -eq 'Stopped') { return $true }
        sc.exe stop DeepWork | Out-Null
        Start-Sleep -Milliseconds 500
    }
    sc.exe queryex DeepWork | Write-Host
    $false
}
Check (Stop-DeepWork) 'the service stops'
$stoppedCleanly = Wait-Until { (Get-DaemonProcesses).Count -eq 0 } 10
if (-not $stoppedCleanly) {
    Get-DaemonProcesses | Format-Table ProcessId, ParentProcessId, SessionId, CommandLine -AutoSize | Out-String | Write-Host
}
Check $stoppedCleanly 'service and --session-guard processes exit cleanly on stop'
Remove-Item "$data\state\config.json"
Remove-Item "$data\state\runtime.json"
Remove-Item "$data\state\config.json.bak" -ErrorAction SilentlyContinue
Remove-Item "$data\state\runtime.json.bak" -ErrorAction SilentlyContinue
Remove-Item "$data\state\state.json" -ErrorAction SilentlyContinue
Remove-Item "$data\state\state.json.bak" -ErrorAction SilentlyContinue
Start-Service DeepWork
Check (ServiceUp) 'the service runs without the lock'
# The uninstaller starts a stopped service to ask it about locks.
Check (Stop-DeepWork) 'the service stops again'
$browser = Start-Browser
Uninstall @('/PURGE=1') | Out-Null
Stop-Browser $browser
Check (-not (Test-Path $ctl)) 'programs removed'
Check (-not (Test-Path (Join-Path $dir 'deepwork-daemon*.exe'))) 'programs removed while a browser runs'
Check (-not (Test-Path $data)) 'data removed (/PURGE=1)'
Check (-not (Get-Service DeepWork -ErrorAction SilentlyContinue)) 'service removed'
$noLingeringDaemons = Wait-Until { (Get-DaemonProcesses).Count -eq 0 } 5
if (-not $noLingeringDaemons) {
    Get-DaemonProcesses | Format-Table ProcessId, ParentProcessId, SessionId, CommandLine -AutoSize | Out-String | Write-Host
}
Check $noLingeringDaemons 'no deepwork-daemon or --session-guard processes left after uninstall'
Check (-not (Test-Path $uninstallKey)) 'Settings > Apps entry removed'
Check (-not ($nativeHostKeys | Where-Object { Test-Path $_ })) 'browser extension connection removed'
Check (-not ($extensionLists | Where-Object { Test-Path $_ })) 'browsers no longer add the extension'
Check (-not (Test-Path (Join-Path $programs 'DeepWork.lnk'))) 'Start menu shortcut removed'
Check (-not (Test-Path (Join-Path $programs 'StartUp\DeepWork.lnk'))) 'sign-in shortcut removed'
$hostsClean = Wait-Until {
    try {
        $content = Get-Content $hosts -Raw -ErrorAction Stop
        if ($null -eq $content) { return $true }
        -not ($content -match 'example\.(com|org)')
    } catch {
        $false
    }
} 15
if (-not $hostsClean) {
    Write-Host 'hosts file still contains blocked entries after uninstall:'
    try {
        $matchingLines = @(Get-Content $hosts -ErrorAction Stop | Select-String 'example\.(com|org)')
        if ($matchingLines.Count -gt 0) {
            $matchingLines | ForEach-Object { Write-Host "  $($_.LineNumber): $($_.Line)" }
        } else {
            Write-Host '  (no matching lines found)'
        }
    } catch {
        Write-Host "  (could not read hosts file: $($_.Exception.Message))"
    }
    $uninstallLog = Join-Path $logs "uninstall-$script:uninstallCount.log"
    if (-not (Test-Path $uninstallLog)) {
        $uninstallLog = Get-ChildItem -Path $logs -Filter 'uninstall-*.log' -ErrorAction SilentlyContinue |
            Sort-Object -Property LastWriteTimeUtc, FullName -Descending |
            Select-Object -First 1 -ExpandProperty FullName
    }
    if ($uninstallLog -and (Test-Path $uninstallLog)) {
        Write-Host "latest uninstall log ($uninstallLog):"
        Get-Content $uninstallLog -ErrorAction SilentlyContinue | Write-Host
    } else {
        Write-Host "note: no uninstall log found in $logs"
    }
}
Check (-not ((Get-Content $hosts -Raw) -match 'example\.(com|org)')) 'hosts file clean'
Check (-not (HiddenNames)) 'name lookup rules removed'
Check (-not ([Environment]::GetEnvironmentVariable('Path', 'Machine') -split ';' -contains $dir)) 'PATH cleaned'

# Update from the latest release, which is what people have.
$releases = 'https://github.com/ichbinstudent/DeepWork/releases'
$arch = if ($env:RUNNER_ARCH -eq 'ARM64') { 'arm64' } else { 'x64' }
$latest = (Invoke-WebRequest "$releases/latest" -Method Head -MaximumRetryCount 3 -RetryIntervalSec 2).BaseResponse.RequestMessage.RequestUri
$release = ($latest.AbsolutePath -split '/v')[-1]
Write-Host "The latest release is $release"
$published = Join-Path $env:RUNNER_TEMP 'release-setup.exe'
Invoke-WebRequest "$releases/download/v$release/deepwork-$release-windows-$arch-setup.exe" -OutFile $published -MaximumRetryCount 3 -RetryIntervalSec 2
Check ((Install $published 'install-release') -eq 0) "the installer of $release succeeds"
Check (ServiceUp) "the service of $release runs"
Check ((& $ctl --version) -match [regex]::Escape($release)) "deepworkctl --version says $release"
Ctl add Test --lock none list:social example.com app:blockme | Out-Null
Ctl add Locked --lock random example.org | Out-Null
Ctl start Locked 30 | Out-Null
$p = Start-Process (Join-Path $dir 'deepwork.exe') -ArgumentList '--background' -PassThru
Wait-Until { (Get-Process -Id $p.Id -ErrorAction SilentlyContinue).Threads.Count -gt 5 } 10 | Out-Null
$browser = Start-Browser
Check ((Install $Setup 'update-release') -eq 0) "updating from $release succeeds while a browser runs"
Check $p.HasExited "the installer closes the app of $release"
Stop-Browser $browser
Check (ServiceUp) "the service runs after the update from $release"
Check ((& $ctl --version) -match [regex]::Escape($version)) "deepworkctl --version says $version"
Check ((Get-ItemProperty $uninstallKey).DisplayVersion -eq $version) "Settings > Apps lists DeepWork $version"
$ErrorActionPreference = 'Continue'; & $ctl locked; $locked = $LASTEXITCODE -eq 0; $ErrorActionPreference = 'Stop'
Check $locked "the lock is kept through the update from $release"
$out = Ctl status --json
foreach ($part in 'example.com', 'social', 'example.org', 'blockme') {
    Check ($out -match [regex]::Escape($part)) "$part is kept through the update from $release"
}
Ctl start Test 5 | Out-Null
Wait-Until { (Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.com' } 10 | Out-Null
Check ((Get-Content $hosts -Raw) -match '0\.0\.0\.0\s+example\.com') "a block from $release starts"
Save-MiniTimer 'mini-timer-after-update'
$log = Get-Content "$data\deepwork.log" -Raw
Check (-not ($log -match 'panicked at')) 'the service had no crash'
Write-Host 'All Windows end-to-end checks passed.' -ForegroundColor Green
