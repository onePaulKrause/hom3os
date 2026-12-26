#!/usr/bin/env bash
# The boot loader and the device tree of HOM3OS's card for the Orange Pi 5
# Plus: mainline U-Boot at a release, its own target for the board, with the
# two start-up files of Rockchip's that no RK3588 starts without.
#
#   bash boot/build.sh
#
# It fetches into boot/work/, builds there, and puts into boot/out/:
#   u-boot-rockchip.bin   for sector 64 of a card
#   board.dtb             mainline Linux's tree for the board, which U-Boot's
#                         source carries
#   BUILD-INFO.txt, config.txt, SHA256SUMS
#
# pins.txt names each source by its commit and each file of Rockchip's by its
# SHA-256. Anything else stops the build.
#
# What is changed in U-Boot's settings for the board (settings.txt): it reads
# HOM3OS's menu from the card and does nothing else. It reads nothing from the
# serial line. No network, no driver for an eMMC (it can write nothing there),
# no picture, its settings kept nowhere.
set -euo pipefail
cd "$(dirname "$0")"
UBOOT_REPO="https://source.denx.de/u-boot/u-boot.git"
UBOOT_MIRROR="https://github.com/u-boot/u-boot.git"
RKBIN_REPO="https://github.com/rockchip-linux/rkbin.git"
TARGET="orangepi-5-plus-rk3588_defconfig"
DTS="dts/upstream/src/arm64/rockchip/rk3588-orangepi-5-plus.dts"
# U-Boot itself lies this far behind its first stage (sectors 64 and 16384)
FIT_AT=$(( (16384 - 64) * 512 ))
die() { echo "== STOP: $*" >&2; exit 1; }
pin() {   # name: the value pins.txt has for it
    local v
    v="$(awk -v k="$1" '$1 == k { print $2 }' pins.txt)"
    [ -n "$v" ] || die "pins.txt has no value for $1"
    echo "$v"
}

MISSING=""
for t in git make gcc bison flex bc swig python3 openssl aarch64-linux-gnu-gcc; do
    command -v "$t" > /dev/null 2>&1 || MISSING="$MISSING $t"
done
[ -z "$MISSING" ] || die "missing:$MISSING (README.md, Build it, has the line that installs them)"

TAG="$(awk '$1 ~ /^v20/ { print $1 }' pins.txt)"
COMMIT="$(pin "$TAG")"
RK_COMMIT="$(pin rkbin)"
BL31="$(awk '$1 ~ /_bl31_/ { print $1 }' pins.txt)"
TPL="$(awk '$1 ~ /_ddr_/ { print $1 }' pins.txt)"
mkdir -p work

# ---- U-Boot, at its release
if [ ! -d work/u-boot/.git ]; then
    echo "== fetching U-Boot $TAG (about 40 MB)"
    rm -rf work/u-boot.partial
    git clone -q --depth 1 --branch "$TAG" "$UBOOT_REPO" work/u-boot.partial \
        || { rm -rf work/u-boot.partial; git clone -q --depth 1 --branch "$TAG" "$UBOOT_MIRROR" work/u-boot.partial; } \
        || die "U-Boot could not be fetched"
    mv work/u-boot.partial work/u-boot
fi
GOT="$(git -C work/u-boot rev-parse HEAD)"
[ "$GOT" = "$COMMIT" ] || die "U-Boot $TAG is commit $GOT here, and $COMMIT in pins.txt"
[ -z "$(git -C work/u-boot status --porcelain --untracked-files=no)" ] || die "work/u-boot has local changes"

# ---- Rockchip's two files, from its own repository
if [ ! -d work/rkbin/.git ]; then
    echo "== fetching Rockchip's start-up files"
    rm -rf work/rkbin.partial
    git clone -q --filter=blob:none --no-checkout "$RKBIN_REPO" work/rkbin.partial || die "rkbin could not be fetched"
    mv work/rkbin.partial work/rkbin
fi
git -C work/rkbin -c advice.detachedHead=false checkout -q -f "$RK_COMMIT" || die "rkbin has no commit $RK_COMMIT"
for f in "$BL31" "$TPL"; do
    [ -f "work/rkbin/bin/rk35/$f" ] || die "rkbin has no bin/rk35/$f at that commit"
    S="$(sha256sum "work/rkbin/bin/rk35/$f" | cut -c1-64)"
    [ "$S" = "$(pin "$f")" ] || die "$f has the SHA-256 $S, not the one in pins.txt"
done

# ---- build
B="$PWD/work/build"
rm -rf "${B:?}"
mkdir -p "$B"
echo "== building U-Boot $TAG (a few minutes; the log is boot/work/build.log)"
make -C work/u-boot O="$B" "$TARGET" > work/build.log 2>&1 || die "$TARGET failed: see boot/work/build.log"
grep -v '^# [^C]' settings.txt >> "$B/.config"
make -C work/u-boot O="$B" olddefconfig >> work/build.log 2>&1 || die "olddefconfig failed: see boot/work/build.log"
grep -q '^CONFIG_BOOTCOMMAND=".*sysboot mmc ${d}:1 any ${scriptaddr} /extlinux/extlinux.conf' "$B/.config" || die "the boot command did not take"
grep -qxF "$(grep '^CONFIG_BOOTDELAY=' settings.txt)" "$B/.config" || die "CONFIG_BOOTDELAY did not take"
for k in CONFIG_CMD_SYSBOOT CONFIG_FS_FAT CONFIG_ENV_IS_NOWHERE CONFIG_SUPPORT_RAW_INITRD; do
    grep -qxF "$k=y" "$B/.config" || die "$k did not take"
done
for k in CONFIG_MMC_SDHCI_ROCKCHIP CONFIG_NET CONFIG_NET_LWIP CONFIG_VIDEO CONFIG_ENV_IS_IN_MMC CONFIG_ENV_IS_IN_FAT CONFIG_ENV_IS_IN_EXT4 CONFIG_ENV_IS_IN_SPI_FLASH; do
    if grep -q "^$k=y" "$B/.config"; then die "$k is still on"; fi
done
make -C work/u-boot O="$B" CROSS_COMPILE=aarch64-linux-gnu- BL31="$PWD/work/rkbin/bin/rk35/$BL31" ROCKCHIP_TPL="$PWD/work/rkbin/bin/rk35/$TPL" -j"$(nproc)" >> work/build.log 2>&1 \
    || { tail -5 work/build.log; die "the build failed: see boot/work/build.log"; }
F="$B/u-boot-rockchip.bin"
[ -f "$F" ] || die "the build made no u-boot-rockchip.bin"
[ "$(head -c 4 "$F")" = "RKNS" ] || die "u-boot-rockchip.bin does not begin with the first stage the chip's ROM looks for"
[ "$(od -An -tx1 -j "$FIT_AT" -N 4 "$F" | tr -d ' \n')" = "d00dfeed" ] || die "u-boot-rockchip.bin has no U-Boot where its first stage looks for it"

# ---- the board's tree, from the same source, with the compiler U-Boot brings
U="work/u-boot/dts/upstream"
cpp -nostdinc -undef -D__DTS__ -x assembler-with-cpp -I "$U/include" -I "$U/src/arm64" -I "$U/src/arm64/rockchip" -o work/board.dts "work/u-boot/$DTS" 2>> work/build.log || die "the board's tree did not go through cpp"
"$B/scripts/dtc/dtc" -q -I dts -O dtb -b 0 -o work/board.dtb work/board.dts 2>> work/build.log || die "the board's tree did not compile"
python3 dtb_root.py work/board.dtb "Xunlong Orange Pi 5 Plus" "xunlong,orangepi-5-plus" "rockchip,rk3588" || die "that is not the Orange Pi 5 Plus's tree"

rm -rf out.partial
mkdir out.partial
cp "$F" out.partial/u-boot-rockchip.bin
cp work/board.dtb out.partial/board.dtb
cp "$B/.config" out.partial/config.txt
{
    echo "u-boot: $TAG $COMMIT ($TARGET, then settings.txt)"
    echo "rkbin: $RK_COMMIT"
    echo "bl31: $BL31 sha256 $(pin "$BL31")"
    echo "ddr start-up: $TPL sha256 $(pin "$TPL")"
    echo "board.dtb: from $DTS"
    echo "compiler: $(aarch64-linux-gnu-gcc --version | head -1)"
} > out.partial/BUILD-INFO.txt
(cd out.partial && sha256sum u-boot-rockchip.bin board.dtb config.txt BUILD-INFO.txt > SHA256SUMS)
rm -rf out
mv out.partial out
echo "== done: boot/out/u-boot-rockchip.bin and boot/out/board.dtb"
