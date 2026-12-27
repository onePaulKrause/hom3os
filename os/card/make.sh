#!/usr/bin/env bash
# A card image from what build.sh and boot/build.sh left:
#
#   bash card/make.sh NAME.img                  the kernel in it is hom3os.bin
#   bash card/make.sh NAME.img KERNEL           another board's kernel, hom3os-<board>.bin
#   bash card/make.sh NAME.img KERNEL STORE     with the program store that app/build.sh made
#
# An image that exists is never written over.
set -euo pipefail
OUT="${1:?which file? bash card/make.sh NAME.img}"
KERNEL="${2:-hom3os.bin}"
STORE="${3:-}"
cd "$(dirname "$0")/.."
case "$OUT" in /*) ;; *) OUT="$PWD/$OUT" ;; esac
MORE=()
if [ -n "$STORE" ]; then
    MORE=(--store "$STORE")
    # the list of the parts in the store goes onto the card's first partition
    LIST="$(dirname "$STORE")/THIRD_PARTY_NOTICES.md"
    [ ! -f "$LIST" ] || MORE+=(--add "THIRD_PARTY_NOTICES.md=$LIST")
fi
exec python3 card/make.py "$OUT" --loader boot/out/u-boot-rockchip.bin --kernel "$KERNEL" --tree boot/out/board.dtb --panel boards/orange-pi-5-plus/panel.txt "${MORE[@]}"
