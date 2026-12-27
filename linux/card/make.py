#!/usr/bin/env python3
"""The parts of card/make.sh that need no root rights: HOM3 Linux's partition
beside HOM3OS's, and HOM3 Linux's start-up files on HOM3BOOT.

    make.py lay CARD HOM3OS ARMBIAN GIB   a new card image CARD: HOM3OS's, as it
                                          is, and behind it a fourth partition of
                                          GIB GiB with Armbian's root file system
    make.py boot CARD FILES               HOM3BOOT written anew: what was in it,
                                          /hom3li from the folder FILES, and HOM3
                                          Linux's two entries in the start menu;
                                          then all of it is read back
    make.py check CARD                    reads the card the way HOM3OS does, and
                                          says what it would start

HOM3OS and ARMBIAN may be packed (.xz). They are only read. The partitions:

    1  HOM3BOOT    HOM3OS, its start menu, and HOM3 Linux's kernels in /hom3li
    2  hom3store   HOM3OS's program image, if the card has one
    3  hom3os      what HOM3OS keeps: its PIN and your files
    4  hom3linux   HOM3 Linux: ext4, found by its UUID

Sources: os/src/linux.rs (what HOM3OS looks for, and the limits it sets),
os/src/vblk.rs (which part of the card the window may touch), the UEFI
specification (the partition table), Linux's Documentation/arm64/booting.rst
(the kernel's header) and Documentation/filesystems/ext4 (the superblock).
"""
import os
import re
import struct
import subprocess
import sys
import uuid

sys.dont_write_bytecode = True               # nothing new in os/: its files have one SHA-256 over all of them
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../os/card"))
import fat_model as fat                      # noqa: E402  (FAT, written and checked)
import make as hom3os                        # noqa: E402  (HOM3OS's own card: its partition table)

SEC = 512
MIB = 1 << 20
# HOM3BOOT in clusters of 4 KiB, where os/card/make.py takes 8: for the window,
# HOM3OS (os/src/hv.rs) reads the kernel's first 4 KiB in whole clusters into a
# place of 4 KiB, and says "file larger than the space for it" with larger ones
FAT_SPC, FAT_RESERVED = 8, 16
ALIGN = 16 * MIB // SEC                      # what a newer card erases at once, as Armbian aligns its own
LINUX_FS = uuid.UUID("0FC63DAF-8483-4772-8E79-3D69D8477DE4")
OURS = ("HOM3BOOT", "hom3store", "hom3os")
# what os/src/linux.rs has room for in memory, each file rounded up to the
# card's clusters
KERNEL_CAP, INITRD_CAP, TREE_CAP, LINE_CAP = 64 * MIB, 64 * MIB, 4 * MIB, 64 * 1024
WINDOW_CAP = 0x0800_0000 - 0x0020_0000       # os/src/hv.rs: up to the initial ramdisk
BOOTSEL = re.compile(rb"hom3os\.bootsel=(\d{10}):(\d{3})")
DEFAULT = b"default hom3os"


def stop(why):
    print("== STOP: " + why)
    sys.exit(1)


class Source:
    """A disk image from its front to its end, packed or not."""
    def __init__(self, path):
        self.path, self.pipe = path, None
        with open(path, "rb") as f:
            head = f.read(6)
        if head == b"\xfd7zXZ\x00":
            self.pipe = subprocess.Popen(["xz", "-dc", "-T0", "--", path], stdout=subprocess.PIPE)
            self.f = self.pipe.stdout
        else:
            self.f = open(path, "rb")
        self.at = 0

    def read(self, n):
        out = bytearray()
        while len(out) < n:
            b = self.f.read(n - len(out))
            if not b:
                break
            out += b
        self.at += len(out)
        return bytes(out)

    def skip(self, n):
        while n:
            b = self.read(min(n, MIB))
            if not b:
                stop("%s ends too early" % self.path)
            n -= len(b)

    def done(self, whole):
        """Closed. `whole`: read to its end, and xz says that all of it checks out."""
        if self.pipe is None:
            self.f.close()
            return
        if whole:
            while self.f.read(MIB):
                pass
        self.f.close()
        if self.pipe.wait() != 0 and whole:
            stop("%s is damaged: xz can't unpack all of it" % self.path)


def table(head, what):
    """The GPT in an image's first sectors: [(name, kind, first, last, flags)] by place."""
    if head[SEC:SEC + 8] != b"EFI PART":
        stop("%s has no GPT partition table" % what)
    at, n, size = struct.unpack_from("<QII", head, SEC + 72)
    out = []
    for k in range(min(n, 128)):
        e = head[at * SEC + k * size:at * SEC + (k + 1) * size]
        if len(e) < 128 or not any(e[:16]):
            continue
        first, last, flags = struct.unpack_from("<QQQ", e, 32)
        out.append((e[56:128].decode("utf-16-le").split("\0")[0], uuid.UUID(bytes_le=e[:16]), first, last, flags))
    return sorted(out, key=lambda p: p[2])


def put(f, at, data):
    """Data at a place in a file that is empty there: zeros stay holes."""
    if data.strip(b"\0"):
        f.seek(at)
        f.write(data)


def ext4(sb):
    """(UUID, bytes) of the ext4 file system whose superblock this is, or None."""
    if len(sb) < 1024 or struct.unpack_from("<H", sb, 0x38)[0] != 0xEF53:
        return None
    blocks = struct.unpack_from("<I", sb, 4)[0]
    if struct.unpack_from("<I", sb, 0x60)[0] & 0x80:       # 64bit
        blocks |= struct.unpack_from("<I", sb, 0x150)[0] << 32
    return str(uuid.UUID(bytes=sb[0x68:0x78])), blocks * (1024 << struct.unpack_from("<I", sb, 0x18)[0])


# ---------------------------------------------------------------- lay
def lay(out, card, armbian, gib):
    if os.path.exists(out):
        stop("%s is there already; an image is never written over" % out)
    part = out + ".partial"
    with open(part, "xb") as f:
        # HOM3OS's card, as it is
        s = Source(card)
        head = s.read(64 * SEC)
        parts = table(head, card)
        names = [p[0] for p in parts]
        if "hom3linux" in names:
            stop("%s has HOM3 Linux on it already" % card)
        if tuple(names) != OURS:
            stop("%s isn't a card image of HOM3OS: its partitions are %s, not %s" % (card, ", ".join(names) or "none", ", ".join(OURS)))
        end = parts[-1][3] + 1
        put(f, 0, head)
        at = len(head)
        while at < end * SEC:
            b = s.read(min(MIB, end * SEC - at))
            if not b:
                stop("%s ends before its last partition does: it isn't whole" % card)
            put(f, at, b)
            at += len(b)
        s.done(True)

        # HOM3OS keeps its PIN and your files in its own partition. An image that
        # has something there is a copy of a card somebody used
        _, _, a, z, _ = parts[-1]
        f.flush()
        with open(part, "rb") as g:
            g.seek(a * SEC)
            left = (z + 1 - a) * SEC
            while left > 0:
                b = g.read(min(MIB, left))
                if not b:
                    break                    # zeros stay holes: the file ends before they do
                if b.strip(b"\0"):
                    stop("%s is a card that HOM3OS has been started from, with a PIN and files on it. Take the image as it came" % card)
                left -= len(b)

        # the fourth partition, and room for the table's second copy behind it
        first = (end + ALIGN - 1) // ALIGN * ALIGN
        n = gib * 1024 * 2048
        total = first + n + 2048
        f.truncate(total * SEC)
        front, back = hom3os.gpt(total, parts + [("hom3linux", LINUX_FS, first, first + n - 1, 0)])
        f.seek(0)
        f.write(front)
        f.seek((total - 33) * SEC)
        f.write(back)

        # Armbian's root file system into it
        s = Source(armbian)
        head = s.read(64 * SEC)
        theirs = table(head, armbian)
        if len(theirs) != 1:
            stop("%s has %d partitions. This script knows Armbian's images with one: %s" % (armbian, len(theirs), "the one for the Orange Pi 5 Plus with the vendor kernel"))
        _, _, a, z, _ = theirs[0]
        size = (z + 1 - a) * SEC
        if size > n * SEC:
            stop("Armbian's file system has %.1f GB, and the partition for it %d GiB. Give it more: LINUX_GIB=%d in front of the same command" % (size / 1e9, gib, size // (1 << 30) + 4))
        s.skip(a * SEC - s.at)
        at, left, seen = first * SEC, size, False
        while left:
            b = s.read(min(MIB, left))
            if not b:
                break                        # a trimmed image: the rest is empty
            if not seen:
                seen = True
                if ext4(b[1024:2048]) is None:
                    stop("the partition in %s holds no ext4 file system" % armbian)
            put(f, at, b)
            at += len(b)
            left -= len(b)
        s.done(True)
        f.flush()
    os.rename(part, out)
    print("%d %d" % (first * SEC, n * SEC))


# ---------------------------------------------------------------- boot
def kernel_header(b, what, cap):
    if b[56:60] != b"ARM\x64":
        stop("%s is not an arm64 Linux kernel" % what)
    off, size, flags = struct.unpack_from("<QQQ", b, 8)
    if not flags & 8 or off >= 2 * MIB:
        stop("%s wants a fixed load address, and HOM3OS loads kernels that run anywhere" % what)
    if off + max(size, len(b)) > cap:
        stop("%s needs %d MiB in memory, and HOM3OS has %d for it" % (what, (off + max(size, len(b))) >> 20, cap >> 20))


def with_linux(text, line):
    """HOM3OS's start menu with two entries more. HOM3OS starts HOM3 Linux from
    its BOOT tab and needs neither: they are for whoever puts one behind
    `default` on a PC."""
    if text.count(DEFAULT + b"\n") != 1 or text.index(DEFAULT) + len(DEFAULT) > SEC:
        stop("HOM3BOOT has a start menu that this script doesn't know")
    if re.search(rb"(?m)^label hom3l[id]$", text):
        stop("the start menu has HOM3 Linux in it already")
    own = re.search(rb"(?ms)^label hom3os\n(.*?)(?=^\s*$|^label |\Z)", text)
    lines = own.group(1).decode().splitlines() if own else []
    if len([ln for ln in lines if ln.split()[:1] == ["append"] and "hom3os.display=on" in ln]) != 1:
        stop("the start menu's entry for HOM3OS isn't one that this script knows")
    out = ["", "# HOM3 Linux on the whole machine: HOM3OS starts, sets the screens up and hands over", "label hom3li"]
    for ln in lines:
        if ln.split()[:2] == ["menu", "label"]:
            ln = "    menu label HOM3 Linux (the whole machine)"
        out.append(ln.replace("hom3os.display=on", "hom3os.display=on hom3os.start=linux"))
    out += ["", "# HOM3 Linux without HOM3OS, on the monitor alone", "label hom3ld", "    menu label HOM3 Linux, started directly (the monitor alone)",
            "    kernel /hom3li/Image", "    initrd /hom3li/initrd.img", "    fdt /hom3li/hom3li.dtb", "    append " + line, ""]
    return text.rstrip(b"\n") + b"\n" + "\n".join(out).encode()


def boot(card, folder):
    li = {}
    for name in ("Image", "initrd.img", "cmdline", "hom3li.dtb", "hom3live.dtb", "vmimage"):
        p = os.path.join(folder, name)
        if os.path.exists(p):
            li[name] = open(p, "rb").read()
    for name in ("Image", "initrd.img", "cmdline", "hom3li.dtb"):
        if not li.get(name):
            stop("no %s in %s" % (name, folder))
    kernel_header(li["Image"], "Armbian's kernel", KERNEL_CAP)
    if "vmimage" in li:
        kernel_header(li["vmimage"], "the window's kernel", WINDOW_CAP)
    img = fat.Image(card)
    parts = {p[0]: p for p in table(img.read(0, 64), card)}
    _, _, first, last, _ = parts["HOM3BOOT"]
    old = fat.Vol(img, first).check()
    if old["errors"]:
        stop("HOM3BOOT doesn't check out: %s" % old["errors"][0])
    files = dict(old["files"])
    if any(p.lower().split("/")[0] == "hom3li" for p in list(files) + list(old["dirs"])):
        stop("HOM3BOOT has a /hom3li already")
    menu = next((p for p in files if p.lower() == "extlinux/extlinux.conf"), None)
    if menu is None:
        stop("HOM3BOOT has no start menu (extlinux/extlinux.conf)")

    # the menu goes first: HOM3OS finds its default line by the place on the
    # card that the menu itself names. All of it stays as it is, and HOM3
    # Linux's two entries come behind it
    text = with_linux(files.pop(menu), li["cmdline"].decode().strip())
    at = text.index(DEFAULT)
    vol = fat.mkfs(img, first, last + 1 - first, 16, FAT_SPC, label=b"HOM3BOOT   ", reserved=FAT_RESERVED)
    w = fat.Writer(vol)
    dirs = {"": None}

    def folder_of(path):
        d = path.rsplit("/", 1)[0] if "/" in path else ""
        if d not in dirs:
            dirs[d] = w.mkdir(folder_of(d), d.rsplit("/", 1)[-1])
        return dirs[d]
    d = folder_of(menu)
    lba = vol.clus_lba(w.cur)                # where the next file begins
    text = BOOTSEL.sub(b"hom3os.bootsel=%010d:%03d" % (lba, at), text)
    w.file(d, menu.rsplit("/", 1)[-1], text)
    want = {menu: text}
    for p in sorted(files, key=lambda p: (p.count("/"), p.lower())):
        w.file(folder_of(p), p.rsplit("/", 1)[-1], files[p])
        want[p] = files[p]
    for p in sorted(old["dirs"]):            # folders that hold nothing
        if p:
            folder_of(p + "/x")
    for name, b in li.items():
        w.file(folder_of("hom3li/" + name), name, b)
        want["hom3li/" + name] = b
    w.done()
    img.flush()

    # every file read back
    r = fat.Vol(img, first).check()
    if r["errors"] or r["lost"]:
        stop("HOM3BOOT doesn't check out: %s" % (r["errors"] or r["lost"])[0])
    if img.read(lba)[at:at + len(DEFAULT)] != DEFAULT:
        stop("the menu's default line isn't where the menu says")
    if set(r["files"]) != set(want):
        stop("HOM3BOOT has other files than it should")
    for p, b in want.items():
        if r["files"][p] != b:
            stop("/%s does not read back as written" % p)
    img.close()
    check(card)


# ---------------------------------------------------------------- check
def check(card):
    """What HOM3OS would find: os/src/linux.rs probe() and vblk.rs confine()."""
    img = fat.Image(card)
    total = os.path.getsize(card) // SEC
    parts = table(img.read(0, 64), card)
    by = {p[0]: p for p in parts}
    if tuple(p[0] for p in parts) != OURS + ("hom3linux",):
        stop("the partitions are %s" % ", ".join(p[0] for p in parts))
    for a, b in zip(parts, parts[1:]):
        if a[3] >= b[2]:
            stop("%s reaches into %s" % (a[0], b[0]))
    if parts[-1][3] > total - 34:
        stop("hom3linux reaches past the end of the card")
    vol = fat.Vol(img, by["HOM3BOOT"][2])
    r = vol.check()
    if r["errors"]:
        stop("HOM3BOOT: %s" % r["errors"][0])
    if vol.cb > 4096:
        stop("HOM3BOOT has clusters of %d bytes, and HOM3OS's window needs 4096 at most" % vol.cb)
    short = {k.lower(): v for k, v in r["shorts"].items()}
    got = {k.lower(): v for k, v in r["files"].items()}
    room = lambda n: (n + vol.cb - 1) // vol.cb * vol.cb
    for name, eight, cap in (("Image", b"IMAGE      ", KERNEL_CAP), ("initrd.img", b"INITRD  IMG", INITRD_CAP), ("cmdline", b"CMDLINE    ", LINE_CAP),
                             ("hom3li.dtb", b"HOM3LI  DTB", TREE_CAP), ("hom3live.dtb", b"HOM3LIVEDTB", TREE_CAP), ("vmimage", b"VMIMAGE    ", WINDOW_CAP)):
        p = "hom3li/" + name.lower()
        if p not in got:
            if name in ("hom3live.dtb", "vmimage"):
                continue
            stop("/hom3li/%s is missing" % name)
        if short[p] != eight:
            stop("/hom3li/%s has the short name %r, and HOM3OS looks for %r" % (name, short[p], eight))
        if room(len(got[p])) > cap:
            stop("/hom3li/%s has %.1f MiB, and HOM3OS has room for %d" % (name, len(got[p]) / MIB, cap >> 20))
    m = re.search(rb"(?:^| )root=UUID=([0-9a-fA-F-]{36})(?: |$)", got["hom3li/cmdline"].strip())
    if not m:
        stop("the command line names no root=UUID=")
    _, _, first, last, _ = by["hom3linux"]
    e = ext4(img.read(first + 2, 2))
    if e is None:
        stop("hom3linux holds no ext4 file system")
    if e[0] != m.group(1).decode().lower():
        stop("the command line names the file system %s, and hom3linux is %s" % (m.group(1).decode(), e[0]))
    if e[1] > (last + 1 - first) * SEC:
        stop("the file system is larger than its partition")
    img.close()
    print("== checked the way HOM3OS reads it: HOM3 Linux is there, its file system %s is found" % e[0])
    print("   kernel %.1f MiB, start-up image %.1f MiB of 64, %s" % (len(got["hom3li/image"]) / MIB, len(got["hom3li/initrd.img"]) / MIB,
          "the window's kernel %.1f MiB" % (len(got["hom3li/vmimage"]) / MIB) if "hom3li/vmimage" in got else "no kernel for the window"))


if __name__ == "__main__":
    a = sys.argv[1:]
    if len(a) == 5 and a[0] == "lay" and a[4].isdigit():
        lay(a[1], a[2], a[3], int(a[4]))
    elif len(a) == 3 and a[0] == "boot":
        boot(a[1], a[2])
    elif len(a) == 2 and a[0] == "check":
        check(a[1])
    else:
        print(__doc__)
        sys.exit(2)
