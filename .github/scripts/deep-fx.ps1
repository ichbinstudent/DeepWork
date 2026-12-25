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
    'user_pref("browser.shell.checkDefaultBrowser", false);', 'user_pref("datareporting.policy.dataSubmissionEnabled", false);', 'user_pref("network.http.http3.disable_when_third_party_roots_found", false);' | Set-Content "$prof\user.js"; if ($script:trr) { 'user_pref("network.trr.mode", 2);', 'user_pref("network.trr.uri", "https://mozilla.cloudflare-dns.com/dns-query");' | Add-Content "$prof\user.js" }
    $env:MOZ_LOG = 'timestamp,nsHostResolver:5'; $env:MOZ_LOG_FILE = "$out\$name"
    Start-Process "$env:ProgramFiles\Mozilla Firefox\firefox.exe" -ArgumentList '--headless', '--no-remote', '--profile', $prof, '--remote-debugging-port', '9333', 'about:blank'; Start-Sleep 12
}
function Entries([string[]]$a) { $t = $orig + "`r`n"; foreach ($n in 'example.com', 'discord.com', 'www.youtube.com') { foreach ($x in $a) { $t += "$x $n`r`n" } }; [IO.File]::WriteAllText($hosts, $t); ipconfig /flushdns | Out-Null; Start-Sleep 1 }
function Restore { [IO.File]::WriteAllText($hosts, $orig); ipconfig /flushdns | Out-Null; Start-Sleep 1 }

$pol = 'HKLM:\SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig'
function Rule([string[]]$names, [string]$server, [int]$k = 1) {
    $p = "$pol\{D33B0000-0000-4000-8000-{0:x12}}" -replace '\{0:x12\}', ('{0:x12}' -f $k); New-Item -Force $p | Out-Null
    New-ItemProperty $p Version -PropertyType DWord -Value 1 -Force | Out-Null; New-ItemProperty $p ConfigOptions -PropertyType DWord -Value 8 -Force | Out-Null
    New-ItemProperty $p Name -PropertyType MultiString -Value $names -Force | Out-Null; New-ItemProperty $p GenericDNSServers -PropertyType String -Value $server -Force | Out-Null
}
function NoRules { Get-ChildItem $pol -ErrorAction SilentlyContinue | Where-Object PSChildName -like '{D33B*' | Remove-Item }
function T([scriptblock]$b) { $w = [Diagnostics.Stopwatch]::StartNew(); $r = & $b; "$r ($($w.ElapsedMilliseconds) ms)" }
function H([string]$n) { "  $n HTTPS: $(T { [D]::Q($n, 65, 0) })" }
function A([string]$n) { "  $n address: $(T { try { [Net.Dns]::GetHostAddresses($n) -join ' ' } catch { $_.Exception.InnerException.Message } })" }
@'
const s = require('dgram').createSocket('udp4');
s.on('message', (m, r) => { const q = m.indexOf(0, 12) + 5; const o = Buffer.from(m.subarray(0, q)); o[2] = 0x81; o[3] = 0x80 | (+process.argv[2]); o.writeUInt16BE(0, 6); o.writeUInt16BE(0, 8); o.writeUInt16BE(0, 10); s.send(o, r.port, r.address); console.log(new Date().toISOString().slice(11, 21), m.subarray(12, q - 4).toString('latin1').replace(/[^a-z0-9-]/gi, '.'), m.readUInt16BE(q - 4)); });
s.on('error', (e) => { console.log(String(e)); process.exit(1); }); s.bind(53, '127.68.87.1', () => console.log('bound'));
'@ | Set-Content "$env:RUNNER_TEMP\dns.js"
"$((Get-CimInstance Win32_OperatingSystem).Caption) $([Environment]::OSVersion.Version)"
"rules before: $(@(Get-ChildItem $pol -ErrorAction SilentlyContinue).Count), by policy: $(Test-Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\DNSClient\DnsPolicyConfig')"
Get-NetUDPEndpoint -LocalPort 53 -ErrorAction SilentlyContinue | Format-Table LocalAddress, OwningProcess
$three = 'example.com', 'discord.com', 'www.youtube.com'
Now 'rule, nobody answers, no flush'; H example.com; Rule $three '127.68.87.1'; H example.com; H discord.com; Start-Sleep 1; H example.com; H discord.com; ipconfig /flushdns | Out-Null; Now 'flushed'; H example.com; H discord.com; H example.com; H example.org
Now 'rule gone, no flush'; NoRules; H example.com; Start-Sleep 1; H example.com; ipconfig /flushdns | Out-Null; Now 'flushed'; H example.com
foreach ($rcode in 0, 3) {
    $dns = Start-Process node -ArgumentList "$env:RUNNER_TEMP\dns.js", $rcode -PassThru -RedirectStandardOutput "$out\dns-$rcode.txt" -WindowStyle Hidden; Start-Sleep 2
    Firefox "rule-$rcode"; Now "answers with code $rcode"; Rule $three '127.68.87.1'; Entries '0.0.0.0', '::'; H example.com; H discord.com; A example.com; A www.youtube.com; A www.example.com; H example.org
    node $fx 8 @urls; Restore; ipconfig /flushdns | Out-Null
    Now 'without hosts entries'; A example.com; A www.example.com; NoRules; ipconfig /flushdns | Out-Null; Now 'rule gone'; A example.com; H example.com; node $fx 1 https://example.com/
    if ($rcode -eq 0) { Stop-Process $dns }
}
Now 'nobody answers, a running Firefox'; Stop-Process $dns; Firefox 'rule-none'; Rule $three '127.68.87.1'; Entries '0.0.0.0', '::'; H example.com; node $fx 4 @urls; Restore; NoRules; ipconfig /flushdns | Out-Null
$dns = Start-Process node -ArgumentList "$env:RUNNER_TEMP\dns.js", 0 -PassThru -RedirectStandardOutput "$out\dns-many.txt" -WindowStyle Hidden; Start-Sleep 2
A example.org; H example.org
foreach ($rules in 66, 400) {
    Now "$rules rules with 50 names each"; T { foreach ($r in 1..$rules) { Rule @(1..50 | ForEach-Object { "host$_.site$r.example" }) '127.68.87.1' $r } }
    ipconfig /flushdns | Out-Null; A example.org; H example.org; A www.python.org; A www.debian.org; H host50.site60.example; H host1.site2.example; ipconfig /flushdns | Out-Null; A example.org
}
NoRules; ipconfig /flushdns | Out-Null; A example.org; Stop-Process $dns
Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 4; Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force
& $ctl add Web --lock none www.youtube.com reddit.com
$script:trr = $true; Firefox 'trr'; node $fx 3 https://www.reddit.com/ https://www.youtube.com/ https://example.org/; Now 'the block starts, Firefox with DNS over HTTPS'; & $ctl start Web 30; Start-Sleep 4; node $fx 100 @('https://www.youtube.com/', 'https://m.youtube.com/', 'https://www.reddit.com/')
Get-Process firefox -ErrorAction SilentlyContinue | Stop-Process -Force; Get-ChildItem $out -Filter *.txt | ForEach-Object { "--- $($_.Name)"; Get-Content $_.FullName | Select-Object -First 40 }
exit 0
