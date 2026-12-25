# Temporary: which hosts entry keeps a running Firefox away from a site?
param([string]$Setup)
$ErrorActionPreference = 'Continue'
$out = "$env:RUNNER_TEMP\deep"; New-Item -ItemType Directory -Force $out | Out-Null
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class D {
  [DllImport("dnsapi.dll", CharSet=CharSet.Unicode)] static extern int DnsQuery_W(string name, ushort type, uint options, IntPtr extra, out IntPtr res, IntPtr reserved);
  [DllImport("dnsapi.dll")] static extern void DnsRecordListFree(IntPtr p, int t);
  public static string Q(string name, ushort type, uint options) { IntPtr r; int s = DnsQuery_W(name, type, options, IntPtr.Zero, out r, IntPtr.Zero); string o = "status " + s + ":";
    for (IntPtr p = r; p != IntPtr.Zero; p = Marshal.ReadIntPtr(p)) { ushort t = (ushort)Marshal.ReadInt16(p, 16); o += " type " + t; if (t == 1) o += "=" + new System.Net.IPAddress((uint)Marshal.ReadInt32(p, 32)); }
    if (r != IntPtr.Zero) DnsRecordListFree(r, 1); return o; }
}
'@
function Q([string]$n) { "  dns $n  A: $([D]::Q($n, 1, 0))   HTTPS: $([D]::Q($n, 65, 0))" }
$hosts = "$env:windir\System32\drivers\etc\hosts"; $orig = Get-Content $hosts -Raw
$ctl = "$env:ProgramFiles\DeepWork\deepworkctl.exe"; $fx = "$PSScriptRoot\deep-fx.mjs"; $env:NODE_NO_WARNINGS = '1'
$urls = 'https://example.com/', 'https://discord.com/', 'https://www.youtube.com/'
function Now([string]$what) { "$([DateTime]::UtcNow.ToString('HH:mm:ss.f')) $what" }
function Firefox([string]$name) {
    Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 2
    $prof = "$env:RUNNER_TEMP\ff-$name"; New-Item -ItemType Directory $prof | Out-Null
    'user_pref("browser.shell.checkDefaultBrowser", false);', 'user_pref("datareporting.policy.dataSubmissionEnabled", false);', 'user_pref("network.http.http3.disable_when_third_party_roots_found", false);' | Set-Content "$prof\user.js"
    $env:MOZ_LOG = 'timestamp,nsHostResolver:5'; $env:MOZ_LOG_FILE = "$out\$name"
    Start-Process "$env:ProgramFiles\Mozilla Firefox\firefox.exe" -ArgumentList '--headless', '--no-remote', '--profile', $prof, '--remote-debugging-port', '9333', 'about:blank'; Start-Sleep 12
}
function Entries([string[]]$a) { $t = $orig + "`r`n"; foreach ($n in 'example.com', 'discord.com', 'www.youtube.com') { foreach ($x in $a) { $t += "$x $n`r`n" } }; [IO.File]::WriteAllText($hosts, $t); ipconfig /flushdns | Out-Null; Start-Sleep 1 }
function Restore { [IO.File]::WriteAllText($hosts, $orig); ipconfig /flushdns | Out-Null; Start-Sleep 1 }
'no entries'; Q example.com; Q www.youtube.com
$i = 0
foreach ($a in @('0.0.0.0', '::'), @('255.255.255.255', '::'), @('255.255.255.255'), @('127.0.0.1')) {
    $i++; Firefox "before-$i"; Now "Firefox runs, then hosts: $($a -join ' + ')"; Entries $a; Q example.com; Q discord.com; node $fx 12 @urls
    Now 'the same, Firefox started afterwards'; Firefox "after-$i"; Q example.com; node $fx 6 @urls; Restore
}
Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 4; Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force
& $ctl add Web --lock none example.com discord.com www.youtube.com
Firefox 'deepwork'; Now 'the block starts'; & $ctl start Web 30; foreach ($k in 1..6) { Start-Sleep 2; Now ''; Q example.com }; Get-Content $hosts | Select-String 'DeepWork| example.com$'; node $fx 12 @urls
ipconfig /flushdns | Out-Null; Now 'after another flush'; Q example.com; node $fx 6 @urls
Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force; Get-ChildItem $out | Where-Object Length -eq 0 | Remove-Item
exit 0
