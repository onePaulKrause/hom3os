#!/usr/bin/env bash
# A card image from what build.sh and boot/build.sh left:
#
#   bash card/make.sh NAME.img            the kernel in it is hom3os.bin
#   bash card/make.sh NAME.img KERNEL     another board's kernel, hom3os-<board>.bin
#
# An image that exists is never written over.
set -euo pipefail
OUT="${1:?which file? bash card/make.sh NAME.img}"
KERNEL="${2:-hom3os.bin}"
cd "$(dirname "$0")/.."
case "$OUT" in /*) ;; *) OUT="$PWD/$OUT" ;; esac
exec python3 card/make.py "$OUT" --loader boot/out/u-boot-rockchip.bin --kernel "$KERNEL" --tree boot/out/board.dtb --panel boards/orange-pi-5-plus/panel.txt
