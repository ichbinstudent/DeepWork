. ./w.sh
p=$(pgrep -f 'qemu-system-x86_64 -name win' | tail -1); top -b -n 2 -d 3 -p $p | tail -1
python3 host.py qmp '{"execute":"query-status"}' '{"execute":"query-cpus-fast"}' | cut -c1-600
python3 host.py qmp '{"execute":"human-monitor-command","arguments":{"command-line":"info registers"}}' | head -c 700; echo
python3 host.py qmp '{"execute":"quit"}'; sleep 4; bash win-start.sh virtio; python3 host.py wait 300; sleep 10
r 60 <<'P'
Get-WinEvent -FilterHashtable @{LogName='System'; StartTime=[datetime]'2026-12-25 04:01:00'} | ? { $_.TimeCreated -lt [datetime]'2026-12-25 04:20:00' } | Sort-Object TimeCreated | Select-Object -First 45 | % { "$($_.TimeCreated.ToString('HH:mm:ss')) $($_.ProviderName) $($_.Id) $(($_.Message -split "`n")[0])" }
Get-ChildItem D:\, E:\, F:\, G:\ -ErrorAction SilentlyContinue | ? Name -match 'qxl|vio|Balloon' | % FullName
P
