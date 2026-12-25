#!/bin/bash
# Temporary. win-start.sh [std|virtio]
cd /vm; vga=${1:-$(cat vga 2>/dev/null || echo std)}; echo "$vga" > vga
[ "$vga" = std ] && v="-device VGA,vgamem_mb=32,xres=1280,yres=800" || v="-device virtio-vga,xres=1280,yres=800"
cd1=""; [ -f win.iso ] && cd1="-drive if=none,id=cd1,media=cdrom,readonly=on,file=win.iso -device ide-cd,drive=cd1,bus=ide.1,bootindex=2"
sudo qemu-system-x86_64 -name win -machine q35,accel=kvm -cpu host,hv_relaxed,hv_vapic,hv_spinlocks=0x1fff,hv_time,hv_vpindex,hv_synic,hv_stimer -smp 4 -m 8G \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd -drive if=pflash,format=raw,file=vars.fd \
  -drive if=none,id=hd,file=disk.qcow2,cache=unsafe,discard=unmap -device ide-hd,drive=hd,bus=ide.0,bootindex=1 $cd1 \
  -drive if=none,id=cd2,media=cdrom,readonly=on,file=answer.iso -device ide-cd,drive=cd2,bus=ide.2 \
  -drive if=none,id=cd3,media=cdrom,readonly=on,file=virtio.iso -device ide-cd,drive=cd3,bus=ide.3 \
  -netdev user,id=n -device e1000e,netdev=n -device qemu-xhci -device usb-tablet -device usb-kbd $v \
  -device ich9-intel-hda -device hda-duplex,audiodev=a -audiodev none,id=a \
  -rtc base=utc -display none -qmp unix:qmp,server=on,wait=off -serial file:serial.log -daemonize -pidfile pid
sudo chmod a+rw qmp
