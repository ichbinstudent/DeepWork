. ./w.sh
python3 host.py qmp '{"execute":"query-status"}'; tail -c 600 serial.log; s o1; k shift; sleep 3; s o2; python3 host.py wait 20
