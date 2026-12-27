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
# card/make.sh runs this by itself, with both taken out of Armbian's image.
#
# It leaves kernel/out/vmimage, which goes to /hom3li/vmimage on the card's
# boot partition, kernel/out/config, what it was built from, and
# kernel/out/symvers, what modules it takes (shape.py reads that). The first
# build takes ten minutes to two hours, by the computer, and 6 GB of disk. A
# later one compiles only what changed, and nothing at all when nothing did.
set -euo pipefail
REPO="https://github.com/armbian/linux-rockchip.git"
die() { echo "== STOP: $*"; exit 1; }
[ $# -eq 2 ] || { sed -n '6,18p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
case "$1" in /*) CFG="$1" ;; *) CFG="$PWD/$1" ;; esac
VERSION="$2"
cd "$(dirname "$0")"
BASE="${VERSION%%-*}"
# the source each of Armbian's versions was made from: its branch, and the
# last commit there before Armbian made the image
case "$BASE" in
    6.1.172) BRANCH="rk-6.1-rkr7.2" COMMIT="02b126b94d8b88408b9230b32f4921b10ac421b3" ;;    # Armbian 26.11.3
    6.1.115) BRANCH="rk-6.1-rkr5.1" COMMIT="372ce582b94a3360a29727c3c49c88bb7509da22" ;;    # Armbian 26.8 and before
    *) die "no source is named here for Armbian's kernel $VERSION. The versions this script knows are 6.1.172 and 6.1.115" ;;
esac
[ -r "$CFG" ] || die "cannot read $CFG"
grep -q '^CONFIG_ARM64=y' "$CFG" || die "$CFG is not an arm64 kernel's configuration"
FROM="$({ cat "$CFG" window.config build.sh; echo "$VERSION"; } | sha256sum | cut -c1-64)"
if [ -f out/vmimage ] && [ -f out/symvers ] && [ "$(cat out/from 2> /dev/null)" = "$FROM" ]; then
    echo "   it's here already, made from the same: kernel/out/vmimage"
    exit 0
fi
MISSING=""
for t in git make flex bison bc aarch64-linux-gnu-gcc; do command -v "$t" > /dev/null 2>&1 || MISSING="$MISSING $t"; done
[ -z "$MISSING" ] || die "missing:$MISSING. sudo apt install -y git make flex bison bc libssl-dev libelf-dev gcc-aarch64-linux-gnu"
mkdir -p work
# the kernel has files whose names differ only in their capitals: a Windows
# drive (/mnt/c in WSL) keeps one of each pair, and the build fails late
: > work/.case-a
if [ -e work/.CASE-A ]; then rm -f work/.case-a; die "this folder is on a drive that doesn't tell capitals from small letters. Clone the repository into your Linux home folder: cd ~"; fi
rm -f work/.case-a

# ---- the source, at one commit
SRC="$PWD/work/linux-$BASE"
if [ "$(git -C "$SRC" rev-parse -q --verify HEAD 2> /dev/null || true)" != "$COMMIT" ]; then
    echo "   fetching the kernel's source, $BRANCH at ${COMMIT:0:12} (one time, 270 MB)"
    rm -rf "${SRC:?}"               # a fetch that was cut off
    mkdir -p "$SRC"
    git -C "$SRC" init -q
    git -C "$SRC" fetch -q --depth 1 "$REPO" "$COMMIT" || die "the source could not be fetched"
    git -C "$SRC" -c advice.detachedHead=false checkout -q FETCH_HEAD
fi
[ "$(git -C "$SRC" rev-parse HEAD)" = "$COMMIT" ] || die "work/linux-$BASE is not at $COMMIT"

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
[ "$(make -s -C "$SRC" kernelversion)" = "$BASE" ] || die "this source is $(make -s -C "$SRC" kernelversion), not $BASE: HOM3 Linux's modules would not load"
set_ --set-str CONFIG_LOCALVERSION "${VERSION#"$BASE"}"
make -C "$SRC" olddefconfig >> work/config.log 2>&1 || die "the configuration was not taken: see kernel/work/config.log"
cp "$SRC/.config" "$CONF"
for o in $MUST; do grep -q "^CONFIG_$o=y" "$CONF" || die "CONFIG_$o did not take: see kernel/work/config.log"; done
NOT=""
for o in $WANT; do grep -q "^CONFIG_$o=y" "$CONF" || NOT="$NOT $o"; done

# ---- the shape of a module. Armbian's kernel describes its types to BPF
# programs (BTF), and with that its `struct module` has a few fields more. A
# kernel takes only modules that were built with the same one. BTF itself would
# need a debug build of 10 GB and one more tool, so this kernel has the fields
# and no BTF: that is said to the compiler, and no line of the source is
# changed. The second word lets a module in whose BTF has nothing here to be
# held against. The third gives btf.c a folder that exists, for a line that is
# never reached: the file that makes its own isn't compiled without BTF
SHAPE=()
if grep -q '^CONFIG_DEBUG_INFO_BTF_MODULES=y' "$CFG"; then
    SHAPE=("KCFLAGS=-DCONFIG_DEBUG_INFO_BTF_MODULES=1 -DCONFIG_MODULE_ALLOW_BTF_MISMATCH=1" CFLAGS_btf.o=-Dbtf_kobj=kernel_kobj)
fi

# ---- the build
echo "   compiling it. The first time takes ten minutes to two hours, by the computer (its log is kernel/work/build.log)"
(while sleep 120 > /dev/null 2>&1 && kill -0 $$ 2> /dev/null; do echo "   $(grep -c '^  [A-Z]' work/build.log) of about 6500 steps"; done) < /dev/null &
TICK=$!
trap 'kill "$TICK" 2> /dev/null || true' EXIT
make -C "$SRC" -j"$(nproc)" "${SHAPE[@]}" Image > work/build.log 2>&1 || { grep -E "error:|Error [0-9]" work/build.log | head -4; tail -4 work/build.log; die "the build failed: see kernel/work/build.log"; }
[ "$(make -s -C "$SRC" kernelrelease)" = "$VERSION" ] || die "the kernel calls itself $(make -s -C "$SRC" kernelrelease), not $VERSION"
I="$SRC/arch/arm64/boot/Image"
# HOM3OS looks for these two names in the image before it hands a device over
grep -q vhci_hcd "$I" && grep -q virtio_console "$I" || die "the USB link's two drivers are not in the image"
rm -rf out.partial
mkdir -p out.partial
cp "$I" out.partial/vmimage
cp "$CONF" out.partial/config
cp "$SRC/vmlinux.symvers" out.partial/symvers
echo "$FROM" > out.partial/from
rm -rf out
mv out.partial out
[ -z "$NOT" ] || echo "   not built in, this source has them only as modules or not at all:$NOT"
echo "   done: kernel/out/vmimage ($(stat -c %s out/vmimage) bytes), $VERSION"
