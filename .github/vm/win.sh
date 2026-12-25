. ./w.sh
k esc; sleep 3; t Test-pc-1; k ret; sleep 6; s a1; k alt-tab; 
r 60 <<'P'
Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe"; Start-Sleep 5; & 'C:\Program Files\DeepWork\deepworkctl.exe' start Short 1
P
sleep 1; s a2; sleep 62; s a3
r 60 <<'P'
Get-Process deepwork | Stop-Process; $env:DEEPWORK_DEBUG_PAGES='focus,freeze,stats,settings'; $env:DEEPWORK_DEBUG_SHOT='C:\vm\shots'; $env:DEEPWORK_DEBUG_SIZE='1000x700'
Start-Process "$env:ProgramFiles\DeepWork\deepwork.exe"; Start-Sleep 9
P
s a4
