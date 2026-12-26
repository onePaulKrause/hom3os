#!/usr/bin/env python3
"""Patch the kernel's function names into hom3os.bin (src/syms.rs reads them
in crash reports). build.sh runs this after objcopy:

    syms.py <elf> <hom3os.bin> <nm>

The ELF's text symbols (nm -n --defined-only -C) become a table at the
"H3SYMTAB" placeholder inside the binary: u32 count, u32 bytes, then per
entry u64 address, u8 length, the name; sorted by address. HOM3OS's own
functions come first; core/alloc/compiler-builtins fill what room is left
(64 KiB in all). Names lose the hom3os:: prefix and the ::h<hash> tail."""
import re, struct, subprocess, sys

MAGIC = b"H3SYMTAB"
CAP = 65536
HEADER = 16
MAX_NAME = 60


def clean(name):
    name = re.sub(r"::h[0-9a-f]{16}$", "", name)
    if name.startswith("hom3os::"):
        name = name[len("hom3os::"):]
    name = re.sub(r"\s+", "", name)
    return name[:MAX_NAME]


def symbols(nm_lines):
    """[(addr, name)] from nm's output, the kernel's own first within each
    address order; duplicates at one address keep the first."""
    own, other = [], []
    for line in nm_lines:
        parts = line.split(None, 2)
        if len(parts) < 3 or parts[1] not in ("T", "t", "W", "w"):
            continue
        try:
            addr = int(parts[0], 16)
        except ValueError:
            continue
        name = clean(parts[2].strip())
        if not name or name.startswith("$") or name.startswith(".L"):
            continue
        (other if re.match(r"^(core|alloc|compiler_builtins|std)::", name) else own).append((addr, name))
    return own, other


def build(own, other):
    chosen = {}
    for addr, name in own + other:
        if addr in chosen:
            continue
        need = HEADER + sum(9 + len(n.encode()) for n in chosen.values()) + 9 + len(name.encode())
        if need > CAP:
            if (addr, name) in own:
                continue  # a long own name that does not fit: skip it, keep going
            break
        chosen[addr] = name
    entries = sorted(chosen.items())
    body = b"".join(struct.pack("<QB", a, len(n.encode())) + n.encode() for a, n in entries)
    table = MAGIC + struct.pack("<II", len(entries), HEADER + len(body)) + body
    assert len(table) <= CAP
    return table, len(entries)


def patch(image, table):
    pos = image.find(MAGIC)
    if pos < 0 or image.find(MAGIC, pos + 1) >= 0:
        raise SystemExit("syms: the placeholder is not in the image exactly once (src/syms.rs)")
    if pos + CAP > len(image):
        raise SystemExit("syms: the placeholder is cut short in the image")
    return image[:pos] + table + bytes(CAP - len(table)) + image[pos + CAP:]


def main():
    elf, binary, nm = sys.argv[1], sys.argv[2], sys.argv[3]
    out = subprocess.run([nm, "-n", "--defined-only", "-C", elf], capture_output=True, text=True)
    if out.returncode != 0:
        raise SystemExit("syms: %s failed: %s" % (nm, out.stderr.strip()[:200]))
    own, other = symbols(out.stdout.splitlines())
    table, n = build(own, other)
    image = open(binary, "rb").read()
    open(binary, "wb").write(patch(image, table))
    print("symbols: %d function names (%d KiB) patched into %s for crash reports (%d of HOM3OS's own, %d others)" % (n, (len(table) + 1023) // 1024, binary, len(own), len(other)))


if __name__ == "__main__":
    main()
