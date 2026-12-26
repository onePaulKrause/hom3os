#!/usr/bin/env python3
"""The font engine's reference model: TrueType parsing and glyph rasterizing.

The Rust engine (src/ttf.rs) is a line-for-line port. Both use IEEE f64 with
the same operation order and only +, -, *, /, floor, ceil, sqrt, abs, so both
must produce the same bytes for the same glyph. Rounding is always
floor(x + 0.5) (never Python's round(), which rounds halves to even).
The accumulation of a line's coverage follows font-rs's Raster::draw_line (Copyright 2015
Google Inc., Apache-2.0: THIRD_PARTY_NOTICES.md), changed as ttf.rs says.

    python3 ttf_model.py FONT.ttf SIZE "text" out.png
"""
import math
import struct
import sys
import zlib

MAX_COMPOSITE_DEPTH = 8


def rnd(x):
    return int(math.floor(x + 0.5))


class FontError(Exception):
    pass


class Face(object):
    def __init__(self, data):
        self.d = data
        if len(data) < 12:
            raise FontError("too short")
        tag = data[0:4]
        if tag not in (b"\x00\x01\x00\x00", b"true"):
            raise FontError("not a TrueType outline font")
        n = self.u16(4)
        self.tables = {}
        for i in range(n):
            o = 12 + 16 * i
            t = data[o:o + 4].decode("latin-1")
            off, ln = self.u32(o + 8), self.u32(o + 12)
            if off + ln > len(data):
                raise FontError("table %s past the end" % t)
            self.tables[t] = (off, ln)
        for need in ("head", "hhea", "maxp", "cmap", "hmtx"):  # loca/glyf optional: bitmap-only fonts
            if need not in self.tables:
                raise FontError("missing table " + need)
        head = self.tables["head"][0]
        self.upem = self.u16(head + 18)
        self.loca_long = self.i16(head + 50) == 1
        # what a browser sizes a text field by (ttf.rs): the glyphs' bounds left and right, and
        # OS/2's average character width
        self.x_min = self.i16(head + 36)
        self.x_max = self.i16(head + 40)
        self.avg_w = 0
        if "OS/2" in self.tables and self.tables["OS/2"][1] >= 4:
            self.avg_w = self.i16(self.tables["OS/2"][0] + 2)
        hhea = self.tables["hhea"][0]
        self.ascent = self.i16(hhea + 4)
        self.descent = self.i16(hhea + 6)
        self.line_gap = self.i16(hhea + 8)
        self.n_hmetrics = self.u16(hhea + 34)
        self.n_glyphs = self.u16(self.tables["maxp"][0] + 4)
        if self.upem == 0 or self.n_hmetrics == 0:
            raise FontError("bad head or hhea")
        self.cmap_off, self.cmap_fmt = self.pick_cmap()
        # kerning as HarfBuzz applies it by default (ttf.rs): GPOS's 'kern' feature, else the old
        # 'kern' table; the standard ligatures (GSUB 'liga', 'clig', 'rlig'); a damaged table only
        # means no kerning, or no ligatures
        try:
            self.kern_gpos = self.lookups("GPOS", (b"kern",), 2, 9)
        except (IndexError, FontError, struct.error):
            self.kern_gpos = []
        self.kern_old = []
        if not self.kern_gpos:
            try:
                self.kern_old = self.old_kern()
            except (IndexError, FontError, struct.error):
                self.kern_old = []
        try:
            self.liga = self.lookups("GSUB", (b"liga", b"clig", b"rlig"), 4, 7)
        except (IndexError, FontError, struct.error):
            self.liga = []

    def tag(self, o):
        if o + 4 > len(self.d):
            raise IndexError("read past the end")
        return bytes(self.d[o:o + 4])

    def lookups(self, table, tags, want, ext):
        """A layout table's lookups for some features (script latn, else DFLT; its default
        language): each lookup's subtables of one type (or that type inside an extension), in
        lookup order (ttf.rs lookups)."""
        out = []
        if table not in self.tables:
            return out
        g = self.tables[table][0]
        sl, fl, ll = g + self.u16(g + 4), g + self.u16(g + 6), g + self.u16(g + 8)
        ns = self.u16(sl)
        script = None
        for wanted in (b"latn", b"DFLT"):
            for i in range(ns):
                r = sl + 2 + 6 * i
                if self.tag(r) == wanted:
                    script = sl + self.u16(r + 4)
                    break
            if script is not None:
                break
        if script is None:
            return out
        dl = self.u16(script)
        if dl == 0:
            return out
        ls = script + dl
        nfeat = self.u16(fl)
        idx = []
        for k in range(self.u16(ls + 4)):
            fi = self.u16(ls + 6 + 2 * k)
            if fi >= nfeat:
                continue
            fr = fl + 2 + 6 * fi
            if self.tag(fr) in tags:
                ft = fl + self.u16(fr + 4)
                for j in range(self.u16(ft + 2)):
                    idx.append(self.u16(ft + 4 + 2 * j))
        nl = self.u16(ll)
        for li in sorted(set(idx)):
            if li >= nl:
                continue
            lo = ll + self.u16(ll + 2 + 2 * li)
            typ = self.u16(lo)
            subs = []
            for si in range(self.u16(lo + 4)):
                so = lo + self.u16(lo + 6 + 2 * si)
                t = typ
                if t == ext:
                    t = self.u16(so + 2)
                    so += self.u32(so + 4)
                if t == want:
                    subs.append(so)
            if subs:
                out.append(subs)
        return out

    def old_kern(self):
        """The old 'kern' table (version 0): its horizontal format-0 subtables that kern."""
        out = []
        if "kern" not in self.tables:
            return out
        k = self.tables["kern"][0]
        if self.u16(k) != 0:
            return out
        o = k + 4
        for _ in range(self.u16(k + 2)):
            ln, cov = self.u16(o + 2), self.u16(o + 4)
            if cov >> 8 == 0 and cov & 0x7 == 1:
                out.append((o + 14, self.u16(o + 6)))
            if ln < 6:
                break
            o += ln
        return out

    def ligature(self, lookup, gs):
        """The ligature lookup's ligature for the glyphs from gs[0] on: (its glyph, how many it
        takes), or None (ttf.rs ligature)."""
        if lookup >= len(self.liga):
            return None
        for so in self.liga[lookup]:
            try:
                v = self._lig_sub(so, gs)
            except (IndexError, FontError, struct.error):
                v = None
            if v is not None:
                return v
        return None

    def _lig_sub(self, so, gs):
        if not gs or self.u16(so) != 1:
            return None
        ci = self.coverage(so + self.u16(so + 2), gs[0])
        if ci is None or ci >= self.u16(so + 4):
            return None
        st = so + self.u16(so + 6 + 2 * ci)
        for k in range(self.u16(st)):
            lig = st + self.u16(st + 2 + 2 * k)
            n = self.u16(lig + 2)
            if n == 0 or n > len(gs):
                continue
            if all(self.u16(lig + 4 + 2 * (j - 1)) == gs[j] for j in range(1, n)):
                return self.u16(lig), n
        return None

    def kern(self, g1, g2):
        """The kerning between two glyphs in font units: each kerning lookup's first subtable that
        takes the pair, added up (0 for none, or a damaged table)."""
        try:
            return self._kern(g1, g2)
        except (IndexError, FontError, struct.error):
            return 0

    def _kern(self, g1, g2):
        k = 0
        for subs in self.kern_gpos:
            for so in subs:
                v = self.pair_pos(so, g1, g2)
                if v is not None:
                    k += v
                    break
        for o, n in self.kern_old:
            key = (g1 << 16) | (g2 & 0xFFFF)
            lo, hi = 0, n
            while lo < hi:
                mid = (lo + hi) // 2
                p = o + 6 * mid
                kk = (self.u16(p) << 16) | self.u16(p + 2)
                if kk == key:
                    k += self.i16(p + 4)
                    break
                if kk < key:
                    lo = mid + 1
                else:
                    hi = mid
        return k

    def pair_pos(self, so, g1, g2):
        fmt = self.u16(so)
        ci = self.coverage(so + self.u16(so + 2), g1)
        if ci is None:
            return None
        vf1, vf2 = self.u16(so + 4), self.u16(so + 6)
        s1, s2 = 2 * bin(vf1).count("1"), 2 * bin(vf2).count("1")
        if fmt == 1:
            if ci >= self.u16(so + 8):
                return None
            ps = so + self.u16(so + 10 + 2 * ci)
            rec = 2 + s1 + s2
            lo, hi = 0, self.u16(ps)
            while lo < hi:
                mid = (lo + hi) // 2
                r = ps + 2 + rec * mid
                g = self.u16(r)
                if g == g2:
                    return self.x_adv(r + 2, vf1) + self.x_adv(r + 2 + s1, vf2)
                if g < g2:
                    lo = mid + 1
                else:
                    hi = mid
            return None
        if fmt == 2:
            c1 = self.class_of(so + self.u16(so + 8), g1)
            c2 = self.class_of(so + self.u16(so + 10), g2)
            n1, n2 = self.u16(so + 12), self.u16(so + 14)
            if c1 >= n1 or c2 >= n2:
                return None
            r = so + 16 + (c1 * n2 + c2) * (s1 + s2)
            return self.x_adv(r, vf1) + self.x_adv(r + s1, vf2)
        return None

    def x_adv(self, r, vf):
        if not vf & 4:
            return 0
        return self.i16(r + 2 * bin(vf & 3).count("1"))

    def coverage(self, o, g):
        fmt = self.u16(o)
        if fmt == 1:
            lo, hi = 0, self.u16(o + 2)
            while lo < hi:
                mid = (lo + hi) // 2
                v = self.u16(o + 4 + 2 * mid)
                if v == g:
                    return mid
                if v < g:
                    lo = mid + 1
                else:
                    hi = mid
            return None
        if fmt == 2:
            lo, hi = 0, self.u16(o + 2)
            while lo < hi:
                mid = (lo + hi) // 2
                r = o + 4 + 6 * mid
                s, e = self.u16(r), self.u16(r + 2)
                if g < s:
                    hi = mid
                elif g > e:
                    lo = mid + 1
                else:
                    return self.u16(r + 4) + (g - s)
            return None
        return None

    def class_of(self, o, g):
        fmt = self.u16(o)
        if fmt == 1:
            s, n = self.u16(o + 2), self.u16(o + 4)
            return self.u16(o + 6 + 2 * (g - s)) if s <= g < s + n else 0
        if fmt == 2:
            lo, hi = 0, self.u16(o + 2)
            while lo < hi:
                mid = (lo + hi) // 2
                r = o + 4 + 6 * mid
                s, e = self.u16(r), self.u16(r + 2)
                if g < s:
                    hi = mid
                elif g > e:
                    lo = mid + 1
                else:
                    return self.u16(r + 4)
            return 0
        return 0

    # ---- bytes
    def u8(self, o):
        return self.d[o]

    def u16(self, o):
        return (self.d[o] << 8) | self.d[o + 1]

    def i16(self, o):
        v = self.u16(o)
        return v - 65536 if v >= 32768 else v

    def u32(self, o):
        return (self.d[o] << 24) | (self.d[o + 1] << 16) | (self.d[o + 2] << 8) | self.d[o + 3]

    # ---- cmap
    def pick_cmap(self):
        base = self.tables["cmap"][0]
        n = self.u16(base + 2)
        best, best_rank = None, 99
        for i in range(n):
            rec = base + 4 + 8 * i
            pid, eid, off = self.u16(rec), self.u16(rec + 2), self.u32(rec + 4)
            sub = base + off
            fmt = self.u16(sub)
            rank = 99
            if fmt == 12 and ((pid == 3 and eid == 10) or pid == 0):
                rank = 0
            elif fmt == 4 and ((pid == 3 and eid == 1) or pid == 0):
                rank = 1
            if rank < best_rank:
                best, best_rank = (sub, fmt), rank
        if best is None:
            raise FontError("no Unicode cmap (format 4 or 12)")
        return best

    def glyph_index(self, cp):
        sub, fmt = self.cmap_off, self.cmap_fmt
        if fmt == 4:
            if cp > 0xFFFF:
                return 0
            segx2 = self.u16(sub + 6)
            ends, starts = sub + 14, sub + 16 + segx2
            deltas, ranges = starts + segx2, starts + 2 * segx2
            lo, hi = 0, segx2 // 2
            while lo < hi:  # first segment whose end >= cp
                mid = (lo + hi) // 2
                if self.u16(ends + 2 * mid) < cp:
                    lo = mid + 1
                else:
                    hi = mid
            if lo >= segx2 // 2:
                return 0
            start = self.u16(starts + 2 * lo)
            if cp < start:
                return 0
            delta = self.u16(deltas + 2 * lo)
            ro = self.u16(ranges + 2 * lo)
            if ro == 0:
                return (cp + delta) & 0xFFFF
            g = self.u16(ranges + 2 * lo + ro + 2 * (cp - start))
            return (g + delta) & 0xFFFF if g else 0
        ngroups = self.u32(sub + 12)
        lo, hi = 0, ngroups
        while lo < hi:
            mid = (lo + hi) // 2
            g = sub + 16 + 12 * mid
            if self.u32(g + 4) < cp:
                lo = mid + 1
            else:
                hi = mid
        if lo >= ngroups:
            return 0
        g = sub + 16 + 12 * lo
        start = self.u32(g)
        if cp < start:
            return 0
        return self.u32(g + 8) + (cp - start)

    # ---- metrics
    def advance(self, gid):
        hm = self.tables["hmtx"][0]
        i = gid if gid < self.n_hmetrics else self.n_hmetrics - 1
        return self.u16(hm + 4 * i)

    # ---- outlines
    def glyph_range(self, gid):
        if gid >= self.n_glyphs or "loca" not in self.tables or "glyf" not in self.tables:
            return None
        loca = self.tables["loca"][0]
        if self.loca_long:
            a, b = self.u32(loca + 4 * gid), self.u32(loca + 4 * gid + 4)
        else:
            a, b = 2 * self.u16(loca + 2 * gid), 2 * self.u16(loca + 2 * gid + 2)
        if b <= a:
            return None
        g0, glen = self.tables["glyf"]
        if b > glen:
            raise FontError("glyph %d past glyf" % gid)
        return g0 + a, g0 + b

    def contours(self, gid, depth=0):
        """List of contours; each a list of (x, y, on_curve) in font units (floats for composites)."""
        r = self.glyph_range(gid)
        if r is None:
            return []
        o, end = r
        nc = self.i16(o)
        if nc >= 0:
            return self.simple(o, nc, end)
        if depth >= MAX_COMPOSITE_DEPTH:
            raise FontError("composite glyphs nested too deep")
        return self.composite(o, end, depth)

    def simple(self, o, nc, end):
        p = o + 10
        ends = [self.u16(p + 2 * i) for i in range(nc)]
        p += 2 * nc
        npts = ends[-1] + 1 if nc else 0
        ilen = self.u16(p)
        p += 2 + ilen
        flags = []
        while len(flags) < npts:
            if p >= end:
                raise FontError("flags past the glyph")
            f = self.u8(p)
            p += 1
            flags.append(f)
            if f & 8:
                rep = self.u8(p)
                p += 1
                flags.extend([f] * rep)
        flags = flags[:npts]
        xs, x = [], 0
        for f in flags:
            if f & 2:
                dx = self.u8(p)
                p += 1
                x += dx if f & 16 else -dx
            elif not (f & 16):
                x += self.i16(p)
                p += 2
            xs.append(x)
        ys, y = [], 0
        for f in flags:
            if f & 4:
                dy = self.u8(p)
                p += 1
                y += dy if f & 32 else -dy
            elif not (f & 32):
                y += self.i16(p)
                p += 2
            ys.append(y)
        if p > end:
            raise FontError("coordinates past the glyph")
        out, s = [], 0
        for e in ends:
            out.append([(float(xs[i]), float(ys[i]), bool(flags[i] & 1)) for i in range(s, e + 1)])
            s = e + 1
        return out

    def composite(self, o, end, depth):
        p = o + 10
        out = []
        while True:
            flags, gid = self.u16(p), self.u16(p + 2)
            p += 4
            if flags & 1:
                a1, a2 = self.i16(p), self.i16(p + 2)
                p += 4
            else:
                a1, a2 = self.u8(p), self.u8(p + 1)
                a1 = a1 - 256 if a1 >= 128 else a1
                a2 = a2 - 256 if a2 >= 128 else a2
                p += 2
            dx, dy = (float(a1), float(a2)) if flags & 2 else (0.0, 0.0)  # point matching: not supported
            a, b, c, d = 1.0, 0.0, 0.0, 1.0
            if flags & 8:
                a = d = self.i16(p) / 16384.0
                p += 2
            elif flags & 0x40:
                a, d = self.i16(p) / 16384.0, self.i16(p + 2) / 16384.0
                p += 4
            elif flags & 0x80:
                a, b, c, d = (self.i16(p) / 16384.0, self.i16(p + 2) / 16384.0,
                              self.i16(p + 4) / 16384.0, self.i16(p + 6) / 16384.0)
                p += 8
            for cont in self.contours(gid, depth + 1):
                out.append([(x * a + y * c + dx, x * b + y * d + dy, on) for (x, y, on) in cont])
            if not (flags & 0x20):
                break
            if p > end:
                raise FontError("composite past the glyph")
        return out


def segments(cont):
    """Contour -> list of quadratic pieces: ('L', p0, p1) or ('Q', p0, p1, p2)."""
    n = len(cont)
    if n == 0:
        return []
    pts = [(x, y, on) for (x, y, on) in cont]
    start = None
    for i in range(n):
        if pts[i][2]:
            start = i
            break
    if start is None:  # all off-curve: start at the midpoint of the first two
        x0, y0, _ = pts[0]
        x1, y1, _ = pts[1 % n]
        first = ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
        seq = pts[1:] + pts[:1]
    else:
        first = (pts[start][0], pts[start][1])
        seq = pts[start + 1:] + pts[:start]
    out, cur, ctrl = [], first, None
    for (x, y, on) in seq + [(first[0], first[1], True)]:
        if on:
            if ctrl is None:
                out.append(("L", cur, (x, y)))
            else:
                out.append(("Q", cur, ctrl, (x, y)))
                ctrl = None
            cur = (x, y)
        else:
            if ctrl is not None:
                mid = ((ctrl[0] + x) / 2.0, (ctrl[1] + y) / 2.0)
                out.append(("Q", cur, ctrl, mid))
                cur = mid
            ctrl = (x, y)
    return out


class Raster(object):
    """Exact-area coverage accumulation (the font-rs method), in f64."""

    def __init__(self, w, h):
        self.w, self.h = w, h
        self.a = [0.0] * (w * h + 4)

    def line(self, p0x, p0y, p1x, p1y):
        if p0x < 0.0:  # flattening can stray an epsilon outside the box
            p0x = 0.0
        if p1x < 0.0:
            p1x = 0.0
        if p0y == p1y:
            return
        if p0y < p1y:
            dr, x0p, y0p, x1p, y1p = 1.0, p0x, p0y, p1x, p1y
        else:
            dr, x0p, y0p, x1p, y1p = -1.0, p1x, p1y, p0x, p0y
        dxdy = (x1p - x0p) / (y1p - y0p)
        x = x0p
        if y0p < 0.0:
            x = x - y0p * dxdy
        ystart = int(math.floor(y0p)) if y0p > 0.0 else 0
        yend = min(self.h, int(math.ceil(y1p)))
        for y in range(ystart, yend):
            ls = y * self.w
            dy = min(float(y + 1), y1p) - max(float(y), y0p)
            xnext = x + dxdy * dy
            d = dy * dr
            if x < xnext:
                xa, xb = x, xnext
            else:
                xa, xb = xnext, x
            xaf = math.floor(xa)
            xai = int(xaf)
            xbc = math.ceil(xb)
            xbi = int(xbc)
            if xbi <= xai + 1:
                xmf = 0.5 * (x + xnext) - xaf
                self.add(ls + xai, d - d * xmf)
                self.add(ls + xai + 1, d * xmf)
            else:
                s = 1.0 / (xb - xa)
                x0f = xa - xaf
                a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f)
                x1f = xb - xbc + 1.0
                am = 0.5 * s * x1f * x1f
                self.add(ls + xai, d * a0)
                if xbi == xai + 2:
                    self.add(ls + xai + 1, d * (1.0 - a0 - am))
                else:
                    a1 = s * (1.5 - x0f)
                    self.add(ls + xai + 1, d * (a1 - a0))
                    for xi in range(xai + 2, xbi - 1):
                        self.add(ls + xi, d * s)
                    a2 = a1 + float(xbi - xai - 3) * s
                    self.add(ls + xbi - 1, d * (1.0 - a2 - am))
                self.add(ls + xbi, d * am)
            x = xnext

    def add(self, i, v):
        if 0 <= i < len(self.a):
            self.a[i] += v

    def quad(self, p0x, p0y, p1x, p1y, p2x, p2y):
        ddx = p0x - 2.0 * p1x + p2x
        ddy = p0y - 2.0 * p1y + p2y
        dd = math.sqrt(ddx * ddx + ddy * ddy)
        n = 1 + int(math.floor(math.sqrt(dd * 3.0)))
        if n > 64:
            n = 64
        px, py = p0x, p0y
        for i in range(1, n + 1):
            t = float(i) / float(n)
            mt = 1.0 - t
            qx = mt * mt * p0x + 2.0 * mt * t * p1x + t * t * p2x
            qy = mt * mt * p0y + 2.0 * mt * t * p1y + t * t * p2y
            self.line(px, py, qx, qy)
            px, py = qx, qy

    def coverage(self):
        out = bytearray(self.w * self.h)
        acc = 0.0
        for i in range(self.w * self.h):
            acc += self.a[i]
            v = abs(acc)
            if v > 1.0:
                v = 1.0
            out[i] = int(math.floor(v * 255.0 + 0.5))
        return out


def glyph_bitmap(face, gid, size, skew=0.0, dx=0.0):
    """(width, height, left, top, advance_px, coverage bytes); left/top from pen and baseline.
    size in px (a fraction of one too); skew slants it (a face's italic made from its upright,
    as a browser makes one: ttf.rs glyph_bitmap_sk); dx moves it right (a quarter of a pixel at a
    time); the advance stays the upright's."""
    scale = float(size) / float(face.upem)
    adv = rnd(face.advance(gid) * scale)
    conts = face.contours(gid)

    def tf(x, y):
        px = x * scale + dx if dx != 0.0 else x * scale
        py = -y * scale
        return (px - py * skew, py) if skew != 0.0 else (px, py)
    pts = [tf(x, y) for c in conts for (x, y, _on) in c]
    if not pts:
        return 0, 0, 0, 0, adv, bytearray()
    minx = min(p[0] for p in pts)
    maxx = max(p[0] for p in pts)
    miny = min(p[1] for p in pts)
    maxy = max(p[1] for p in pts)
    bx0, by0 = int(math.floor(minx)), int(math.floor(miny))
    bw = int(math.ceil(maxx)) - bx0
    bh = int(math.ceil(maxy)) - by0
    if bw <= 0 or bh <= 0 or bw > 1024 or bh > 1024:
        return 0, 0, 0, 0, adv, bytearray()
    r = Raster(bw + 2, bh)
    ox, oy = float(bx0), float(by0)
    for c in conts:
        for seg in segments(c):
            if seg[0] == "L":
                (a0, a1), (b0, b1) = tf(*seg[1]), tf(*seg[2])
                r.line(a0 - ox, a1 - oy, b0 - ox, b1 - oy)
            else:
                (a0, a1), (c0, c1), (b0, b1) = tf(*seg[1]), tf(*seg[2]), tf(*seg[3])
                r.quad(a0 - ox, a1 - oy, c0 - ox, c1 - oy, b0 - ox, b1 - oy)
    cov = r.coverage()
    return bw + 2, bh, bx0, by0, adv, cov


def line_metrics(face, size):
    scale = float(size) / float(face.upem)
    asc = rnd(face.ascent * scale)
    desc = rnd(-face.descent * scale)
    gap = rnd(face.line_gap * scale)
    return asc, desc, asc + desc + gap


def render_text(face, size, text, pad=8):
    asc, desc, lh = line_metrics(face, size)
    glyphs = []
    pen = 0
    for ch in text:
        gid = face.glyph_index(ord(ch))
        g = glyph_bitmap(face, gid, size)
        glyphs.append((pen, g))
        pen += g[4]
    w, h = pen + 2 * pad, lh + 2 * pad
    img = bytearray(w * h)
    for (px, (gw, gh, left, top, adv, cov)) in glyphs:
        for yy in range(gh):
            for xx in range(gw):
                a = cov[yy * gw + xx]
                if not a:
                    continue
                X, Y = pad + px + left + xx, pad + asc + top + yy
                if 0 <= X < w and 0 <= Y < h:
                    i = Y * w + X
                    v = img[i] + a
                    img[i] = 255 if v > 255 else v
    return w, h, img


def write_gray_png(path, w, h, img):
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += img[y * w:(y + 1) * w]
    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    with open(path, "wb") as fh:
        fh.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 0, 0, 0, 0))
                 + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b""))


if __name__ == "__main__":
    if len(sys.argv) < 5:
        print(__doc__)
        sys.exit(2)
    face = Face(open(sys.argv[1], "rb").read())
    w, h, img = render_text(face, int(sys.argv[2]), sys.argv[3])
    write_gray_png(sys.argv[4], w, h, img)
    print("rendered %dx%d" % (w, h))
