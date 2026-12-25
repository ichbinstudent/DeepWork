# go on after the install
. ./w.sh
k esc; sleep 1; s b0
rm -f result; k meta_l-r; sleep 2; t "taskkill /f /im deepwork.exe"; k ret
for i in $(seq 60); do [ -f result ] && break; sleep 1; done; cat result
s b1
