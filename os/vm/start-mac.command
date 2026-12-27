#!/bin/bash
# HOM3OS in a window. It runs in QEMU, a free program: README.txt says how to get it.
#   bash start-mac.command         on a Mac with an M chip, HOM3OS runs on the chip itself
#   bash start-mac.command slow    the chip played by a program instead, as on other computers
cd "$(dirname "$0")" || exit 1
PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:/opt/local/bin"
if [ ! -f hom3os-vm.bin ] || [ ! -f hom3os-disk.qcow2 ]; then echo "The other files are missing here: unpack the whole zip, and start this file from its folder."; exit 1; fi
if ! command -v qemu-system-aarch64 > /dev/null; then
    echo "HOM3OS runs in QEMU, a free program, and this Mac doesn't have it yet. Type this, and start again when it's done:"
    echo "    brew install qemu"
    echo "(brew is Homebrew: https://brew.sh says how to get it.)"
    exit 1
fi
N=$(sysctl -n hw.logicalcpu 2> /dev/null || echo 4); [ "$N" -gt 4 ] && N=4
CHIP=(-accel tcg,thread=multi -cpu cortex-a72)
if [ "$1" != slow ] && [ "$(uname -m)" = arm64 ] && [ "$(sysctl -n kern.hv_support 2> /dev/null)" = 1 ]; then CHIP=(-accel hvf -cpu host); fi
echo "HOM3OS opens in a window of its own. To end it: in HOM3OS, SYS and then Shut down (two clicks). That saves first."
qemu-system-aarch64 -name HOM3OS -machine virt,gic-version=3,highmem=off "${CHIP[@]}" -smp "$N" -m 3072M \
    -kernel hom3os-vm.bin -append "hom3os.display=on hom3os.screen=1280x720" \
    -drive if=none,id=card,file=hom3os-disk.qcow2,format=qcow2 -device virtio-blk-device,drive=card \
    -device ramfb -device virtio-tablet-device -device virtio-keyboard-device -device virtio-rng-device \
    -nic none -monitor none -serial file:hom3os-log.txt
E=$?
if [ $E -ne 0 ] && [ "${CHIP[1]}" = hvf ]; then echo "QEMU stopped with an error (above). Try the slower way: bash start-mac.command slow"; fi
exit $E
