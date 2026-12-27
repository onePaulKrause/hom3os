#!/usr/bin/env python3
"""Packs a folder into a program store: the file a card or a virtual machine
gets beside HOM3OS itself (../card/make.py and ../vm/make.py --store).

    pack.py FOLDER OUT.bin

Two layers, both read by the kernel:

  the file system (src/h3fs.rs), read only. 512 bytes of header: "H3FS0001",
  how many entries (u32), where their table begins and how long it is (u64
  each). An entry: the path's length (u16), the path, its kind (u8: 1 a file,
  2 a folder, 3 a link), its mode (u32), its size and where its bytes begin
  (u64 each), a link's length (u16) and what it points at. Sorted by path,
  byte by byte. The files' bytes follow, each file from a sector of its own.

  the store around it (src/store.rs): eight places of 4 KiB for what is in it,
  then the contents. A place: "HOM3KPRG", the name (64 bytes), the sector its
  bytes begin at on the card (u64), their length (u64), their SHA-256.

A store that exists is never written over.
"""
import hashlib
import os
import struct
import sys

STORE_LBA = 700416          # where a card has its store (src/store.rs, card/make.py)
PLACE, PLACES = 4096, 8
SECTOR = 512
NAME = b"h3fs.img"


def entries(top):
    """(path, kind, mode, size, what a link points at, the file) of everything in the folder"""
    out = []
    for d, folders, files in os.walk(top):
        rel = os.path.relpath(d, top)
        at = lambda n: n if rel == "." else rel + "/" + n
        links = [n for n in folders if os.path.islink(os.path.join(d, n))]
        folders[:] = [n for n in folders if n not in links]
        out += [(at(n), 2, 0o755, 0, b"", None) for n in folders]
        for n in files + links:
            p = os.path.join(d, n)
            if os.path.islink(p):
                out.append((at(n), 3, 0o777, 0, os.readlink(p).encode(), None))
            elif os.path.isfile(p):
                out.append((at(n), 1, 0o755 if os.stat(p).st_mode & 0o100 else 0o644, os.path.getsize(p), b"", p))
            else:
                sys.exit("== STOP: %s is no file, no folder and no link" % p)
    return sorted(out, key=lambda e: e[0].encode())


def up(n):
    return (n + SECTOR - 1) // SECTOR * SECTOR


def file_system(top, write):
    """The image, handed to `write` piece by piece: its length, and how many entries."""
    es = entries(top)

    def line(e, at):
        path = e[0].encode()
        return struct.pack("<H", len(path)) + path + struct.pack("<BIQQ", e[1], e[2], e[3], at) + struct.pack("<H", len(e[4])) + e[4]
    size = sum(len(line(e, 0)) for e in es)
    at = first = up(SECTOR + size)
    table = b""
    rows = []
    for e in es:
        rows.append(line(e, at if e[1] == 1 else 0))
        at += up(e[3]) if e[1] == 1 else 0
    table = b"".join(rows)
    write((b"H3FS0001" + struct.pack("<IQQ", len(es), SECTOR, size)).ljust(SECTOR, b"\0"))
    write(table.ljust(first - SECTOR, b"\0"))
    for e in es:
        if e[1] != 1:
            continue
        left = e[3]
        with open(e[5], "rb") as f:
            while left:
                b = f.read(min(left, 1 << 20))
                if not b:
                    sys.exit("== STOP: %s changed while it was packed" % e[5])
                write(b)
                left -= len(b)
        write(b"\0" * (up(e[3]) - e[3]))
    return at, len(es)


def store(top, out):
    """The store with that folder's file system in it: its length, its SHA-256, and how many entries."""
    if os.path.exists(out):
        sys.exit("== STOP: %s is there already" % out)
    part = out + ".partial"
    inner = hashlib.sha256()
    with open(part, "wb") as f:
        f.write(b"\0" * (PLACE * PLACES))

        def write(b):
            inner.update(b)
            f.write(b)
        n, count = file_system(top, write)
        head = b"HOM3KPRG" + NAME.ljust(64, b"\0") + struct.pack("<QQ", STORE_LBA + PLACE * PLACES // SECTOR, n) + inner.digest()
        f.seek(0)
        f.write(head)
    whole = hashlib.sha256()
    with open(part, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            whole.update(b)
    os.rename(part, out)
    return os.path.getsize(out), whole.hexdigest(), count


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("pack.py FOLDER OUT.bin")
    print("== packed: %d bytes, SHA-256 %s, %d files and folders" % store(*sys.argv[1:]))
