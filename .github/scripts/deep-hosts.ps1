# Temporary: which hosts entry keeps Firefox away from a site?
$ErrorActionPreference = 'Continue'
$hosts = "$env:windir\System32\drivers\etc\hosts"; $orig = Get-Content $hosts -Raw
$ff = "$env:ProgramFiles\Mozilla Firefox\firefox.exe"; "firefox $((Get-Item $ff).VersionInfo.ProductVersion)"
$names = 'example.com', 'www.example.com', 'discord.com', 'www.youtube.com'
foreach ($a in @('none'), @('0.0.0.0'), @('0.0.0.0', '::'), @('127.0.0.1'), @('127.0.0.1', '::1'), @('0.0.0.1'), @('255.255.255.255'), @('240.0.0.1'), @('192.0.2.1'), @('::')) {
    "======== $($a -join ' + ')"
    $t = $orig + "`r`n"; if ($a[0] -ne 'none') { foreach ($n in $names) { foreach ($x in $a) { $t += "$x $n`r`n" } } }
    [IO.File]::WriteAllText($hosts, $t); ipconfig /flushdns | Out-Null; Start-Sleep 1
    foreach ($n in 'example.com', 'www.youtube.com') {
        $w = [Diagnostics.Stopwatch]::StartNew(); try { $r = ([Net.Dns]::GetHostAddresses($n) | ForEach-Object ToString) -join ' ' } catch { $r = $_.Exception.InnerException.Message }; "  lookup $n : $r ($($w.ElapsedMilliseconds) ms)"
    }
    $w = [Diagnostics.Stopwatch]::StartNew(); $r = curl.exe -s -o NUL -m 20 -w '%{http_code} %{remote_ip}' https://example.com/ 2>&1; "  curl: $r exit $LASTEXITCODE ($($w.ElapsedMilliseconds) ms)"
    $prof = "$env:RUNNER_TEMP\ff-$(New-Guid)"; New-Item -ItemType Directory $prof | Out-Null
    'user_pref("browser.shell.checkDefaultBrowser", false);', 'user_pref("datareporting.policy.dataSubmissionEnabled", false);', 'user_pref("network.http.http3.disable_when_third_party_roots_found", false);' | Set-Content "$prof\user.js"
    $p = Start-Process $ff -ArgumentList '--headless', '--no-remote', '--profile', $prof, '--remote-debugging-port', '9333', 'about:blank' -PassThru; Start-Sleep 9
    node "$PSScriptRoot\deep-hosts.mjs" https://example.com/ https://www.example.com/ https://discord.com/ https://www.youtube.com/ http://example.com/
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 2
}
[IO.File]::WriteAllText($hosts, $orig)
exit 0
