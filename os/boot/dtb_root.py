#!/usr/bin/env python3
"""A flattened device tree read the way a boot loader reads it (the header,
the structure block, the strings block): is it the tree of the board it is
meant for? It reads a U-Boot FIT as well, which is a flattened device tree
too.

    dtb_root.py <blob> <model> <first compatible> [<next compatible> ...]

exits 0 when the blob's root node carries exactly that model and its
compatible list begins with those names; otherwise says what it found.
"""
import struct
import sys

MAGIC = 0xD00DFEED
BEGIN, END, PROP, NOP, FINISH = 1, 2, 3, 4, 9


def walk(blob):
    """(node path, property name, value bytes) for every property, in order;
    ValueError on anything that is not a well-formed blob."""
    if len(blob) < 40:
        raise ValueError("shorter than a header")
    magic, total, off_struct, off_strings, _rsv, version, _last, _cpu, size_strings, size_struct = struct.unpack_from(">10I", blob, 0)
    if magic != MAGIC:
        raise ValueError("no device tree magic (0x%08x)" % magic)
    if total > len(blob) or off_struct + size_struct > total or off_strings + size_strings > total or version < 16:
        raise ValueError("header sizes outside the blob (total %d, blob %d)" % (total, len(blob)))
    out = []
    path = []
    o = off_struct
    end = off_struct + size_struct
    while o + 4 <= end:
        tok = struct.unpack_from(">I", blob, o)[0]
        o += 4
        if tok == BEGIN:
            z = blob.index(b"\0", o)
            path.append(blob[o:z].decode("ascii", "replace"))
            o = (z + 1 + 3) & ~3
        elif tok == END:
            if not path:
                raise ValueError("unbalanced END_NODE")
            path.pop()
        elif tok == PROP:
            ln, nameoff = struct.unpack_from(">II", blob, o)
            o += 8
            z = blob.index(b"\0", off_strings + nameoff)
            name = blob[off_strings + nameoff:z].decode("ascii", "replace")
            if o + ln > end:
                raise ValueError("a property runs past the structure block")
            p = "/" + "/".join(path[1:]) if len(path) > 1 else "/"
            out.append((p, name, blob[o:o + ln]))
            o = (o + ln + 3) & ~3
        elif tok == NOP:
            continue
        elif tok == FINISH:
            return out
        else:
            raise ValueError("unknown token %d at %d" % (tok, o - 4))
    raise ValueError("no END token")


def strings(v):
    return [s.decode("ascii", "replace") for s in v.rstrip(b"\0").split(b"\0")] if v else []


def node(blob, path):
    """{property: value bytes} of one node."""
    return {n: v for p, n, v in walk(blob) if p == path}


def children(blob, path):
    """The names of a node's direct children."""
    pre = path.rstrip("/") + "/"
    seen = []
    for p, _n, _v in walk(blob):
        if p.startswith(pre):
            c = p[len(pre):].split("/")[0]
            if c and c not in seen:
                seen.append(c)
    return seen


def main():
    if len(sys.argv) < 4:
        print("usage: dtb_root.py <blob> <model> <compatible> [...]")
        return 2
    blob = open(sys.argv[1], "rb").read()
    try:
        root = node(blob, "/")
    except ValueError as e:
        print("not a device tree: %s" % e)
        return 1
    model = root.get("model", b"").rstrip(b"\0").decode("ascii", "replace")
    compat = strings(root.get("compatible", b""))
    want = sys.argv[3:]
    if model != sys.argv[2] or compat[:len(want)] != want:
        print("root node: model %r, compatible %s (wanted %r, %s)" % (model, compat, sys.argv[2], want))
        return 1
    print("root node: model %r, compatible %s" % (model, ", ".join(compat)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
