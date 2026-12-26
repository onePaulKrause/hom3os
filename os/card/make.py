#!/usr/bin/env python3
"""A card image with HOM3OS alone on it, made from files.

    make.py OUT.img --loader u-boot-rockchip.bin --kernel hom3os.bin
                 --tree board.dtb --panel panel.txt [--store store.bin]
                 [--add NAME=FILE ...]

Without --store the card has no program image: HOM3OS starts to its own
screens and its prompt, with no app.

Nothing in it comes from a card: a new partition table, a new boot partition
and the program store go into an empty file, so nothing that was ever deleted
anywhere can be in it. No root rights, nothing mounted.

    sector 0        a new GPT (three partitions, the first marked bootable)
    sector 64       U-Boot (its first stage, and U-Boot itself at 16384)
    sector 32768    HOM3BOOT, 256 MiB, FAT16: HOM3OS, the board's device tree,
                    the start menu, panel.txt (what panel may be plugged in,
                    or none), the licenses
    sector 700416   hom3store: the program image (Python, the app and the
                    engine), read only
    sector 2764800  hom3os: empty; HOM3OS keeps its PIN and your files there

An OUT.img that exists is never written over. The finished file is read back
part by part before it gets its name.
"""
import argparse
import hashlib
import os
import struct
import sys
import uuid
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fat_model as fat

SEC = 512
LOADER = 64
ITB = 16384
BOOT, BOOT_N = 32768, 256 * 2048
STORE, STORE_END = 700416, 2764800          # src/store.rs STORE_LBA
REGION = STORE_END
REGION_N = (2048 + 2 * 526_336 + 2047) // 2048 * 2048   # overlay.rs OFFSET_SECTORS + 2 * SLOT_SECTORS
TOTAL = REGION + REGION_N + 2048
BASIC_DATA = uuid.UUID("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7")
RESERVED = uuid.UUID("8DA63339-0007-60C0-C436-083AC8230908")
BOOTABLE = 1 << 2                            # GPT attribute: a start menu is in this one

# the start menu; bootsel is where its "default" line lies on the card
OFF = "hom3os.smp=off hom3os.cpufreq=off hom3os.rga=off hom3os.usb=off hom3os.isolation=off"
MENU = """# HOM3OS. U-Boot starts the entry that the default line names, at once. It
# asks nothing on the serial line: with nothing plugged in there, one stray
# byte would be an answer, and the start would wait for the rest of it.
# To start another entry, put its label behind default, on a PC: onecore,
# screen or serial.
# panel.txt says what MIPI panel may be plugged in.
prompt 0
default hom3os

label hom3os
    menu label HOM3OS
    kernel /hom3os.bin
    initrd /panel.txt
    fdt /{tree}
    append hom3os.display=on hom3os.bootsel={sel}

label onecore
    menu label HOM3OS recovery: one core, no USB
    kernel /hom3os.bin
    initrd /panel.txt
    fdt /{tree}
    append hom3os.display=on hom3os.sched=off {off} hom3os.bootsel={sel}

label screen
    menu label HOM3OS recovery: the screen alone
    kernel /hom3os.bin
    initrd /panel.txt
    fdt /{tree}
    append hom3os.display=on hom3os.touch=off hom3os.audio=off hom3os.hdmi=off {off} hom3os.bootsel={sel}

label serial
    menu label HOM3OS recovery: serial only
    kernel /hom3os.bin
    fdt /{tree}
    append hom3os.display=off hom3os.mmu=off {off}
"""


def stop(why):
    print("== STOP: " + why)
    sys.exit(1)


def panel_file(path):
    """panel.txt as HOM3OS reads it (src/panel.rs), looked at before it goes on a
    card: its size, and that every setting has the bytes it says."""
    b = open(path, "rb").read()
    try:
        lines = b.decode("ascii").splitlines()
    except UnicodeDecodeError:
        stop("%s is not plain text" % path)
    words, n = {}, 0
    for k, l in enumerate(lines, 1):
        w = l.split("#")[0].split()
        if not w:
            continue
        if w[0] in ("name", "clock", "across", "down", "lanes"):
            words[w[0]] = w[1:]
            continue
        try:
            v = [int(x, 16) for x in w]
        except ValueError:
            stop("%s, line %d: %s" % (path, k, l))
        if len(v) < 3 or max(v) > 255 or v[2] != len(v) - 3:
            stop("%s, line %d is no setting: %s" % (path, k, l))
        n += 1
    if not words and not n:
        return b, 0             # remarks alone: it describes no panel, and HOM3OS says so at its start
    if words.get("across", [""])[0] != "800" or words.get("down", [""])[0] != "1280" or not n:
        stop("%s describes no panel of 800 x 1280 with settings (a file with remarks alone describes none, and that is fine)" % path)
    if not (words.get("clock") and words.get("lanes")):
        stop("%s has settings, but not all of clock, across, down and lanes" % path)
    return b, n


def gpt(total, parts):
    """Both copies of a GPT, their checksums right: (sectors 0 to 33, the last 33)."""
    ents = bytearray(128 * 128)
    for k, (name, kind, first, last, flags) in enumerate(parts):
        n = name.encode("utf-16-le")
        ents[k * 128:(k + 1) * 128] = kind.bytes_le + uuid.uuid4().bytes_le + struct.pack("<QQQ", first, last, flags) + n + bytes(72 - len(n))
    disk = uuid.uuid4().bytes_le

    def header(me, other, at):
        h = bytearray(92)
        struct.pack_into("<8sIIIIQQQQ16sQIII", h, 0, b"EFI PART", 0x10000, 92, 0, 0, me, other, 34, total - 34, disk, at, 128, 128, zlib.crc32(bytes(ents)))
        struct.pack_into("<I", h, 16, zlib.crc32(bytes(h)))
        return bytes(h).ljust(SEC, b"\0")
    mbr = bytearray(SEC)
    struct.pack_into("<B3sB3sII", mbr, 446, 0, b"\0\2\0", 0xEE, b"\xff\xff\xff", 1, min(total - 1, 0xFFFFFFFF))
    mbr[510:512] = b"\x55\xaa"
    return bytes(mbr) + header(1, total - 1, 2) + bytes(ents), bytes(ents) + header(total - 1, 1, total - 33)


def copy_in(img, lba, path):
    """A file at a sector; its SHA-256."""
    h = hashlib.sha256()
    with open(path, "rb") as f:
        img.f.seek(lba * SEC)
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
            if block.strip(b"\0"):
                img.f.write(block)
            else:
                img.f.seek(len(block), 1)
    return h.hexdigest()


def digest_at(img, lba, size):
    h = hashlib.sha256()
    img.f.seek(lba * SEC)
    while size:
        b = img.f.read(min(size, 1 << 20))
        if not b:
            break
        h.update(b)
        size -= len(b)
    return h.hexdigest()


def main():
    p = argparse.ArgumentParser(description="A card image with HOM3OS alone on it.")
    p.add_argument("out")
    for k in ("loader", "kernel", "tree", "panel"):
        p.add_argument("--" + k, required=True)
    p.add_argument("--store")
    p.add_argument("--add", action="append", default=[], metavar="NAME=FILE")
    a = p.parse_args()
    if os.path.exists(a.out):
        stop("%s is there already; an image is never written over" % a.out)
    given = ["loader", "kernel", "tree", "panel"] + (["store"] if a.store else [])
    for k in given:
        if not os.path.isfile(getattr(a, k)):
            stop("no %s: %s" % (k, getattr(a, k)))

    # what goes in is what it says it is
    size = dict({"store": 0}, **{k: os.path.getsize(getattr(a, k)) for k in given})
    head = open(a.loader, "rb").read((ITB - LOADER) * SEC + 4)
    if head[:4] != b"RKNS" or head[-4:] != b"\xd0\x0d\xfe\xed":
        stop("%s is not U-Boot for this chip's card (its first stage at the start, U-Boot's FIT %d sectors on)" % (a.loader, ITB - LOADER))
    if LOADER + (size["loader"] + SEC - 1) // SEC > BOOT:
        stop("U-Boot reaches the boot partition (%d bytes)" % size["loader"])
    kernel = open(a.kernel, "rb").read()
    if kernel[56:60] != b"ARMd":
        stop("%s is not an arm64 image" % a.kernel)
    tree = open(a.tree, "rb").read()
    if tree[:4] != b"\xd0\x0d\xfe\xed" or struct.unpack(">I", tree[4:8])[0] != len(tree):
        stop("%s is not a device tree" % a.tree)
    panel, settings = panel_file(a.panel)
    if a.store and open(a.store, "rb").read(8) != b"HOM3KPRG":
        stop("%s is not a program store" % a.store)
    if STORE + (size["store"] + SEC - 1) // SEC > STORE_END:
        stop("the program store does not fit its partition (%d bytes)" % size["store"])

    part = a.out + ".partial"
    if os.path.exists(part):
        stop("%s is there: a run stopped halfway; delete it first" % part)
    try:
        fat.sparse(part, TOTAL)
        img = fat.Image(part)
        front, back = gpt(TOTAL, [
            ("HOM3BOOT", BASIC_DATA, BOOT, BOOT + BOOT_N - 1, BOOTABLE),
            ("hom3store", RESERVED, STORE, STORE_END - 1, 0),
            ("hom3os", RESERVED, REGION, REGION + REGION_N - 1, 0),
        ])
        img.write(0, front)
        img.write(TOTAL - 33, back)
        loader = copy_in(img, LOADER, a.loader)

        # the boot partition. The menu first: HOM3OS finds its "default" line
        # by the place on the card that the menu itself names
        vol = fat.mkfs(img, BOOT, BOOT_N, 16, 16, label=b"HOM3BOOT   ", reserved=16)
        w = fat.Writer(vol)
        name = "board.dtb"
        d = w.mkdir(None, "extlinux")
        at = MENU.index("default hom3os\n")
        text = MENU.format(tree=name, off=OFF, sel="%010d:%03d" % (0, 0)).encode()
        if text[at:at + 14] != b"default hom3os" or at + 14 > SEC:
            stop("the menu's default line is not in its first sector")
        lba = vol.clus_lba(w.cur)                # where the next file begins
        text = MENU.format(tree=name, off=OFF, sel="%010d:%03d" % (lba, at)).encode()
        w.file(d, "extlinux.conf", text)
        w.file(None, "hom3os.bin", kernel)
        w.file(None, name, tree)
        w.file(None, "panel.txt", panel)
        for x in a.add:
            n, _, f = x.partition("=")
            w.file(None, n, open(f, "rb").read())
        w.done()
        store = copy_in(img, STORE, a.store) if a.store else None
        img.flush()

        # read back
        if img.read(lba)[at:at + 14] != b"default hom3os":
            stop("the menu's default line is not where the menu says (sector %d, byte %d)" % (lba, at))
        if digest_at(img, LOADER, size["loader"]) != loader or (a.store and digest_at(img, STORE, size["store"]) != store):
            stop("the boot loader or the program store does not read back as written")
        r = fat.Vol(img, BOOT).check()
        if r["errors"] or r.get("lost"):
            stop("the boot partition does not check out: %s" % (r["errors"] or r["lost"]))
        got = {k.lower(): v for k, v in r["files"].items()}
        want = {"hom3os.bin": kernel, "board.dtb": tree, "panel.txt": panel, "extlinux/extlinux.conf": text}
        want.update({x.partition("=")[0].lower(): open(x.partition("=")[2], "rb").read() for x in a.add})
        for k, v in want.items():
            if got.get(k) != v:
                stop("/%s does not read back as written" % k)
        img.f.seek(REGION * SEC)
        if img.f.read(64 * SEC).strip(b"\0"):
            stop("HOM3OS's own partition is not empty")
        img.close()
        os.rename(part, a.out)
    finally:
        if os.path.exists(part):
            os.remove(part)
    print("== image: %s, %d bytes (%.2f GB), for a card of 4 GB or more" % (a.out, TOTAL * SEC, TOTAL * SEC / 1e9))
    print("   U-Boot %d bytes, HOM3OS %d, its device tree %d, %s" % (size["loader"], size["kernel"], size["tree"], "program store %d" % size["store"] if a.store else "no program store"))
    print("   panel.txt: %s" % ("%d settings of a panel that may be plugged in" % settings if settings else "it describes no panel: the HDMI monitor is the screen"))
    print("   every part read back; HOM3OS's own partition is empty")
    return 0


if __name__ == "__main__":
    sys.exit(main())
