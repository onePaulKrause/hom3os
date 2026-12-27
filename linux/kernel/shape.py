#!/usr/bin/env python3
"""Do Armbian's own modules load into the window's kernel? Said before anybody
starts it.

A kernel like this one keeps a checksum for every function that a module may
call, made from the types in it. Each module carries the checksums it was built
with, and the kernel refuses one that differs.

    shape.py needs MODULES OUT    what the modules in the folder MODULES ask for
    shape.py fits NEEDS SYMVERS   compares that with the kernel's own list

Sources: Linux's Documentation/kbuild/modules.rst (Module.symvers) and
include/linux/module.h (struct modversion_info), the ELF-64 specification.
"""
import lzma
import os
import struct
import subprocess
import sys


def section(b, name):
    """A section of a 64-bit little-endian ELF file, or None."""
    if b[:6] != b"\x7fELF\x02\x01":
        return None
    at, = struct.unpack_from("<Q", b, 40)
    size, n, names = struct.unpack_from("<HHH", b, 58)
    heads = [struct.unpack_from("<IIQQQQ", b, at + k * size) for k in range(n)]
    table = heads[names][4]
    for h in heads:
        start = table + h[0]
        if b[start:b.index(b"\0", start)] == name:
            return b[h[4]:h[4] + h[5]]
    return None


def read(path):
    with open(path, "rb") as f:
        b = f.read()
    if path.endswith(".xz"):
        return lzma.decompress(b)
    if path.endswith(".zst"):
        return subprocess.run(["zstd", "-dcq", path], stdout=subprocess.PIPE, check=True).stdout
    return b


def needs(folder, out):
    n = 0
    with open(out, "w") as f:
        for d, _, files in sorted(os.walk(folder)):
            for name in sorted(files):
                if not name.endswith((".ko", ".ko.xz", ".ko.zst")):
                    continue
                v = section(read(os.path.join(d, name)), b"__versions") or b""
                n += 1
                f.write("module %s\n" % name.split(".ko")[0])
                for k in range(0, len(v) - 63, 64):
                    crc, = struct.unpack_from("<Q", v, k)
                    f.write("%08x %s\n" % (crc & 0xFFFFFFFF, v[k + 8:k + 64].split(b"\0")[0].decode("ascii", "replace")))
    return n


def fits(needed, symvers):
    has = {}
    with open(symvers) as f:
        for line in f:
            w = line.split("\t")
            has[w[1]] = int(w[0], 16)
    modules, bad, name = 0, {}, ""
    with open(needed) as f:
        for line in f:
            a, b = line.split()
            if a == "module":
                modules, name = modules + 1, b
            elif has.get(b, int(a, 16)) != int(a, 16):
                bad.setdefault(name, b)
    if not modules:
        print("   modules: this Armbian has none")
        return
    print("   modules: %d of Armbian's %d fit the window's kernel" % (modules - len(bad), modules))
    if bad:
        some = sorted(bad.items())[:4]
        print("   These don't load in the window, and what needs them doesn't work there: %s%s"
              % (", ".join("%s (%s)" % x for x in some), " and %d more" % (len(bad) - 4) if len(bad) > 4 else ""))


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "needs":
        needs(sys.argv[2], sys.argv[3])
    elif len(sys.argv) == 4 and sys.argv[1] == "fits":
        fits(sys.argv[2], sys.argv[3])
    else:
        print(__doc__)
        sys.exit(2)
