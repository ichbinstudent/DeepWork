# go on after the install (2)
. ./w.sh
rm -f result; for i in $(seq 40); do [ -f result ] && break; k ret; sleep 2; [ $i = 6 ] && s c$i; done; cat result
s d1
r 60 <<'P'
Get-Service deepwork* | Format-Table Name, Status, StartType
Get-Process deepwork*, *setup* | Format-Table Name, Id
Get-Content "$env:ProgramData\DeepWork\*.log" -Tail 20
P
