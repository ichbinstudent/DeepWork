# sleep again, without the guest's own hypervisor (nested virtualization can't be put to sleep)
. ./w.sh
python3 host.py qmp '{"execute":"quit"}'; sleep 4
grep -q -- '-vmx' win-start.sh || sed -i 's/-cpu host,/-cpu host,-vmx,-svm,/' win-start.sh
bash win-start.sh virtio; python3 host.py wait 300; sleep 20
r 60 <<'P'
& 'C:\Program Files\DeepWork\deepworkctl.exe' status; & 'C:\Program Files\DeepWork\deepworkctl.exe' events | Select-Object -Last 4
"hypervisor on: $((Get-CimInstance Win32_DeviceGuard -Namespace root\Microsoft\Windows\DeviceGuard).VirtualizationBasedSecurityStatus)"
powercfg /h off; & 'C:\Program Files\DeepWork\deepworkctl.exe' start Short 2
Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe"; Start-Sleep 3
Start-Process powershell -ArgumentList '-NoProfile -Command "Start-Sleep 5; Add-Type -AssemblyName System.Windows.Forms; [Windows.Forms.Application]::SetSuspendState(0, $true, $false)"' -WindowStyle Hidden; "sleeping $((Get-Date).ToString('HH:mm:ss'))"
P
sleep 20; python3 host.py qmp '{"execute":"query-status"}'; sleep 130; python3 host.py qmp '{"execute":"system_wakeup"}'; date +%T; for i in 1 2 3 4; do sleep 2; s n$i; done; python3 host.py wait 60; st; sleep 5; s n5
r 30 <<'P'
& 'C:\Program Files\DeepWork\deepworkctl.exe' events | Select-Object -Last 6; Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 8
Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-Power-Troubleshooter'} -MaxEvents 1 -ErrorAction SilentlyContinue | % Message | Select-Object -First 4
P
