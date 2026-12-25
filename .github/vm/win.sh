# install DeepWork, a block that is still on after a restart
cp /vm/release/windows-x64/*-setup.exe files/setup.exe 2>/dev/null || cp $(find release -name '*x64-setup.exe') files/setup.exe
cat > w.sh <<'L'
s() { python3 /vm/host.py shot "$1"; }
c() { python3 /vm/host.py click "$@"; }
k() { python3 /vm/host.py key "$@"; }
t() { python3 /vm/host.py type "$1"; }
r() { python3 /vm/host.py run "${1:-120}"; }
L
. ./w.sh
r 400 <<'P'
"$((Get-CimInstance Win32_OperatingSystem).Caption) $([Environment]::OSVersion.Version) fast startup: $((Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Power').HiberbootEnabled)"
$tz = tzutil /g; "zone $tz"
# Windows Update would restart the machine on its own.
Stop-Service wuauserv -Force; Set-Service wuauserv -StartupType Disabled
powercfg /change monitor-timeout-ac 0; powercfg /change standby-timeout-ac 0
(New-Object Net.WebClient).DownloadFile('http://10.0.2.2:8000/files/setup.exe', 'C:\vm\setup.exe')
Start-Process C:\vm\setup.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait
Start-Sleep 5; Get-Service deepwork* | Format-Table Name, Status, StartType
$env:Path += ';C:\Program Files\DeepWork'
deepworkctl add Work --lock none example.com example.org
deepworkctl add Restart --lock none example.net
deepworkctl --help
P
s w1
