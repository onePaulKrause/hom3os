#!/usr/bin/env bash
# HOM3 Linux beside HOM3OS, on one card for the Orange Pi 5 Plus.
#
#   bash card/make.sh HOM3OS.img OUT.img.xz [ARMBIAN.img.xz]
#
#   HOM3OS.img       a card image with HOM3OS on it: the one that os/card/make.sh
#                    left, or an official one from hom3.org. Packed (.xz) or not
#   OUT.img.xz       the new card image, for a card of 16 GB or more. One that
#                    exists is never written over
#   ARMBIAN.img.xz   Armbian's own image, if you have it already. Without it,
#                    this fetches the one named below from Armbian (1.1 GB)
#
# Both images are only read. It asks two things first: a name and a password for
# you in HOM3 Linux, and your password on this computer, because Armbian's file
# system has to be mounted to put HOM3's files into it. In front of the command,
# if you need them:
#
#   LINUX_GIB=26     the size of HOM3 Linux's partition. 11 fits a card of 16 GB,
#                    26 one of 32 GB
#   WINDOW=no        without the kernel for HOM3OS's window: HOM3 Linux then starts
#                    on the whole machine alone. It saves the longest step
#   ROOM=small       for a disk with little room: what was fetched and compiled is
#                    deleted as soon as it has done its part. It needs 13 GB then,
#                    not 19, and a second card fetches Armbian's image again
#   ACCOUNT=name HASH='$6$...'    for a run with nobody at the keyboard: the name,
#                    and what `openssl passwd -6` makes of the password
#
# What it fetches and compiles stays in card/work and kernel/work, for the next
# time. The new image has your account in it, and all of Armbian: it's for your
# own cards, not for handing on.
set -euo pipefail
usage() { sed -n '4,30p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
die() { echo "== STOP: $*"; exit 1; }
[ $# -ge 2 ] && [ $# -le 3 ] || usage

# Armbian's image that this was made for, its address and its SHA-256. It has the
# kernel that HOM3 Linux runs on HOM3's own boards
NAME="Armbian_26.8.2_Orangepi5-plus_resolute_vendor_6.1.115_gnome_desktop.img.xz"
FROM="https://archive.armbian.com/orangepi5-plus/archive/$NAME"
SHA=6a9ba39ac476bcfe8f02623a0efed70e8ad4bb8f3c74d71754164d0f91cb3006

full() { case "$1" in /*) echo "$1" ;; *) echo "$PWD/$1" ;; esac; }
HOM3OS=$(full "$1")
OUT=$(full "$2")
ARMBIAN=${3:+$(full "$3")}
GIB=${LINUX_GIB:-11}
cd "$(dirname "$0")"
[ -f "$HOM3OS" ] || die "no such file: $HOM3OS"
[ -z "$ARMBIAN" ] || [ -f "$ARMBIAN" ] || die "no such file: $ARMBIAN"
case "$OUT" in *.img.xz) ;; *) die "the new image's name has to end in .img.xz" ;; esac
[ ! -e "$OUT" ] || die "$OUT is there already; an image is never written over"
[ -d "$(dirname "$OUT")" ] && [ -w "$(dirname "$OUT")" ] || die "there is no folder $(dirname "$OUT") to write to"
OUT="$(cd "$(dirname "$OUT")" && pwd)/$(basename "$OUT")"
case "$GIB" in "" | *[!0-9]*) die "LINUX_GIB is a whole number" ;; esac
[ "$GIB" -ge 8 ] || die "HOM3 Linux needs 8 GiB at least"
export PATH="$PATH:/usr/sbin:/sbin"
if [ "$(id -u)" = 0 ]; then
    [ -z "${SUDO_USER:-}" ] || die "run it as yourself, without sudo. It asks for your password when it needs it"
    sudo() { case "$1" in -*) ;; *) "$@" ;; esac; }     # a Linux where you are root anyway
fi
MISSING=""
need() { command -v "$1" > /dev/null 2>&1 || MISSING="$MISSING $2"; }
need xz xz-utils
need curl curl
need python3 python3
need openssl openssl
need e2fsck e2fsprogs
need losetup mount
need fdtoverlay device-tree-compiler
need systemctl systemd
if [ "${WINDOW:-yes}" != no ]; then
    for t in git make flex bison bc; do need "$t" "$t"; done
    need aarch64-linux-gnu-gcc gcc-aarch64-linux-gnu
    [ -e /usr/include/openssl/opensslv.h ] || ls /usr/include/*/openssl/opensslv.h > /dev/null 2>&1 || MISSING="$MISSING libssl-dev"
fi
[ -z "$MISSING" ] || die "missing:$MISSING. This installs all of it:
   sudo apt install -y git make flex bison bc libssl-dev libelf-dev gcc-aarch64-linux-gnu device-tree-compiler curl xz-utils python3 openssl"
mkdir -p work
: > work/.case-a
if [ -e work/.CASE-A ]; then rm -f work/.case-a; die "this folder is on a Windows drive. Clone the repository into your Linux home folder: cd ~"; fi
rm -f work/.case-a
FREE=$(df -Pm work | awk 'NR == 2 { print $4 }')
# in WSL, this disk is a file on C: that grows, and C: has the real room
if [ -d /mnt/c/Windows ]; then
    C=$(df -Pm /mnt/c | awk 'NR == 2 { print $4 }')
    [ "$C" -ge "$FREE" ] || FREE=$C
fi
NEED=12000
[ -n "$ARMBIAN" ] || [ -f "work/$NAME" ] || NEED=$((NEED + 1500))
[ "${WINDOW:-yes}" = no ] || [ -f ../kernel/out/vmimage ] || NEED=$((NEED + 5000))
LESS=10000
[ "${WINDOW:-yes}" = no ] || [ -f ../kernel/out/vmimage ] || LESS=$((LESS + 3000))
if [ "${ROOM:-}" = small ]; then
    [ "$FREE" -ge "$LESS" ] || die "this needs $((LESS / 1000)) GB of free disk, and there are $((FREE / 1000))"
elif [ "$FREE" -lt "$NEED" ]; then
    die "this needs $((NEED / 1000)) GB of free disk, and there are $((FREE / 1000)).$([ "$FREE" -lt "$LESS" ] || echo " With ROOM=small in front of the same command, $((LESS / 1000)) GB are enough")"
fi

# ---- who HOM3 Linux is for. Only the password's hash is kept, on the card, the
# way Linux keeps it
fits() {                            # a name that Linux takes, and that no part of it has already
    case "$1" in
        "" | [!a-z]* | *[!a-z0-9_-]*) echo "A name starts with a small letter, and has small letters, digits, - and _ alone."; return 1 ;;
    esac
    [ "${#1}" -le 31 ] || { echo "A name has 31 letters at most."; return 1; }
    local what n
    for what in passwd group; do
        n=$(getent "$what" "$1" | cut -d: -f3) || true
        [ -z "$n" ] || [ "$n" -ge 1000 ] || { echo "The name $1 belongs to a part of Linux itself. Take another one."; return 1; }
    done
}
if [ -n "${ACCOUNT:-}" ]; then
    WHY=$(fits "$ACCOUNT") || die "ACCOUNT: $WHY"
    HASH=${HASH:-}
    case "$HASH" in '$6$'*'$'* | '$y$'*'$'*) ;; *) die "ACCOUNT needs HASH beside it, what \`openssl passwd -6\` prints" ;; esac
    case "$HASH" in *:* | *[[:space:]]*) die "HASH isn't what \`openssl passwd -6\` prints" ;; esac
else
    echo "HOM3 Linux needs a user. That's you, with a name and a password for it."
    while :; do
        read -rp "  A name, in small letters: " ACCOUNT || die "no name was given"
        WHY=$(fits "$ACCOUNT") && break
        echo "  $WHY"
    done
    while :; do
        read -rsp "  A password, 8 characters or more (it isn't shown): " ONE || die "no password was given"
        echo
        [ "${#ONE}" -ge 8 ] || { echo "  That's too short: HOM3 Linux can be reached over a network."; continue; }
        read -rsp "  The same password again: " TWO || die "no password was given"
        echo
        [ "$ONE" != "$TWO" ] || break
        echo "  The two are not the same."
    done
    HASH=$(printf '%s\n' "$ONE" | openssl passwd -6 -stdin) || die "openssl could not make the password's hash"
    ONE=""
    TWO=""
fi
ZONE=$(timedatectl show -p Timezone --value 2> /dev/null || true)
[ -n "$ZONE" ] || ZONE=$(readlink -f /etc/localtime | sed -n 's|.*/zoneinfo/||p')

W=$(mktemp -d "$PWD/work/run.XXXXXX")
CARD="$W/card.img"
FILES="$W/files"
ON="$W/mounted"
mkdir "$FILES" "$ON"
exec 9> "$W/lock"
flock 9
LOOP=""
MOUNTED=""
ALIVE=""
tidy() {
    [ -z "$MOUNTED" ] || sudo umount "$ON" || true
    [ -z "$LOOP" ] || sudo losetup -d "$LOOP" || true
    [ -z "$ALIVE" ] || kill "$ALIVE" 2> /dev/null || true
    # only what this run made: its own folder, once nothing is mounted in it
    if ! mountpoint -q "$ON"; then rm -rf --one-file-system "${W:?}"; fi
    rm -f "${OUT:?}.partial"
}
trap tidy EXIT
sudo true || die "it needs sudo to mount Armbian's file system"
# the password is asked for once: the long steps outlast sudo's memory of it
(while sleep 50; do sudo -n true || exit; done) > /dev/null 2>&1 < /dev/null 9>&- &
ALIVE=$!
# what an earlier run left here when its window was closed. A run that goes on
# somewhere else holds its lock, and stays
for d in "$PWD"/work/run.*; do
    if [ -f "$d/lock" ] && flock -n "$d/lock" true; then
        if mountpoint -q "$d/mounted"; then sudo umount "$d/mounted" || continue; fi
        for l in $(sudo losetup -n -O NAME -j "$d/card.img"); do sudo losetup -d "$l"; done
        rm -rf --one-file-system "${d:?}"
    fi
done

# ---- 1. Armbian's image
sha() { sha256sum < "$1" | cut -c1-64; }
fetch() {                           # from an address into a file. It goes on where it stopped, up to six times by itself
    local n rc
    for n in 1 2 3 4 5 6; do
        rc=0
        curl -fL -C - --connect-timeout 30 --speed-limit 1000 --speed-time 60 -o "$2" "$1" || rc=$?
        case "$rc $n" in
            "0 "*) return 0 ;;
            "22 1") ;;              # the server doesn't have it, or has trouble: once more
            "22 "* | "23 "*) return 1 ;;
            "33 "*) rm -f "${2:?}" ;;   # a server that can't go on in the middle
        esac
        [ "$n" = 6 ] || { echo "   once more"; sleep 5; }
    done
    return 1
}
if [ -n "$ARMBIAN" ]; then
    if [ "$(sha "$ARMBIAN")" = "$SHA" ]; then
        echo "== 1 of 5: Armbian's image. Its SHA-256 is right"
    else
        echo "== 1 of 5: an Armbian of your own, not the one that this was made for"
    fi
else
    ARMBIAN="$PWD/work/$NAME"
    if [ ! -f "$ARMBIAN" ]; then
        echo "== 1 of 5: fetching Armbian's image"
        echo "   $FROM"
        fetch "$FROM" "$ARMBIAN.partial" || die "Armbian's image did not come whole. Type the same command again to go on.
   If its address is gone, Armbian has a newer one: get the image for Ubuntu with GNOME and the vendor kernel from
   https://www.armbian.com/boards/orangepi5-plus and put its name behind the other two"
        if [ "$(sha "$ARMBIAN.partial")" != "$SHA" ]; then
            mv "$ARMBIAN.partial" "$ARMBIAN.wrong"
            die "what came isn't the image named here: it has another SHA-256. It's kept in card/work, with .wrong behind its name"
        fi
        mv "$ARMBIAN.partial" "$ARMBIAN"
    else
        echo "== 1 of 5: Armbian's image is here already"
        [ "$(sha "$ARMBIAN")" = "$SHA" ] || die "the image in card/work isn't the one named here any more: it has another SHA-256"
    fi
    echo "   its SHA-256 is right: $SHA"
fi

# ---- 2. both on one card
echo "== 2 of 5: HOM3OS and Armbian's file system on one card image"
python3 make.py lay "$CARD" "$HOM3OS" "$ARMBIAN" "$GIB" > "$W/said" || { cat "$W/said"; exit 1; }
read -r AT SIZE < "$W/said"
if [ "${ROOM:-}" = small ] && [ "$ARMBIAN" = "$PWD/work/$NAME" ]; then rm -f "${ARMBIAN:?}"; fi      # its content is on the card now

# ---- 3. Armbian's file system made HOM3 Linux's
echo "== 3 of 5: HOM3's files into Armbian's file system"
quiet() {                           # a disk tool's lines only when it fails; e2fsck says 1 when it mended something
    local rc=0
    sudo "$@" > "$W/said" 2>&1 || rc=$?
    [ "$rc" -le "$FINE" ] || { tail -5 "$W/said"; die "$1 did not finish"; }
}
LOOP=$(sudo losetup --find --show --offset "$AT" --sizelimit "$SIZE" "$CARD") || die "the card image could not be opened as a disk. WSL has to be version 2 for this: wsl -l -v shows it"
FINE=1 quiet e2fsck -fy "$LOOP"
FINE=0 quiet resize2fs "$LOOP"
FINE=1 quiet e2fsck -fy "$LOOP"             # some file systems take a new UUID only when they've just been checked
FINE=0 quiet tune2fs -U random -L hom3linux "$LOOP"
UUID=$(sudo tune2fs -l "$LOOP" | sed -n 's/^Filesystem UUID: *//p')
[ "${#UUID}" = 36 ] || die "the file system's new UUID could not be read"
sudo mount -o noatime "$LOOP" "$ON" || die "Armbian's file system could not be mounted"
MOUNTED=yes
printf '%s\n' "$ACCOUNT" "$HASH" "$ZONE" | sudo bash root.sh "$ON" "$UUID" "$FILES" "$(id -u):$(id -g)" || die "HOM3 Linux could not be set up. The lines above say why"
sudo umount "$ON" || die "the file system could not be closed"
MOUNTED=""
FINE=0 quiet e2fsck -fn "$LOOP"
sudo losetup -d "$LOOP" || die "the card image could not be closed"
LOOP=""
VERSION=$(cat "$FILES/version")

# ---- 4. the window's kernel
if [ "${WINDOW:-yes}" = no ]; then
    echo "== 4 of 5: no kernel for the window, as you asked"
else
    echo "== 4 of 5: the window's kernel, $VERSION"
    bash ../kernel/build.sh "$FILES/config" "$VERSION" 9>&- || die "the window's kernel did not compile. To make the card without it, put WINDOW=no in front of the same command"
    cp ../kernel/out/vmimage "$FILES/vmimage"
    [ "${ROOM:-}" != small ] || rm -rf ../kernel/work      # the source and what was compiled from it
    python3 ../kernel/shape.py fits "$FILES/needs" ../kernel/out/symvers || echo "   which of Armbian's modules fit it: not known"
fi

# ---- 5. HOM3 Linux's start-up files
echo "== 5 of 5: HOM3 Linux's start-up files beside HOM3OS's"
TREE="$FILES/armbian.dtb"
if [ -f "$FILES/overlay01.dtbo" ]; then
    fdtoverlay -i "$TREE" -o "$FILES/merged.dtb" "$FILES"/overlay*.dtbo || die "Armbian's overlay could not be merged into its device tree"
    TREE="$FILES/merged.dtb"
fi
bash ../boot/trees.sh "$TREE" "$FILES" > "$W/said" 2>&1 || { cat "$W/said"; die "the device tree for HOM3 Linux could not be made"; }
if [ "$(stat -c %s "$FILES/initrd.img")" -gt 67000000 ]; then
    # HOM3OS has room for 64 MiB: the same content, packed tighter
    echo "   Armbian's start-up image is packed again, tighter"
    case "$(od -An -tx1 -N4 "$FILES/initrd.img" | tr -d ' ')" in
        1f8b*) UNPACK=gzip ;;
        28b52ffd) UNPACK=zstd ;;
        *) die "Armbian's start-up image has $(stat -c %s "$FILES/initrd.img") bytes, and HOM3OS has room for 64 MiB" ;;
    esac
    command -v "$UNPACK" > /dev/null 2>&1 || die "Armbian's start-up image is packed with $UNPACK. Type  sudo apt install -y $UNPACK  and then the same command again"
    "$UNPACK" -dcq "$FILES/initrd.img" > "$FILES/initrd.raw" || die "Armbian's start-up image could not be unpacked"
    xz -T0 -6 --check=crc32 --lzma2=dict=32MiB -c "$FILES/initrd.raw" > "$FILES/initrd.img"
fi
python3 make.py boot "$CARD" "$FILES" || exit 1
echo "   packing the image (some minutes)"
(umask 077; xz -T0 -1 -c "$CARD" > "$OUT.partial") && xz -t "$OUT.partial" || die "the image could not be packed"
mv "$OUT.partial" "$OUT"
echo
echo "== done: $OUT ($(($(stat -c %s "$OUT") / 1000000)) MB; unpacked, $(($(stat -c %s "$CARD") / 1000000)) MB)"
echo "   SHA-256 $(sha "$OUT")"
for GB in 16 32 64 128 256 512 1024; do [ "$(stat -c %s "$CARD")" -gt $((GB * 950000000)) ] || break; done
echo "   Write it to a card of $GB GB or more. In HOM3 Linux you are $ACCOUNT, with the password you gave here"
