#!/bin/bash
# Temporary.
cd /vm
sudo qemu-system-x86_64 -name kde -machine q35,accel=kvm -cpu host -smp 4 -m 8G \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd -drive if=pflash,format=raw,file=vars.fd \
  -drive if=virtio,file=disk.qcow2,cache=unsafe,discard=unmap -drive if=virtio,format=raw,readonly=on,file=seed.iso \
  -netdev user,id=n,hostfwd=tcp:127.0.0.1:2222-:22 -device virtio-net-pci,netdev=n -device qemu-xhci -device usb-tablet -device usb-kbd \
  -device virtio-vga,xres=1280,yres=800 -device ich9-intel-hda -device hda-duplex,audiodev=a -audiodev none,id=a \
  -display none -qmp unix:qmp,server=on,wait=off -serial file:serial.log -daemonize -pidfile pid
sudo chmod a+rw qmp
