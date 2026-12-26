"""FAT16 and FAT32 volumes written here to the on-disk formats, and a checker
of a volume's structure in the manner of fsck.fat -n, both independent of
the kernel's src/fatw.rs.

Sources, as fatw.rs: Microsoft's FAT32 File System Specification (fatgen103):
the BPB, the FAT type by cluster count, FAT entries, FSInfo, directory
entries, long names and their checksum. Written from the specification, not
from fatw.rs: the two are meant to disagree wherever either is wrong.

The checker reads every file and folder from the root, follows every chain
in the first FAT in use, and reports: a chain that leaves the volume, ends
early, runs on past a file's size or loops; a cluster two names own
(cross-link); clusters taken that no name owns (lost: allowed where a power
cut may leave them, and counted); FATs that differ where they mirror;
FSInfo's free count when it claims to know it; long names whose pieces are
out of order, whose checksum is not their short name's, or that stand alone
(orphans); entries after a folder's end marker; two names alike in a folder.
"""
import struct

SEC = 512


class Image:
    """A disk image file, sector by sector."""
    def __init__(self, path):
        self.path = path
        self.f = open(path, "r+b")
    def read(self, lba, n=1):
        self.f.seek(lba * SEC)
        return self.f.read(n * SEC).ljust(n * SEC, b"\0")
    def write(self, lba, data):
        assert len(data) % SEC == 0
        self.f.seek(lba * SEC)
        self.f.write(data)
    def flush(self):
        self.f.flush()
    def close(self):
        self.f.close()


def lfn_sum(short):
    s = 0
    for c in short:
        s = (((s & 1) << 7) + (s >> 1) + c) & 0xFF
    return s


def short_ok(c):
    return chr(c).isupper() or chr(c).isdigit() or chr(c) in "$%'-_@~`!(){}^#&" or c >= 0x80


class Vol:
    """A FAT volume at `base` of `img`: geometry from its boot sector."""
    def __init__(self, img, base):
        self.img, self.base = img, base
        bs = img.read(base)
        self.bs = bs
        if bs[510:512] != b"\x55\xaa":
            raise ValueError("no boot sector signature")
        self.bps = struct.unpack_from("<H", bs, 11)[0]
        self.spc = bs[13]
        self.reserved = struct.unpack_from("<H", bs, 14)[0]
        self.nfats = bs[16]
        self.root_ent = struct.unpack_from("<H", bs, 17)[0]
        t16 = struct.unpack_from("<H", bs, 19)[0]
        self.total = t16 if t16 else struct.unpack_from("<I", bs, 32)[0]
        f16 = struct.unpack_from("<H", bs, 22)[0]
        self.fat_sz = f16 if f16 else struct.unpack_from("<I", bs, 36)[0]
        self.root_secs = (self.root_ent * 32 + SEC - 1) // SEC
        self.root_lba = self.reserved + self.nfats * self.fat_sz
        self.data_lba = self.root_lba + self.root_secs
        self.clusters = (self.total - self.data_lba) // self.spc
        self.bits = 12 if self.clusters < 4085 else 16 if self.clusters < 65525 else 32
        self.root_clus = struct.unpack_from("<I", bs, 44)[0] if self.bits == 32 else 0
        flags = struct.unpack_from("<H", bs, 40)[0] if self.bits == 32 else 0
        self.mirror = not (flags & 0x80)
        self.active = flags & 0x0F
        self.fsinfo = struct.unpack_from("<H", bs, 48)[0] if self.bits == 32 else 0
        self.cb = self.spc * SEC
        self.eoc = 0x0FFFFFFF if self.bits == 32 else 0xFFFF

    # ---- the FAT
    def fat_bytes(self, k):
        return self.img.read(self.base + self.reserved + k * self.fat_sz, self.fat_sz)
    def fat_list(self, k=None):
        if k is None:
            k = 0 if self.mirror else self.active
        raw = self.fat_bytes(k)
        n = self.clusters + 2
        if self.bits == 32:
            return [v & 0x0FFFFFFF for v in struct.unpack_from("<%dI" % n, raw, 0)]
        return list(struct.unpack_from("<%dH" % n, raw, 0))
    def is_eoc(self, v):
        return v >= (0x0FFFFFF8 if self.bits == 32 else 0xFFF8)
    def clus_lba(self, c):
        return self.base + self.data_lba + (c - 2) * self.spc

    def chain(self, fat, first, limit=None):
        """The clusters of a chain; raises on a broken one."""
        out, c, seen = [], first, set()
        while True:
            if c < 2 or c > self.clusters + 1:
                raise ValueError("a link leaves the volume (%d)" % c)
            if c in seen:
                raise ValueError("a chain loops at %d" % c)
            seen.add(c)
            out.append(c)
            if limit is not None and len(out) > limit + 1:
                raise ValueError("a chain runs on")
            v = fat[c]
            if self.is_eoc(v):
                return out
            if v == 0:
                raise ValueError("a chain runs into a free cluster after %d" % c)
            c = v

    def read_chain(self, fat, first, size):
        cl = self.chain(fat, first)
        data = b"".join(self.img.read(self.clus_lba(c), self.spc) for c in cl)
        return data[:size], cl

    # ---- folders
    def dir_slots(self, fat, first):
        """[(raw 32 bytes, (lba, off))] of a folder; first None = the FAT16 root."""
        out = []
        if first is None:
            for k in range(self.root_secs):
                s = self.img.read(self.base + self.root_lba + k)
                for e in range(SEC // 32):
                    out.append((s[e * 32:e * 32 + 32], (self.root_lba + k, e * 32)))
            return out, []
        cl = self.chain(fat, first)
        for c in cl:
            for k in range(self.spc):
                lba = self.data_lba + (c - 2) * self.spc + k
                s = self.img.read(self.base + lba)
                for e in range(SEC // 32):
                    out.append((s[e * 32:e * 32 + 32], (lba, e * 32)))
        return out, cl

    def entries(self, slots, errors, where):
        """The live entries of a folder: [(name, short, attr, first, size, raw)],
        long names assembled and checked."""
        out, lfn, ended = [], None, False
        for raw, at in slots:
            if ended:
                if any(raw):
                    errors.append("%s: an entry after the folder's end marker" % where)
                continue
            if raw[0] == 0:
                ended = True
                if lfn:
                    errors.append("%s: a long name left with no short entry" % where)
                lfn = None
                continue
            if raw[0] == 0xE5:
                if lfn:
                    errors.append("%s: a long name cut by a free slot" % where)
                lfn = None
                continue
            attr = raw[11]
            if attr & 0x3F == 0x0F:
                seq, last = raw[0] & 0x1F, raw[0] & 0x40
                chars = [struct.unpack_from("<H", raw, o)[0] for o in (1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30)]
                if last:
                    if lfn:
                        errors.append("%s: a long name left with no short entry" % where)
                    lfn = {"n": seq, "next": seq, "sum": raw[13], "chars": {}, "ok": 1 <= seq <= 20}
                if lfn is None:
                    errors.append("%s: a long-name piece out of order" % where)
                    continue
                if seq != lfn["next"] or raw[13] != lfn["sum"] or raw[12] != 0 or raw[26:28] != b"\0\0":
                    errors.append("%s: a long-name piece out of order or with another checksum" % where)
                    lfn["ok"] = False
                lfn["chars"][seq] = chars
                lfn["next"] -= 1
                continue
            short = raw[0:11]
            if attr & 0x08:
                if lfn:
                    errors.append("%s: a long name before a volume label" % where)
                lfn = None
                continue
            name = None
            if lfn is not None:
                if not lfn["ok"] or lfn["next"] != 0 or lfn["sum"] != lfn_sum(short):
                    errors.append("%s: a long name whose pieces or checksum do not belong to %r" % (where, short))
                else:
                    cs = []
                    for s in range(1, lfn["n"] + 1):
                        cs += lfn["chars"][s]
                    if 0 in cs:
                        z = cs.index(0)
                        if any(x != 0xFFFF for x in cs[z + 1:]):
                            errors.append("%s: a long name not padded with 0xFFFF" % where)
                        cs = cs[:z]
                    elif len(cs) % 13 != 0:
                        errors.append("%s: a long name with no end" % where)
                    name = "".join(chr(x) for x in cs)
                lfn = None
            if name is None:
                b = short[:8].rstrip(b" ")
                e = short[8:].rstrip(b" ")
                if b[:1] == b"\x05":
                    b = b"\xe5" + b[1:]
                name = (b + (b"." + e if e else b"")).decode("latin-1")
            hi = struct.unpack_from("<H", raw, 20)[0] if self.bits == 32 else 0
            first = (hi << 16) | struct.unpack_from("<H", raw, 26)[0]
            size = struct.unpack_from("<I", raw, 28)[0]
            out.append((name, short, attr, first, size, raw, at))
        if lfn:
            errors.append("%s: a long name left at the folder's end" % where)
        return out

    def check(self, read_data=True):
        """The whole volume: (files {path: bytes}, dirs {path: first}, lost
        clusters, errors, free clusters)."""
        errors = []
        fat = self.fat_list()
        owner = {}
        files, dirs, shorts = {}, {"": self.root_clus if self.bits == 32 else None}, {}
        def own(cl, path):
            for c in cl:
                if c in owner:
                    errors.append("cross-link: cluster %d is %s's and %s's" % (c, owner[c], path))
                owner[c] = path
        def walk(first, path):
            try:
                slots, cl = self.dir_slots(fat, first)
            except ValueError as e:
                errors.append("folder /%s: %s" % (path, e))
                return
            own(cl, "/" + path + "/")
            ents = self.entries(slots, errors, "/" + path)
            seen_l, seen_s = set(), set()
            for name, short, attr, f, size, raw, at in ents:
                if name in (".", ".."):
                    if not (attr & 0x10):
                        errors.append("/%s: a dot entry that is not a folder" % path)
                    continue
                if name.lower() in seen_l:
                    errors.append("/%s: two entries named %s" % (path, name))
                if bytes(short) in seen_s:
                    errors.append("/%s: two entries with the short name %r" % (path, bytes(short)))
                seen_l.add(name.lower()); seen_s.add(bytes(short))
                p = (path + "/" + name) if path else name
                shorts[p] = bytes(short)
                if attr & 0x10:
                    if f == 0:
                        errors.append("/%s: a folder with no cluster" % p)
                        continue
                    dirs[p] = f
                    walk(f, p)
                else:
                    need = (size + self.cb - 1) // self.cb
                    if size == 0:
                        if f != 0:
                            errors.append("/%s: an empty file that owns clusters" % p)
                        files[p] = b""
                        continue
                    try:
                        cl = self.chain(fat, f)
                    except ValueError as e:
                        errors.append("/%s: %s" % (p, e))
                        continue
                    if len(cl) != need:
                        errors.append("/%s: its chain holds %d clusters, its size needs %d" % (p, len(cl), need))
                    own(cl, "/" + p)
                    if read_data:
                        files[p] = b"".join(self.img.read(self.clus_lba(c), self.spc) for c in cl)[:size]
                    else:
                        files[p] = None
        walk(dirs[""], "")
        lost = [c for c in range(2, self.clusters + 2) if fat[c] != 0 and c not in owner and fat[c] != (0x0FFFFFF7 if self.bits == 32 else 0xFFF7)]
        free = sum(1 for c in range(2, self.clusters + 2) if fat[c] == 0)
        if self.mirror and self.nfats > 1:
            f0 = self.fat_bytes(0)
            for k in range(1, self.nfats):
                if self.fat_bytes(k) != f0:
                    errors.append("the FATs differ (FAT 1 and FAT %d)" % (k + 1))
        fsinfo_free = None
        if self.bits == 32 and self.fsinfo and self.fsinfo < self.reserved:
            fi = self.img.read(self.base + self.fsinfo)
            if fi[0:4] == b"RRaA" and fi[484:488] == b"rrAa" and fi[508:512] == b"\0\0\x55\xaa":
                fsinfo_free = struct.unpack_from("<I", fi, 488)[0]
                hint = struct.unpack_from("<I", fi, 492)[0]
                if fsinfo_free != 0xFFFFFFFF and fsinfo_free != free:
                    errors.append("FSInfo says %d clusters free, the FAT %d" % (fsinfo_free, free))
                if hint != 0xFFFFFFFF and not (2 <= hint <= self.clusters + 1):
                    errors.append("FSInfo's next-free hint is outside the volume (%d)" % hint)
        return {"files": files, "dirs": dirs, "lost": lost, "errors": errors, "free": free, "shorts": shorts, "fsinfo_free": fsinfo_free}


# ---------------------------------------------------------------- making volumes
def geometry(total, bits, spc, nfats=2, root_ent=512, reserved=None):
    if reserved is None:
        reserved = 32 if bits == 32 else 4
    if bits == 32:
        root_ent = 0
    root_secs = (root_ent * 32 + SEC - 1) // SEC
    ent = 4 if bits == 32 else 2
    fat_sz = 1
    while True:
        clusters = (total - reserved - nfats * fat_sz - root_secs) // spc
        need = ((clusters + 2) * ent + SEC - 1) // SEC
        if need <= fat_sz:
            return reserved, root_ent, fat_sz, clusters
        fat_sz = need


def mkfs(img, base, total, bits, spc, nfats=2, root_ent=512, label=b"HOM3       ", fsinfo_free=True, flags=0, reserved=None):
    """A fresh volume (FAT16 or FAT32) at `base`, `total` sectors."""
    reserved, root_ent, fat_sz, clusters = geometry(total, bits, spc, nfats, root_ent, reserved)
    want = 16 if bits == 16 else 32
    real = 12 if clusters < 4085 else 16 if clusters < 65525 else 32
    assert real == want, "geometry gives FAT%d, not FAT%d (%d clusters)" % (real, want, clusters)
    bs = bytearray(SEC)
    bs[0:3] = b"\xeb\x58\x90"; bs[3:11] = b"mkfs.fat"
    struct.pack_into("<HBHBHHBHHHII", bs, 11, SEC, spc, reserved, nfats, root_ent, total if (bits == 16 and total < 65536) else 0, 0xF8,
                     fat_sz if bits == 16 else 0, 63, 255, base, 0 if (bits == 16 and total < 65536) else total)
    if bits == 32:
        struct.pack_into("<IHHIHH", bs, 36, fat_sz, flags, 0, 2, 1, 6)
        bs[64] = 0x80; bs[66] = 0x29; struct.pack_into("<I", bs, 67, 0x484F4D33); bs[71:82] = label; bs[82:90] = b"FAT32   "
    else:
        bs[36] = 0x80; bs[38] = 0x29; struct.pack_into("<I", bs, 39, 0x484F4D33); bs[43:54] = label; bs[54:62] = b"FAT16   "
    bs[510:512] = b"\x55\xaa"
    img.write(base, bytes(bs))
    if bits == 32:
        fi = bytearray(SEC)
        fi[0:4] = b"RRaA"; fi[484:488] = b"rrAa"; fi[508:512] = b"\0\0\x55\xaa"
        struct.pack_into("<II", fi, 488, clusters - 1 if fsinfo_free else 0xFFFFFFFF, 3 if fsinfo_free else 0xFFFFFFFF)
        img.write(base + 1, bytes(fi))
        img.write(base + 6, bytes(bs))
        img.write(base + 7, bytes(fi))
    ent = 4 if bits == 32 else 2
    fat = bytearray(fat_sz * SEC)
    if bits == 32:
        struct.pack_into("<III", fat, 0, 0x0FFFFFF8, 0x0FFFFFFF, 0x0FFFFFFF)   # cluster 2: the root folder
    else:
        struct.pack_into("<HH", fat, 0, 0xFFF8, 0xFFFF)
    for k in range(nfats):
        img.write(base + reserved + k * fat_sz, bytes(fat))
    root_secs = (root_ent * 32 + SEC - 1) // SEC
    data_lba = reserved + nfats * fat_sz + root_secs
    if bits == 32:
        img.write(base + data_lba, bytes(spc * SEC))
        if label:
            lab = bytearray(32); lab[0:11] = label; lab[11] = 0x08
            img.write(base + data_lba, bytes(lab) + bytes(spc * SEC - 32))
    else:
        img.write(base + reserved + nfats * fat_sz, bytes(root_secs * SEC))
        lab = bytearray(32); lab[0:11] = label; lab[11] = 0x08
        img.write(base + reserved + nfats * fat_sz, bytes(lab) + bytes(SEC - 32))
    img.flush()
    return Vol(img, base)


class Writer:
    """Files and folders put on a volume here, the way Linux's vfat does
    (long names for anything not an upper-case 8.3 name; the numeric tail
    from ~1), to make the volumes the kernel then finds things on."""
    def __init__(self, vol):
        self.v = vol
        self.fat = vol.fat_list()
        self.cur = 3 if vol.bits == 32 else 2
    def save_fat(self):
        v = self.v
        raw = bytearray(v.fat_bytes(0))
        for c in range(v.clusters + 2):
            if v.bits == 32:
                struct.pack_into("<I", raw, c * 4, (struct.unpack_from("<I", raw, c * 4)[0] & 0xF0000000) | self.fat[c])
            else:
                struct.pack_into("<H", raw, c * 2, self.fat[c])
        for k in range(v.nfats):
            if v.mirror or k == v.active:
                v.img.write(v.base + v.reserved + k * v.fat_sz, bytes(raw))
        v.img.flush()
    def alloc(self, n, at=None):
        out = []
        c = at if at is not None else self.cur
        while len(out) < n:
            if c > self.v.clusters + 1:
                raise ValueError("full")
            if self.fat[c] == 0:
                out.append(c)
            c += 1
        if at is None:
            self.cur = c
        for a, b in zip(out, out[1:]):
            self.fat[a] = b
        if out:
            self.fat[out[-1]] = self.v.eoc
        return out
    def put_data(self, cl, data):
        cb = self.v.cb
        for k, c in enumerate(cl):
            piece = data[k * cb:(k + 1) * cb].ljust(cb, b"\0")
            self.v.img.write(self.v.clus_lba(c), piece)
    def slots_of(self, dirc):
        if dirc is None:
            return [(self.v.root_lba + k, e * 32) for k in range(self.v.root_secs) for e in range(16)]
        out = []
        c = dirc
        while True:
            for k in range(self.v.spc):
                out += [(self.v.data_lba + (c - 2) * self.v.spc + k, e * 32) for e in range(16)]
            if self.v.is_eoc(self.fat[c]):
                return out
            c = self.fat[c]
    def raw_at(self, at):
        return self.v.img.read(self.v.base + at[0])[at[1]:at[1] + 32]
    def put_raw(self, at, e):
        s = bytearray(self.v.img.read(self.v.base + at[0]))
        s[at[1]:at[1] + 32] = e
        self.v.img.write(self.v.base + at[0], bytes(s))
    def shortname(self, name, taken):
        up = name.upper().replace(" ", "").lstrip(".")
        tail = name.upper() != up or up.count(".") > 1
        prim = up.split(".")[0]
        ext = up.rsplit(".", 1)[1] if "." in up else ""
        if len(prim) > 8 or len(ext) > 3:
            tail = True
        fix = lambda s: "".join(ch if short_ok(ord(ch)) else "_" for ch in s)
        if fix(prim) != prim or fix(ext) != ext:
            tail = True
        prim, ext = fix(prim)[:8] or "_", fix(ext)[:3]
        basis = prim.ljust(8).encode() + ext.ljust(3).encode()
        if not tail and basis not in taken:
            return basis
        for n in range(1, 10000):
            t = "~%d" % n
            s = (prim[:8 - len(t)] + t).ljust(8).encode() + ext.ljust(3).encode()
            if s not in taken:
                return s
        raise ValueError("no tail")
    def add(self, dirc, name, first, size, attr=0x20, lfn=None, gap=0):
        """A name in folder `dirc` (None: the FAT16 root); `gap` deleted
        entries left before it (as a deleted file leaves them)."""
        slots = self.slots_of(dirc)
        taken = set()
        free_at = None
        for i, at in enumerate(slots):
            raw = self.raw_at(at)
            if raw[0] == 0:
                free_at = i
                break
            if raw[0] != 0xE5 and raw[11] & 0x3F != 0x0F:
                taken.add(bytes(raw[0:11]))
        if free_at is None:
            if dirc is None:
                raise ValueError("folder full")
            # a chain folder grows by a zeroed cluster
            last = dirc
            while not self.v.is_eoc(self.fat[last]):
                last = self.fat[last]
            c = self.alloc(1)[0]
            self.fat[last] = c
            self.put_data([c], bytes(self.v.cb))
            return self.add(dirc, name, first, size, attr, lfn, gap)
        short = self.shortname(name, taken)
        up = (short[:8].rstrip(b" ") + (b"." + short[8:].rstrip(b" ") if short[8:].strip() else b"")).decode()
        if lfn is None:
            lfn = up != name
        u = [ord(ch) for ch in name]
        nl = (len(u) + 12) // 13 if lfn else 0
        sets = []
        for k in range(gap):
            e = bytearray(32); e[0] = 0xE5; e[1:11] = b"DELETEDXXX"; e[11] = 0x20
            sets.append(bytes(e))
        s = lfn_sum(short)
        for k in range(nl):
            seq = nl - k
            e = bytearray(32)
            e[0] = seq | (0x40 if k == 0 else 0); e[11] = 0x0F; e[13] = s
            for j, o in enumerate((1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30)):
                i = (seq - 1) * 13 + j
                ch = u[i] if i < len(u) else 0 if i == len(u) else 0xFFFF
                struct.pack_into("<H", e, o, ch)
            sets.append(bytes(e))
        e = bytearray(32); e[0:11] = short; e[11] = attr
        struct.pack_into("<HHHHHHHI", e, 14, 0x6000, 0x5990, 0x5990, first >> 16 if self.v.bits == 32 else 0, 0x6000, 0x5990, first & 0xFFFF, size)
        sets.append(bytes(e))
        if free_at + len(sets) > len(slots):
            if dirc is None:
                raise ValueError("folder full")
            last = dirc
            while not self.v.is_eoc(self.fat[last]):
                last = self.fat[last]
            c = self.alloc(1)[0]
            self.fat[last] = c
            self.put_data([c], bytes(self.v.cb))
            slots = self.slots_of(dirc)
        for k, raw in enumerate(sets):
            self.put_raw(slots[free_at + k], raw)
        return short
    def mkdir(self, dirc, name):
        c = self.alloc(1)[0]
        parent = 0 if dirc is None or (self.v.bits == 32 and dirc == self.v.root_clus) else dirc
        d = bytearray(self.v.cb)
        for i, (nm, cl) in enumerate(((b".          ", c), (b"..         ", parent))):
            e = bytearray(32); e[0:11] = nm; e[11] = 0x10
            struct.pack_into("<HH", e, 20, cl >> 16 if self.v.bits == 32 else 0, 0); struct.pack_into("<H", e, 26, cl & 0xFFFF)
            d[i * 32:i * 32 + 32] = e
        self.put_data([c], bytes(d))
        self.add(dirc, name, c, 0, 0x10)
        return c
    def file(self, dirc, name, data, at=None, lfn=None, gap=0):
        n = (len(data) + self.v.cb - 1) // self.v.cb
        cl = self.alloc(n, at)
        self.put_data(cl, data)
        self.add(dirc, name, cl[0] if cl else 0, len(data), 0x20, lfn, gap)
        return cl
    def root(self):
        return self.v.root_clus if self.v.bits == 32 else None
    def done(self):
        self.save_fat()
        v = self.v
        if v.bits == 32 and v.fsinfo:
            fi = bytearray(v.img.read(v.base + v.fsinfo))
            if struct.unpack_from("<I", fi, 488)[0] != 0xFFFFFFFF:
                free = sum(1 for c in range(2, v.clusters + 2) if self.fat[c] == 0)
                struct.pack_into("<I", fi, 488, free)
                v.img.write(v.base + v.fsinfo, bytes(fi))
        v.img.flush()


def gpt_card(img, total, parts):
    """A protective MBR and a GPT of `parts` [(name, first, last)] on a card
    image of `total` sectors (CRCs left zero: HOM3OS's reader does not check
    them, nor does anything here rely on them)."""
    mbr = bytearray(SEC)
    mbr[0x1BE + 4] = 0xEE
    struct.pack_into("<II", mbr, 0x1BE + 8, 1, min(total - 1, 0xFFFFFFFF))
    mbr[510:512] = b"\x55\xaa"
    img.write(0, bytes(mbr))
    h = bytearray(SEC)
    h[0:8] = b"EFI PART"
    struct.pack_into("<IIIIQQQQ", h, 8, 0x10000, 92, 0, 0, 1, total - 1, 34, total - 34)
    struct.pack_into("<QIII", h, 72, 2, 128, 128, 0)
    img.write(1, bytes(h))
    ents = bytearray(128 * 128)
    for i, (name, first, last) in enumerate(parts):
        e = bytearray(128)
        e[0:16] = bytes(range(1, 17))
        e[16:32] = bytes([i + 1] * 16)
        struct.pack_into("<QQ", e, 32, first, last)
        n = name.encode("utf-16-le")
        e[56:56 + len(n)] = n
        ents[i * 128:(i + 1) * 128] = e
    img.write(2, bytes(ents))
    img.flush()


def sparse(path, sectors):
    with open(path, "wb") as f:
        f.truncate(sectors * SEC)
