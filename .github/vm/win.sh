. ./w.sh
c 731 295; sleep 5; python3 host.py wait 200; sleep 15; s a1
r 60 <<'P'
& 'C:\Program Files\DeepWork\deepworkctl.exe' status
Get-WinEvent -FilterHashtable @{LogName='System'; StartTime=[datetime]'2026-12-25 04:01:00'} | ? { $_.TimeCreated -lt [datetime]'2026-12-25 04:12:00' } | Sort-Object TimeCreated | Select-Object -First 30 | % { "$($_.TimeCreated.ToString('HH:mm:ss')) $($_.ProviderName) $($_.Id) $(($_.Message -split "`n")[0])" }
Get-ChildItem D:\, E:\, F:\, G:\ -ErrorAction SilentlyContinue | ? Name -match 'qxl|vio|Balloon' | % FullName
shutdown /s /t 3
P
for i in $(seq 90); do pgrep -f 'qemu-system-x86_64 -name win' >/dev/null || break; sleep 1; done; echo "[off after $i s]"
sed -i 's/-cpu host[^ ]*/-cpu host,-vmx,-svm,-hypervisor/' win-start.sh; grep -o -- '-cpu [^ ]*' win-start.sh; bash win-start.sh virtio; python3 host.py wait 300; sleep 30
r 60 <<'P'
powercfg /h off; & 'C:\Program Files\DeepWork\deepworkctl.exe' start Short 2
Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe"; Start-Sleep 3
Start-Process powershell -ArgumentList '-NoProfile -Command "Start-Sleep 5; Add-Type -AssemblyName System.Windows.Forms; [Windows.Forms.Application]::SetSuspendState(0, $true, $false)"' -WindowStyle Hidden; "sleeping $((Get-Date).ToString('HH:mm:ss'))"
P
sleep 20; python3 host.py qmp '{"execute":"query-status"}'; sleep 125; python3 host.py qmp '{"execute":"system_wakeup"}'; date +%T; for i in 1 2 3; do sleep 3; s n$i; done; python3 host.py wait 60; st; sleep 5; s n5
p=$(pgrep -f 'qemu-system-x86_64 -name win' | tail -1); top -b -n 2 -d 3 -p $p | tail -1
r 30 <<'P'
& 'C:\Program Files\DeepWork\deepworkctl.exe' events | Select-Object -Last 6; Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 8
P
