# a clean Windows and DLLs
. ./w.sh
for i in 1 2 3 4; do c 797 459; sleep 1; done; k esc; rm -f job result; sleep 3; s g1
r 60 <<'P'
Get-Process deepwork*, *setup* | Format-Table Name, Id
$n = 'advapi32.dll bcrypt.dll bcryptprimitives.dll cfgmgr32.dll combase.dll comctl32.dll comdlg32.dll crypt32.dll d3d11.dll d3d12.dll dcomp.dll dnsapi.dll dwmapi.dll dwrite.dll dxgi.dll fwpuclnt.dll gdi32.dll gdiplus.dll hid.dll imm32.dll iphlpapi.dll kernel32.dll mmdevapi.dll msimg32.dll ntdll.dll ole32.dll oleaut32.dll opengl32.dll rpcrt4.dll setupapi.dll shcore.dll shell32.dll shlwapi.dll user32.dll userenv.dll usp10.dll vcruntime140.dll version.dll winmm.dll winspool.drv ws2_32.dll wtsapi32.dll'
"missing: " + (($n -split ' ' | Where-Object { -not (Test-Path "C:\Windows\System32\$_") }) -join ' ')
Get-ChildItem C:\Windows\System32\*vcruntime*, C:\Windows\System32\msvcp* -Name
P
s g2
