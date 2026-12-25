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
function L65([string]$n) { "  $n HTTPS: $(T { [D]::Q($n, 65, 0) })" }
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
Now 'no rule'; L65 example.com; L65 example.org; ipconfig /flushdns | Out-Null
Now 'rule, no flush'; L65 example.com; Rule $three '127.68.87.1'; foreach ($i in 1..4) { Now ''; L65 example.com; L65 discord.com; Start-Sleep -Milliseconds 300 }; ipconfig /flushdns | Out-Null; Now 'flushed'; L65 example.com; L65 discord.com; L65 example.org
Now 'rule gone, no flush'; NoRules; L65 example.com; Start-Sleep 1; L65 example.com; ipconfig /flushdns | Out-Null; Now 'flushed'; L65 example.com
foreach ($server in '127.68.87.1', '0.0.0.0', '240.0.0.1', '255.255.255.255', '::1', '192.0.2.1', '127.68.87.1;::1') {
    Rule $three $server; ipconfig /flushdns | Out-Null; Now "server $server"; L65 example.com; L65 discord.com; L65 example.com; A example.com; A discord.com; L65 example.org
    $r = curl.exe -s -o NUL -m 20 -w '%{http_code}' https://example.com/ 2>&1; "  curl: $r exit $LASTEXITCODE"
}
NoRules; ipconfig /flushdns | Out-Null
$rows = @(); foreach ($rules in 20, 100) { foreach ($r in 1..$rules) { Rule @(1..50 | ForEach-Object { "host$_.site$r.example" }) '127.68.87.1' $r }; ipconfig /flushdns | Out-Null; Now "$rules rules"; A example.org; L65 example.org; A www.debian.org; L65 host50.site9.example; ipconfig /flushdns | Out-Null; A example.org; L65 host1.site2.example }
NoRules; ipconfig /flushdns | Out-Null
Start-Process $Setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait; Start-Sleep 4; Get-Process deepwork -ErrorAction SilentlyContinue | Stop-Process -Force
"sessions: $(query session 2>&1 | Out-String)"; whoami /groups | Select-String 'INTERACTIVE|BATCH|SERVICE|CONSOLE'
if ($env:PROCESSOR_ARCHITECTURE -eq 'AMD64') {
    choco install clamav -y --no-progress 2>&1 | Select-Object -Last 3; $cd = (Get-ChildItem "$env:ProgramFiles\ClamAV*" -Directory | Select-Object -First 1).FullName; "clamav: $cd"
    Copy-Item "$cd\conf_examples\freshclam.conf.sample" "$cd\freshclam.conf"; (Get-Content "$cd\freshclam.conf") -notmatch '^Example' | Set-Content "$cd\freshclam.conf"
    & "$cd\freshclam.exe" 2>&1 | Select-Object -Last 3; & "$cd\clamscan.exe" -r --infected --detect-pua=yes --max-filesize=500M --max-scansize=1000M "$env:ProgramFiles\DeepWork" "$env:ProgramData\DeepWork"
}
exit 0
