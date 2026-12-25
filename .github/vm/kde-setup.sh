#!/bin/bash
# Temporary: Fedora with KDE Plasma on Wayland in a throwaway machine.
set -eu
cd /vm
base=https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/x86_64/images
img=$(curl -sL $base/ | grep -oE 'Fedora-Cloud-Base-Generic-[^"]+x86_64\.qcow2' | head -1)
curl -sL -o disk.qcow2 "$base/$img"; qemu-img resize -q disk.qcow2 24G
ssh-keygen -q -t ed25519 -N '' -f key
mkdir -p seed; echo 'instance-id: kde' > seed/meta-data
cat > seed/user-data <<U
#cloud-config
users:
  - name: tester
    plain_text_passwd: test
    lock_passwd: false
    groups: wheel
    sudo: ALL=(ALL) NOPASSWD:ALL
    ssh_authorized_keys: ["$(cat key.pub)"]
ssh_pwauth: false
U
genisoimage -quiet -J -r -V cidata -o seed.iso seed
cp /usr/share/OVMF/OVMF_VARS_4M.fd vars.fd
echo "1280 800" > size
cat > /vm/g <<'S'
#!/bin/bash
# run something in the machine
exec ssh -q -i /vm/key -p 2222 -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o ConnectTimeout=5 tester@127.0.0.1 "$@"
S
chmod +x /vm/g
