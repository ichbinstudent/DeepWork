# sleep (S3), needs a display driver
. ./w.sh
r 100 <<'P'
$i = Get-ChildItem D:\, E:\, F:\, G:\ -Filter viogpudo -ErrorAction SilentlyContinue | Select-Object -First 1; "$($i.FullName)"
$cert = (Get-AuthenticodeSignature "$($i.FullName)\w11\amd64\viogpudo.cat").SignerCertificate; if ($cert) { $s = New-Object Security.Cryptography.X509Certificates.X509Store 'TrustedPublisher', 'LocalMachine'; $s.Open('ReadWrite'); $s.Add($cert); $s.Close() }
pnputil /add-driver "$($i.FullName)\w11\amd64\viogpudo.inf" /install
P
r 20 <<'P'
shutdown /s /t 3
P
echo virtio > vga; sleep 5; for i in $(seq 90); do pgrep -f 'qemu-system-x86_64 -name win' >/dev/null || break; sleep 1; done; echo "[off after $i s]"; bash win-start.sh virtio; python3 host.py wait 300; sleep 25; s l1
r 60 <<'P'
powercfg /a | Select-Object -First 12; & 'C:\Program Files\DeepWork\deepworkctl.exe' status; Get-CimInstance Win32_VideoController | Format-Table Name, CurrentHorizontalResolution, CurrentVerticalResolution
P
