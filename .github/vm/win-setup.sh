#!/bin/bash
# Temporary: a Windows 11 evaluation in a throwaway machine.
set -eu
cd /vm
curl -sL -o win.iso https://aka.ms/Win11E-ISO-25H2-en-us &
curl -sL -o virtio.iso https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win.iso &
mkdir -p answer; cp "$SRC/autounattend.xml" "$SRC/agent.ps1" answer/
genisoimage -quiet -J -r -V ANSWER -o answer.iso answer
cp /usr/share/OVMF/OVMF_VARS_4M.fd vars.fd
qemu-img create -q -f qcow2 disk.qcow2 64G
wait; ls -la
echo "1280 800" > size
