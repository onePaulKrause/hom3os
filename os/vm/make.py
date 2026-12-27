#!/usr/bin/env python3
"""HOM3OS for a virtual machine: one folder in a zip, for QEMU on a PC or a Mac.

    make.py OUT.zip --kernel hom3os-vm.bin [--store store.bin]
                    [--add NAME=FILE ...] [--raw DISK.img]

In the zip:

    hom3os-vm.bin        the kernel; QEMU starts it itself, so there is no boot
                         loader and no device tree here
    hom3os-disk.qcow2    its disk, laid out like a card (../card/make.py): a
                         partition with the texts below, the program store, and
                         an empty partition for the PIN and the files. In QEMU's
                         own format, packed: it takes the room of what is in it
    start-windows.cmd, start-mac.command, start-linux.sh, README.txt
    and every --add file, which also goes onto the disk's first partition

Without --store it is HOM3OS alone. --raw keeps the plain disk as well.
A file that exists is never written over. The disk is read back, piece by
piece, before the zip gets its name.

The format: "Qcow2 Image File Format", in QEMU's own documentation.
"""
import argparse
import hashlib
import os
import re
import struct
import sys
import tempfile
import zipfile
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "card"))
import make as card  # noqa: E402

fat, SEC, stop = card.fat, card.SEC, card.stop
FOLDER = "hom3os-vm"
KERNEL, DISK = "hom3os-vm.bin", "hom3os-disk.qcow2"
STARTS = {"start-windows.cmd": 0o644, "start-mac.command": 0o755, "start-linux.sh": 0o755}
BITS = 16                       # a piece of the disk: 64 KiB
PIECE = 1 << BITS


def raw_disk(path, store, texts):
    """The plain disk: partitions, the texts, the program store."""
    if store:
        if open(store, "rb").read(8) != b"HOM3KPRG":
            stop("%s is not a program store" % store)
        if card.STORE + (os.path.getsize(store) + SEC - 1) // SEC > card.STORE_END:
            stop("the program store does not fit its partition (%d bytes)" % os.path.getsize(store))
    fat.sparse(path, card.TOTAL)
    img = fat.Image(path)
    front, back = card.gpt(card.TOTAL, [
        ("HOM3BOOT", card.BASIC_DATA, card.BOOT, card.BOOT + card.BOOT_N - 1, 0),
        ("hom3store", card.RESERVED, card.STORE, card.STORE_END - 1, 0),
        ("hom3os", card.RESERVED, card.REGION, card.REGION + card.REGION_N - 1, 0),
    ])
    img.write(0, front)
    img.write(card.TOTAL - 33, back)
    w = fat.Writer(fat.mkfs(img, card.BOOT, card.BOOT_N, 16, 16, label=b"HOM3BOOT   ", reserved=16))
    for name, data in texts:
        w.file(None, name, data)
    w.done()
    want = card.copy_in(img, card.STORE, store) if store else None
    img.flush()
    if store and card.digest_at(img, card.STORE, os.path.getsize(store)) != want:
        stop("the program store does not read back as written")
    r = fat.Vol(img, card.BOOT).check()
    got = {k.lower(): v for k, v in r["files"].items()}
    if r["errors"] or r.get("lost") or any(got.get(n.lower()) != d for n, d in texts):
        stop("the disk's first partition does not check out: %s" % (r["errors"] or r.get("lost") or "a file differs"))
    img.close()


def pack(raw, out):
    """The plain disk in QEMU's qcow2 format, version 3, each piece that has
    anything in it packed by itself (deflate, as the format wants it)."""
    size = os.path.getsize(raw)
    pieces = (size + PIECE - 1) // PIECE
    per = PIECE // 8                                   # pieces one second-level table names
    n1 = (pieces + per - 1) // per
    l2 = [None] * n1
    used = {}                                          # how often each piece of the file is spoken of
    def use(a, b):
        for k in range(a >> BITS, ((b - 1) >> BITS) + 1):
            used[k] = used.get(k, 0) + 1
    # the head, then the first table; the second-level tables, the pieces and the counts follow
    at = 2 * PIECE
    with open(raw, "rb") as f, open(out, "wb") as o:
        for k in range(pieces):
            b = f.read(PIECE)
            if not b.strip(b"\0"):
                continue
            t = k // per
            if l2[t] is None:
                l2[t] = [0] * per
            b = b.ljust(PIECE, b"\0")
            z = zlib.compressobj(6, zlib.DEFLATED, -12, 9)
            c = z.compress(b) + z.flush()
            if len(c) < PIECE - 1024:
                more = (at + len(c) - 1) // 512 - at // 512
                l2[t][k % per] = 1 << 62 | more << (62 - (BITS - 8)) | at
                o.seek(at)
                o.write(c)
                use(at // 512 * 512, (at // 512 + more + 1) * 512)
                at += len(c)
            else:
                at = (at + PIECE - 1) // PIECE * PIECE
                l2[t][k % per] = 1 << 63 | at
                o.seek(at)
                o.write(b)
                use(at, at + PIECE)
                at += PIECE
        l1 = []
        for t in l2:
            if t is None:
                l1.append(0)
                continue
            at = (at + PIECE - 1) // PIECE * PIECE
            o.seek(at)
            o.write(struct.pack(">%dQ" % per, *t))
            use(at, at + PIECE)
            l1.append(1 << 63 | at)
            at += PIECE
        o.seek(PIECE)
        o.write(struct.pack(">%dQ" % len(l1), *l1).ljust(PIECE, b"\0"))
        use(0, 2 * PIECE)
        # the counts: blocks of 32768 of them, and one table that names the blocks
        at = (at + PIECE - 1) // PIECE * PIECE
        first = at >> BITS
        blocks = 1
        while (first + blocks + 1 + PIECE // 2 - 1) // (PIECE // 2) > blocks:
            blocks += 1
        use(at, at + (blocks + 1) * PIECE)
        for b in range(blocks):
            o.seek(at + b * PIECE)
            o.write(struct.pack(">%dH" % (PIECE // 2), *[used.get(b * (PIECE // 2) + i, 0) for i in range(PIECE // 2)]))
        table = at + blocks * PIECE
        o.seek(table)
        o.write(struct.pack(">%dQ" % blocks, *[at + b * PIECE for b in range(blocks)]).ljust(PIECE, b"\0"))
        o.seek(0)
        o.write(struct.pack(">4sIQIIQIIQQIIQQQQII", b"QFI\xfb", 3, 0, 0, BITS, size, 0, len(l1), PIECE, table, 1, 0, 0, 0, 0, 0, 4, 104) + bytes(8))


def unpack_same(raw, out):
    """Every piece of the packed disk, found by its own tables, against the plain one."""
    with open(raw, "rb") as r, open(out, "rb") as f:
        head = f.read(104)
        size, n1, l1at = struct.unpack_from(">Q", head, 24)[0], struct.unpack_from(">I", head, 36)[0], struct.unpack_from(">Q", head, 40)[0]
        if size != os.path.getsize(raw):
            return False
        f.seek(l1at)
        l1 = struct.unpack(">%dQ" % n1, f.read(8 * n1))
        for e in l1:
            t = (0,) * (PIECE // 8)
            if e:
                f.seek(e & ~(1 << 63))
                t = struct.unpack(">%dQ" % (PIECE // 8), f.read(PIECE))
            for d in t:
                want = r.read(PIECE)
                if not want:
                    return True
                if not d:
                    got = bytes(PIECE)
                elif d >> 62 & 1:
                    x = 62 - (BITS - 8)
                    at, more = d & ((1 << x) - 1), d >> x & ((1 << (BITS - 8)) - 1)
                    f.seek(at)
                    got = zlib.decompressobj(-12).decompress(f.read((more + 1) * 512 - at % 512), PIECE)
                else:
                    f.seek(d & ~(1 << 63))
                    got = f.read(PIECE)
                if got[:len(want)] != want:
                    return False
        return not r.read(1)


def lines_for(text, app):
    """README.txt has lines for the download with the app and for HOM3OS alone."""
    keep, drop = ("@app ", "@alone ") if app else ("@alone ", "@app ")
    out = [l[len(keep):] if l.startswith(keep) else l for l in text.split("\n") if not l.startswith(drop)]
    return re.sub(r"\n{3,}", "\n\n", "\n".join(out))


def main():
    p = argparse.ArgumentParser(description="HOM3OS for a virtual machine, in a zip.")
    p.add_argument("out")
    p.add_argument("--kernel", required=True)
    p.add_argument("--store")
    p.add_argument("--add", action="append", default=[], metavar="NAME=FILE")
    p.add_argument("--raw")
    a = p.parse_args()
    for f in (a.out, a.raw):
        if f and os.path.exists(f):
            stop("%s is there already; a file is never written over" % f)
    kernel = open(a.kernel, "rb").read()
    if kernel[56:60] != b"ARMd" or b"linux,dummy-virt" not in kernel:
        stop("%s is not HOM3OS for a virtual machine (bash build.sh vm makes hom3os-vm.bin)" % a.kernel)
    texts = [(x.partition("=")[0], open(x.partition("=")[2], "rb").read()) for x in a.add]
    readme = lines_for(open(os.path.join(HERE, "README.txt"), encoding="utf-8").read(), bool(a.store))
    if any(ord(c) > 126 for c in readme):
        stop("README.txt has a letter that not every editor shows")
    with tempfile.TemporaryDirectory(dir=os.path.dirname(os.path.abspath(a.out))) as tmp:
        raw, disk, part = a.raw or os.path.join(tmp, "disk.img"), os.path.join(tmp, DISK), os.path.join(tmp, "out.zip")
        raw_disk(raw, a.store, texts)
        pack(raw, disk)
        if not unpack_same(raw, disk):
            stop("the packed disk does not read back as the plain one")
        with zipfile.ZipFile(part, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as z:
            def put(name, data, mode=0o644, how=None):
                i = zipfile.ZipInfo("%s/%s" % (FOLDER, name), (2026, 1, 1, 0, 0, 0))
                i.create_system, i.external_attr = 3, (0o100000 | mode) << 16
                i.compress_type = zipfile.ZIP_DEFLATED if how is None else how
                if isinstance(data, bytes):
                    z.writestr(i, data)
                else:
                    with open(data[0], "rb") as f, z.open(i, "w", force_zip64=True) as o:
                        for b in iter(lambda: f.read(1 << 20), b""):
                            o.write(b)
            put("README.txt", readme.replace("\n", "\r\n").encode())
            for n, mode in STARTS.items():
                b = open(os.path.join(HERE, n), "rb").read().replace(b"\r\n", b"\n")
                put(n, b.replace(b"\n", b"\r\n") if n.endswith(".cmd") else b, mode)
            put(KERNEL, kernel)
            put(DISK, (disk,), how=zipfile.ZIP_STORED)      # packed already
            for n, b in texts:
                put(n, b)
        with zipfile.ZipFile(part) as z:
            if z.testzip():
                stop("the zip does not read back")
            h = hashlib.sha256()
            with z.open("%s/%s" % (FOLDER, DISK)) as f:
                for b in iter(lambda: f.read(1 << 20), b""):
                    h.update(b)
            if h.hexdigest() != hashlib.file_digest(open(disk, "rb"), "sha256").hexdigest():
                stop("the disk in the zip is not the one that was made")
        size = os.path.getsize(disk)
        os.rename(part, a.out)
    print("== virtual machine: %s, %d bytes: HOM3OS %d, its disk %d, %s" % (a.out, os.path.getsize(a.out), len(kernel), size, "program store %d" % os.path.getsize(a.store) if a.store else "no program store"))
    print("   every piece of the disk read back; the partition for the PIN and the files is empty")
    return 0


if __name__ == "__main__":
    sys.exit(main())
