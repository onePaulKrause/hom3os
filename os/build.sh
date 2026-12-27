#!/usr/bin/env bash
# The kernel: hom3os.bin, an arm64 Image that U-Boot starts with booti.
#
#   bash build.sh            the Orange Pi 5 Plus     -> hom3os.bin
#   bash build.sh ok3588c    the Forlinx OK3588-C     -> hom3os-ok3588c.bin
#   bash build.sh vm         a virtual machine (QEMU) -> hom3os-vm.bin
#
# One image is built for one board (src/board.rs). Each board has a build
# folder of its own, so one board's build never touches another's.
set -euo pipefail
cd "$(dirname "$0")"
BOARD="${1:-opi5plus}"
case "$BOARD" in
  opi5plus) FEATURES=""; OUT=hom3os.bin; export CARGO_TARGET_DIR=target ;;
  ok3588c)  FEATURES="--features ok3588c"; OUT=hom3os-ok3588c.bin; export CARGO_TARGET_DIR=target-ok3588c HOM3OS_LINK=link-fet3588c.ld ;;
  vm)       FEATURES="--features vm"; OUT=hom3os-vm.bin; export CARGO_TARGET_DIR=target-vm ;;
  *) echo "build.sh: no board '$BOARD' here. Boards: opi5plus (no argument), ok3588c, vm"; exit 1 ;;
esac
command -v cargo > /dev/null 2>&1 || { echo "== STOP: no cargo: sudo apt install rustup (README.md, Build it)"; exit 1; }
# the two tools that come with the compiler (rust-toolchain.toml: llvm-tools)
ROOT="$(rustc --print sysroot)"
tool() { find "$ROOT" -name "$1" -type f 2> /dev/null | head -1; }
OBJCOPY="$(tool llvm-objcopy)"
NM="$(tool llvm-nm)"
[ -n "$OBJCOPY" ] && [ -n "$NM" ] || { echo "== STOP: no llvm-objcopy or llvm-nm in $ROOT (rustup component add llvm-tools)"; exit 1; }

export HOM3OS_BUILD_STAMP="${SOURCE_DATE_EPOCH:-$(date -u +%s)}"   # build.rs: the build date `uname` reports
cargo build --release --locked $FEATURES
ELF="$CARGO_TARGET_DIR/aarch64-unknown-none/release/hom3os"
"$OBJCOPY" -O binary "$ELF" "$OUT.partial"
# function names into the image, for crash reports (src/syms.rs)
python3 tools/syms.py "$ELF" "$OUT.partial" "$NM"
MAGIC="$(dd if="$OUT.partial" bs=1 skip=56 count=4 2> /dev/null | tr -d '\0')"
[ "$MAGIC" = "ARMd" ] || { echo "== STOP: $OUT.partial has no arm64 Image header"; exit 1; }
mv "$OUT.partial" "$OUT"
echo "== built $OUT ($(stat -c%s "$OUT") bytes)"
