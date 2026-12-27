#!/usr/bin/env bash
# Armbian's root file system made HOM3 Linux's, while it's mounted on a PC.
# card/make.sh runs this with sudo:
#
#   bash card/root.sh ROOT UUID FILES OWNER < WHO
#
#   ROOT    where the file system is mounted
#   UUID    its new UUID
#   FILES   an empty folder: what a start needs is copied there, for OWNER
#   WHO     three lines: the user's name, the password's hash, a time zone
#
# In here: install.sh's files and services; the user (user.py), so that the
# first start asks nothing; the new UUID where Armbian wrote the old one; the
# kernel's packages held; the file system left at the size it has. Armbian's own
# first start still makes the machine's SSH keys.
set -euo pipefail
R="$1"
UUID="$2"
FILES="$3"
OWNER="$4"
HERE="$(cd "$(dirname "$0")" && pwd)"
WHO=$(cat)
die() { echo "== STOP: $*"; exit 1; }
[ "$(id -u)" = 0 ] || die "card/make.sh runs this with sudo"
[ -n "$R" ] && [ "$R" != / ] && [ -f "$R/etc/armbian-release" ] || die "that isn't Armbian's root file system"
of() { sed -n "s/^$1=//p" "$2" | tail -1 | tr -d "\"'\r"; }

# ---- is it the one for this board?
REL="$R/etc/armbian-release"
BOARD=$(of BOARD "$REL")
[ "$BOARD" = orangepi5-plus ] || die "this Armbian is for the board \"$BOARD\". This card needs the one for the Orange Pi 5 Plus"
ENV="$R/boot/armbianEnv.txt"
[ ! -L "$R/boot" ] && [ -f "$ENV" ] || die "this Armbian has no /boot/armbianEnv.txt"

# ---- what a start needs, out of /boot
K=$(ls "$R/lib/modules")
[ "$(echo "$K" | wc -w)" = 1 ] || die "this Armbian should have one kernel, and it has: $(echo "$K" | tr '\n' ' ')"
case "$K" in *-vendor-rk35xx) ;; *) die "this Armbian has the kernel $K. HOM3 Linux needs the one that Armbian calls vendor" ;; esac
echo "   Armbian $(of VERSION "$REL"), Ubuntu's $(of VERSION_CODENAME "$R/etc/os-release"), kernel $K"
for f in "vmlinuz-$K" "initrd.img-$K" "config-$K"; do [ -s "$R/boot/$f" ] || die "no /boot/$f in this Armbian"; done
TREE=$(of fdtfile "$ENV")
TREE=${TREE:-rockchip/rk3588-orangepi-5-plus.dtb}
[ -s "$R/boot/dtb-$K/$TREE" ] || die "no /boot/dtb-$K/$TREE in this Armbian"
cp "$R/boot/vmlinuz-$K" "$FILES/Image"
cp "$R/boot/initrd.img-$K" "$FILES/initrd.img"
cp "$R/boot/config-$K" "$FILES/config"
cp "$R/boot/dtb-$K/$TREE" "$FILES/armbian.dtb"
echo "$K" > "$FILES/version"
python3 "$HERE/../kernel/shape.py" needs "$R/lib/modules/$K" "$FILES/needs"
# the additions to the device tree that this Armbian starts with, in its order
N=0
for o in $(of overlays "$ENV"); do
    FOUND=""
    for p in $(of overlay_prefix "$ENV") ""; do
        f="$R/boot/dtb-$K/${TREE%%/*}/overlay/${p:+$p-}$o.dtbo"
        if [ -z "$FOUND" ] && [ -s "$f" ]; then FOUND="$f"; fi
    done
    if [ -z "$FOUND" ]; then echo "   device tree: Armbian names the overlay $o and doesn't have it, so its own start goes on without it, and this one too"; continue; fi
    N=$((N + 1))
    cp "$FOUND" "$FILES/$(printf 'overlay%02d' "$N").dtbo"
    echo "   device tree: with Armbian's overlay $o"
done
# the command line, as Armbian's boot script puts it together
SERIAL=$(sed -n 's/^setenv serialcon "\([^"]*\)".*/\1/p' "$R/boot/boot.cmd" 2> /dev/null | tail -1)
SERIAL=${SERIAL:-ttyS2}
QUIRKS=$(of usbstoragequirks "$ENV")
EXTRA=$(of extraargs "$ENV")
SPLASH="splash=verbose"
if [ "$(of bootlogo "$ENV")" = true ]; then SPLASH="splash plymouth.ignore-serial-consoles"; fi
LEVEL=$(of verbosity "$ENV")
echo "root=UUID=$UUID rootwait rootfstype=ext4 $SPLASH console=$SERIAL,1500000 console=tty1 consoleblank=0 loglevel=${LEVEL:-1}${QUIRKS:+ usb-storage.quirks=$QUIRKS}${EXTRA:+ $EXTRA} cgroup_enable=cpuset cgroup_memory=1 cgroup_enable=memory" > "$FILES/cmdline"
chown -R "$OWNER" "$FILES"

# ---- the new UUID, where Armbian wrote the old one
OLD=$(awk '$2 == "/" { print $1 }' "$R/etc/fstab")
case "$OLD" in UUID=*) ;; *) die "/etc/fstab in this Armbian doesn't name its root by UUID: $OLD" ;; esac
sed -i "s/^$OLD\([[:space:]]\)/UUID=$UUID\1/" "$R/etc/fstab"
sed -i "s/^rootdev=.*/rootdev=UUID=$UUID/" "$ENV"
grep -q "^UUID=$UUID[[:space:]]*/[[:space:]]" "$R/etc/fstab" || die "/etc/fstab did not take the new UUID"

# ---- HOM3's files and services
DT=$(mktemp -d)
trap 'rm -rf "${DT:?}"' EXIT
printf 'rockchip,rk3588-orangepi-5-plus\0rockchip,rk3588\0' > "$DT/compatible"
printf 'Orange Pi 5 Plus\0' > "$DT/model"
HOM3_ROOT="$R" HOM3_DT="$DT" bash "$HERE/../install.sh" < /dev/null > "$DT/said" || { cat "$DT/said"; die "install.sh did not finish"; }
grep -E '^(files|machine name|name): | NOT ' "$DT/said" | sed "s|$R||g; s/^/   /"
python3 "$HERE/user.py" "$R" <<< "$WHO"

# ---- HOM3OS starts its own copy of this kernel, on HOM3BOOT. An update of
# the kernel's packages would take away the modules that copy loads, so they
# are held from the start (hom3-wifi holds the same ones)
python3 - "$R/var/lib/dpkg/status" << 'HOLD'
import os, re, sys
path = sys.argv[1]
want = re.compile(r"linux-(image|dtb|headers|u-boot)-|armbian-(bsp-cli|bsp-desktop|firmware)")
old = open(path, encoding="utf-8", errors="surrogateescape").read()
held, out = [], []
for one in old.split("\n\n"):                   # a paragraph a package
    name = re.search(r"^Package: (\S+)$", one, re.M)
    if name and want.match(name.group(1)):
        one, n = re.subn(r"^Status: install ok installed$", "Status: hold ok installed", one, flags=re.M)
        held += [name.group(1)] * n
    out.append(one)
if not any(n.startswith("linux-image-") for n in held):
    sys.exit("== STOP: there is no package of the kernel to hold")
with open(path + ".hom3-new", "w", encoding="utf-8", errors="surrogateescape") as f:
    f.write("\n\n".join(out))
os.chmod(path + ".hom3-new", os.stat(path).st_mode & 0o777)
os.replace(path + ".hom3-new", path)
print("   held, so that no update takes away this kernel's modules: " + " ".join(sorted(held)))
HOLD

# ---- its size stays: in the window the partition table can't be written, and
# HOM3OS's partitions are in the same one
: > "$R/root/.no_rootfs_resize"
systemctl --root="$R" disable armbian-resize-filesystem.service > /dev/null 2>&1 || true
sync
