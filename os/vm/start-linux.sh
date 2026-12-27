#!/usr/bin/env bash
# HOM3OS in a window. It runs in QEMU, a free program: README.txt says how to get it.
#   bash start-linux.sh
cd "$(dirname "$0")" || exit 1
if [ ! -f hom3os-vm.bin ] || [ ! -f hom3os-disk.qcow2 ]; then echo "The other files are missing here: unpack the whole zip, and start this file from its folder."; exit 1; fi
if ! command -v qemu-system-aarch64 > /dev/null; then
    echo "HOM3OS runs in QEMU, a free program, and this computer doesn't have it yet. On Ubuntu, Debian and Mint:"
    echo "    sudo apt install qemu-system-arm qemu-system-gui"
    echo "Elsewhere the package is mostly called qemu-system-aarch64. Then start this file again."
    exit 1
fi
N=$(nproc); [ "$N" -gt 4 ] && N=4
echo "HOM3OS opens in a window of its own. To end it: in HOM3OS, SYS and then Shut down (two clicks). That saves first."
exec qemu-system-aarch64 -name HOM3OS -machine virt,gic-version=3,highmem=off -accel tcg,thread=multi -cpu cortex-a72 -smp "$N" -m 3072M \
    -kernel hom3os-vm.bin -append "hom3os.display=on hom3os.screen=1280x720" \
    -drive if=none,id=card,file=hom3os-disk.qcow2,format=qcow2 -device virtio-blk-device,drive=card \
    -device ramfb -device virtio-tablet-device -device virtio-keyboard-device -device virtio-rng-device \
    -nic none -monitor none -serial file:hom3os-log.txt "$@"
