#!/usr/bin/env bash
# HOM3's device tree for the Forlinx OK3588-C, compiled: HOM3OS starts with it
# on that board, and hands it to HOM3 Linux for the whole machine.
#
#   bash boards/forlinx-ok3588-c/build.sh
#
# The chip's part comes from the source of HOM3 Linux's kernel, 6.1.115, which
# ../../kernel/build.sh fetches (run that first). The result is boards/forlinx-ok3588-c/out/hom3.dtb:
# /ok3588c/hom3.dtb on the card's boot partition.
set -euo pipefail
cd "$(dirname "$0")"
die() { echo "== STOP: $*"; exit 1; }
LR="$PWD/../../kernel/work/linux-6.1.115"
D="$LR/arch/arm64/boot/dts/rockchip"
for t in cpp dtc python3; do command -v "$t" > /dev/null 2>&1 || die "no $t: sudo apt install -y cpp device-tree-compiler python3"; done
[ -f "$D/rk3588.dtsi" ] && [ -f "$D/rk3588-linux.dtsi" ] || die "no kernel source in kernel/work/linux-6.1.115: kernel/build.sh fetches it, when you build for a version that starts with 6.1.115"
mkdir -p out
cpp -nostdinc -undef -D__DTS__ -x assembler-with-cpp -I "$LR/include" -I "$D" -I "$LR/arch/arm64/boot/dts" -o out/hom3.dts rk3588-hom3-ok3588c.dts
dtc -@ -q -I dts -O dtb -b 0 -o out/hom3.dtb.partial out/hom3.dts
python3 ../../../os/boot/dtb_root.py out/hom3.dtb.partial HOM3 "forlinx,ok3588-c" "forlinx,fet3588-c" "rockchip,rk3588" || die "that is not HOM3's tree for the OK3588-C"
mv out/hom3.dtb.partial out/hom3.dtb
echo "== done: $PWD/out/hom3.dtb ($(stat -c %s out/hom3.dtb) bytes)"
