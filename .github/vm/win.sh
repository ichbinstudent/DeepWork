# go on after the install (3)
. ./w.sh
rm -f result; for i in $(seq 25); do [ -f result ] && break; c 797 459; sleep 2; [ $i = 3 ] && s e$i; [ $i = 10 ] && s e$i; done; cat result; rm -f job
s f1
r 60 <<'P'
Get-Service deepwork* | Format-Table Name, Status, StartType
Get-Process deepwork*, *setup* | Format-Table Name, Id
Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 20
$n = 'advapi32.dll bcrypt.dll bcryptprimitives.dll cfgmgr32.dll combase.dll comctl32.dll comdlg32.dll crypt32.dll d3d11.dll d3d12.dll dcomp.dll dnsapi.dll dwmapi.dll dwrite.dll dxgi.dll fwpuclnt.dll gdi32.dll gdiplus.dll hid.dll imm32.dll iphlpapi.dll kernel32.dll mmdevapi.dll msimg32.dll ntdll.dll ole32.dll oleaut32.dll opengl32.dll rpcrt4.dll setupapi.dll shcore.dll shell32.dll shlwapi.dll user32.dll userenv.dll usp10.dll vcruntime140.dll version.dll winmm.dll winspool.drv ws2_32.dll wtsapi32.dll'
"missing: " + (($n -split ' ' | Where-Object { -not (Test-Path "C:\Windows\System32\$_") }) -join ' ')
"WinSxS: " + ((Get-ChildItem C:\Windows\WinSxS\amd64*gdiplus* -Name) -join ' ')
P
s f2
