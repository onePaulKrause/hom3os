#!/usr/bin/env bash
# The kernel HOM3 Linux runs on in HOM3OS's window: Armbian's own 6.1 kernel
# for the RK3588, with what the window needs built in (window.config). No line
# of the kernel's source is changed.
#
#   bash kernel/build.sh CONFIG VERSION
#
#   CONFIG    the configuration of HOM3 Linux's kernel: /boot/config-$(uname -r) there
#   VERSION   that kernel's version, what `uname -r` says there. Built under the
#             same version, this kernel loads HOM3 Linux's own modules
#
# It leaves kernel/out/vmimage, which goes to /hom3li/vmimage on the card's
# boot partition, and kernel/out/config, what it was built from. The first
# build takes an hour or two and 12 GB of disk; a later one compiles only what
# changed.
set -euo pipefail
cd "$(dirname "$0")"
REPO="https://github.com/armbian/linux-rockchip.git"
BRANCH="rk-6.1-rkr5.1"
COMMIT="372ce582b94a3360a29727c3c49c88bb7509da22"    # on that branch, November 2026
die() { echo "== STOP: $*"; exit 1; }
[ $# -eq 2 ] || { sed -n '6,16p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
CFG="$1"
VERSION="$2"
[ -r "$CFG" ] || die "cannot read $CFG"
grep -q '^CONFIG_ARM64=y' "$CFG" || die "$CFG is not an arm64 kernel's configuration"
MISSING=""
for t in git make flex bison bc aarch64-linux-gnu-gcc; do command -v "$t" > /dev/null 2>&1 || MISSING="$MISSING $t"; done
[ -z "$MISSING" ] || die "missing:$MISSING. sudo apt install -y git make flex bison bc libssl-dev libelf-dev gcc-aarch64-linux-gnu"

# ---- the source, at one commit
SRC="$PWD/work/linux-rockchip"
if [ ! -f "$SRC/Makefile" ]; then
    echo "== fetching the kernel's source, $BRANCH at ${COMMIT:0:12} (one time)"
    mkdir -p "$SRC"
    git -C "$SRC" init -q
    git -C "$SRC" fetch -q --depth 1 "$REPO" "$COMMIT" || die "the source could not be fetched"
    git -C "$SRC" -c advice.detachedHead=false checkout -q FETCH_HEAD
fi
[ "$(git -C "$SRC" rev-parse HEAD)" = "$COMMIT" ] || die "work/linux-rockchip is not at $COMMIT"

# ---- the configuration
words() { sed -n "s/^$1 //p" window.config | tr '\n' ' '; }
MUST="$(words must)"
WANT="$(words want)"
CONF="$PWD/work/config"
cp "$CFG" "$SRC/.config"
export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- LOCALVERSION=
make -C "$SRC" olddefconfig > work/config.log 2>&1 || die "the configuration was not taken: see kernel/work/config.log"
set_() { (cd "$SRC" && scripts/config --file .config "$@"); }
for o in $MUST $WANT; do set_ --enable "CONFIG_$o"; done
for o in $(words off); do set_ --disable "CONFIG_$o"; done
BASE="$(make -s -C "$SRC" kernelversion)"
case "$VERSION" in
    "$BASE"*) set_ --set-str CONFIG_LOCALVERSION "${VERSION#"$BASE"}" ;;
    *) die "this source is $BASE, not $VERSION: HOM3 Linux's modules would not load" ;;
esac
make -C "$SRC" olddefconfig >> work/config.log 2>&1 || die "the configuration was not taken: see kernel/work/config.log"
cp "$SRC/.config" "$CONF"
for o in $MUST; do grep -q "^CONFIG_$o=y" "$CONF" || die "CONFIG_$o did not take: see kernel/work/config.log"; done
NOT=""
for o in $WANT; do grep -q "^CONFIG_$o=y" "$CONF" || NOT="$NOT $o"; done

# ---- the build
echo "== building (the log is kernel/work/build.log)"
make -C "$SRC" -j"$(nproc)" Image > work/build.log 2>&1 || { tail -5 work/build.log; die "the build failed: see kernel/work/build.log"; }
[ "$(make -s -C "$SRC" kernelrelease)" = "$VERSION" ] || die "the kernel calls itself $(make -s -C "$SRC" kernelrelease), not $VERSION"
I="$SRC/arch/arm64/boot/Image"
# HOM3OS looks for these two names in the image before it hands a device over
grep -q vhci_hcd "$I" && grep -q virtio_console "$I" || die "the USB link's two drivers are not in the image"
mkdir -p out.partial
cp "$I" out.partial/vmimage
cp "$CONF" out.partial/config
rm -rf out
mv out.partial out
[ -z "$NOT" ] || echo "== not built in, this source has them only as modules or not at all:$NOT"
echo "== done: kernel/out/vmimage ($(stat -c %s out/vmimage) bytes), $VERSION"
