# Temporary: what does a running Firefox remember when a block starts?
param([string]$Setup)
$ErrorActionPreference = 'Continue'
$out = "$env:RUNNER_TEMP\deep"; New-Item -ItemType Directory -Force $out | Out-Null
Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 4; Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force
$ctl = "$env:ProgramFiles\DeepWork\deepworkctl.exe"; $fx = "$PSScriptRoot\deep-fx.mjs"; $env:NODE_NO_WARNINGS = '1'
function Now([string]$what) { "$([DateTime]::UtcNow.ToString('HH:mm:ss.f')) $what" }
function Firefox([string]$name) {
    Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 2
    $prof = "$env:RUNNER_TEMP\ff-$name"; New-Item -ItemType Directory $prof | Out-Null
    'user_pref("browser.shell.checkDefaultBrowser", false);', 'user_pref("datareporting.policy.dataSubmissionEnabled", false);', 'user_pref("network.http.http3.disable_when_third_party_roots_found", false);' | Set-Content "$prof\user.js"
    $env:MOZ_LOG = 'timestamp,nsHostResolver:5'; $env:MOZ_LOG_FILE = "$out\$name"
    Start-Process "$env:ProgramFiles\Mozilla Firefox\firefox.exe" -ArgumentList '--headless', '--no-remote', '--profile', $prof, '--remote-debugging-port', '9333', 'about:blank'; Start-Sleep 12
}
& $ctl add Web --lock none example.com discord.com www.youtube.com
$urls = 'https://example.com/', 'https://discord.com/', 'https://www.youtube.com/'
Now 'Firefox runs, no page visited yet'; Firefox idle; Now 'the block starts'; & $ctl start Web 30; Start-Sleep 6; node $fx 25 @urls
& $ctl stop Web; Start-Sleep 32; & $ctl stop Web; & $ctl status
Now 'Firefox visits the pages'; Firefox visited; node $fx 2 @urls; Now 'the block starts'; & $ctl start Web 30; node $fx 430 @urls; Now 'end'
Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force; Get-ChildItem $out
exit 0
