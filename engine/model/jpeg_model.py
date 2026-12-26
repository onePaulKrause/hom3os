"""Reference baseline JPEG decoder: sequential Huffman (SOF0/SOF1), 8-bit, 1 or 3 components
(any sampling factors, interleaved scan), restart intervals. Fixed-point IDCT and integer
YCbCr -> RGB, with libjpeg's triangle chroma upsampling for 4:2:2 and 4:2:0 (its sums and
rounding as in the Independent JPEG Group's jdsample.c: THIRD_PARTY_NOTICES.md). Progressive, arithmetic, 12-bit and
CMYK files are refused (the page shows the image's alt text). Returns (w, h, RGBA bytes).
client/src/jpegdec.rs is a line-for-line port; checked against Pillow with a tolerance."""

MAX_SIDE = 4096
ZZ = [0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
      35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63]
# T[x][u] = round(4096 * 0.5 * C(u) * cos((2x + 1) u pi / 16)), C(0) = 1/sqrt(2)
T = [[1448, 2009, 1892, 1703, 1448, 1138, 784, 400], [1448, 1703, 784, -400, -1448, -2009, -1892, -1138],
     [1448, 1138, -784, -2009, -1448, 400, 1892, 1703], [1448, 400, -1892, -1138, 1448, 1703, -784, -2009],
     [1448, -400, -1892, 1138, 1448, -1703, -784, 2009], [1448, -1138, -784, 2009, -1448, -400, 1892, -1703],
     [1448, -1703, 784, 400, -1448, 2009, -1892, 1138], [1448, -2009, 1892, -1703, 1448, -1138, 784, -400]]


class JpegError(Exception):
    pass


class Huff(object):
    def __init__(self, counts, symbols):
        self.maxcode = [-1] * 18
        self.valptr = [0] * 17
        self.mincode = [0] * 17
        self.symbols = symbols
        code, k = 0, 0
        for ln in range(1, 17):
            n = counts[ln - 1]
            if n:
                self.valptr[ln] = k
                self.mincode[ln] = code
                code += n
                k += n
                self.maxcode[ln] = code - 1
            code <<= 1
        if k > len(symbols):
            raise JpegError("bad Huffman table")


class Bits(object):
    def __init__(self, d, pos):
        self.d, self.pos, self.buf, self.cnt, self.marker = d, pos, 0, 0, False

    def fill(self):
        while self.cnt <= 24:
            b = 0
            if not self.marker and self.pos < len(self.d):
                b = self.d[self.pos]
                if b == 0xFF:
                    nb = self.d[self.pos + 1] if self.pos + 1 < len(self.d) else 0
                    if nb == 0:
                        self.pos += 2
                    else:
                        self.marker = True  # a marker: feed zeros from here
                        b = 0
                else:
                    self.pos += 1
            self.buf = ((self.buf << 8) | b) & 0xFFFFFFFF  # cnt never exceeds 32
            self.cnt += 8

    def bit(self):
        if self.cnt == 0:
            self.fill()
        self.cnt -= 1
        return (self.buf >> self.cnt) & 1

    def get(self, n):
        if n == 0:
            return 0
        if self.cnt < n:
            self.fill()
        self.cnt -= n
        return (self.buf >> self.cnt) & ((1 << n) - 1)

    def decode(self, h):
        code = 0
        for ln in range(1, 17):
            code = (code << 1) | self.bit()
            if code <= h.maxcode[ln]:
                i = h.valptr[ln] + code - h.mincode[ln]
                if i >= len(h.symbols):
                    raise JpegError("bad Huffman code")
                return h.symbols[i]
        raise JpegError("bad Huffman code")

    def reset(self):
        """After a restart interval: drop buffered bits and step over the RSTn marker."""
        self.buf, self.cnt, self.marker = 0, 0, False
        while self.pos + 1 < len(self.d) and not (self.d[self.pos] == 0xFF and 0xD0 <= self.d[self.pos + 1] <= 0xD7):
            self.pos += 1
        if self.pos + 1 < len(self.d):
            self.pos += 2


def _extend(v, s):
    return v - (1 << s) + 1 if v < (1 << (s - 1)) else v


def _idct(coef, out, ox, oy, stride):
    tmp = [0] * 64
    for u in range(8):          # columns: tmp[y][u] = sum_v T[y][v] F[v][u], 8 fractional bits kept
        for y in range(8):
            s = 0
            for v in range(8):
                f = coef[v * 8 + u]
                if f:
                    s += T[y][v] * f
            tmp[y * 8 + u] = (s + 8) >> 4
    for y in range(8):          # rows: out[y][x] = sum_u T[x][u] tmp[y][u]
        row = (oy + y) * stride + ox
        for x in range(8):
            s = 0
            for u in range(8):
                s += T[x][u] * tmp[y * 8 + u]
            v = ((s + (1 << 19)) >> 20) + 128
            out[row + x] = 0 if v < 0 else (255 if v > 255 else v)


def decode(d):
    if len(d) < 4 or d[0] != 0xFF or d[1] != 0xD8:
        raise JpegError("not a JPEG")
    pos = 2
    qt = [None] * 4
    hts = {}
    comps = None
    w = h = 0
    restart = 0
    adobe_transform = None
    while pos + 4 <= len(d):
        if d[pos] != 0xFF:
            raise JpegError("marker expected")
        while pos < len(d) and d[pos] == 0xFF:
            pos += 1
        if pos >= len(d):
            break
        m = d[pos]
        pos += 1
        if m == 0xD9:
            break
        if m == 0xD8 or m == 0x01 or 0xD0 <= m <= 0xD7:
            continue
        if pos + 2 > len(d):
            raise JpegError("truncated")
        ln = (d[pos] << 8) | d[pos + 1]
        if ln < 2 or pos + ln > len(d):
            raise JpegError("bad segment length")
        seg = d[pos + 2:pos + ln]
        pos += ln
        if m == 0xDB:
            i = 0
            while i < len(seg):
                pq, tq = seg[i] >> 4, seg[i] & 15
                i += 1
                if tq > 3:
                    raise JpegError("bad table id")
                if pq == 0:
                    qt[tq] = list(seg[i:i + 64])
                    i += 64
                else:
                    qt[tq] = [(seg[i + 2 * k] << 8) | seg[i + 2 * k + 1] for k in range(64)]
                    i += 128
                if len(qt[tq]) != 64:
                    raise JpegError("short table")
        elif m in (0xC0, 0xC1):
            if len(seg) < 6 or seg[0] != 8:
                raise JpegError("only 8-bit baseline")
            h, w, nc = (seg[1] << 8) | seg[2], (seg[3] << 8) | seg[4], seg[5]
            if w == 0 or h == 0 or w > MAX_SIDE or h > MAX_SIDE or nc not in (1, 3) or len(seg) < 6 + 3 * nc:
                raise JpegError("unsupported size or components")
            comps = []
            for c in range(nc):
                cid, hv, tq = seg[6 + 3 * c], seg[7 + 3 * c], seg[8 + 3 * c]
                hs, vs = hv >> 4, hv & 15
                if not (1 <= hs <= 4 and 1 <= vs <= 4) or tq > 3:
                    raise JpegError("bad sampling")
                comps.append({"id": cid, "h": hs, "v": vs, "tq": tq})
        elif 0xC2 <= m <= 0xCF and m not in (0xC4, 0xC8, 0xCC):
            raise JpegError("progressive or arithmetic JPEG")
        elif m == 0xC4:
            i = 0
            while i + 17 <= len(seg):
                tc, th = seg[i] >> 4, seg[i] & 15
                counts = list(seg[i + 1:i + 17])
                n = sum(counts)
                syms = list(seg[i + 17:i + 17 + n])
                if len(syms) != n or tc > 1 or th > 3:
                    raise JpegError("bad Huffman table")
                hts[(tc, th)] = Huff(counts, syms)
                i += 17 + n
        elif m == 0xDD:
            if len(seg) >= 2:
                restart = (seg[0] << 8) | seg[1]
        elif m == 0xEE:
            if len(seg) >= 12 and bytes(seg[:5]) == b"Adobe":
                adobe_transform = seg[11]
        elif m == 0xDA:
            if comps is None:
                raise JpegError("scan before frame")
            ns = seg[0] if seg else 0
            if ns != len(comps):
                raise JpegError("non-interleaved scans are not supported")
            for k in range(ns):
                cid, t = seg[1 + 2 * k], seg[2 + 2 * k]
                c = next((c for c in comps if c["id"] == cid), None)
                if c is None:
                    raise JpegError("unknown component")
                c["td"], c["ta"] = t >> 4, t & 15
            return _scan(d, pos, w, h, comps, qt, hts, restart, adobe_transform)
    raise JpegError("no image data")


def _scan(d, pos, w, h, comps, qt, hts, restart, adobe_transform):
    hmax = max(c["h"] for c in comps)
    vmax = max(c["v"] for c in comps)
    mcux = (w + 8 * hmax - 1) // (8 * hmax)
    mcuy = (h + 8 * vmax - 1) // (8 * vmax)
    for c in comps:
        if qt[c["tq"]] is None or (0, c["td"]) not in hts or (1, c["ta"]) not in hts:
            raise JpegError("missing table")
        c["pw"] = mcux * c["h"] * 8
        c["ph"] = mcuy * c["v"] * 8
        c["plane"] = bytearray(c["pw"] * c["ph"])
        c["pred"] = 0
    b = Bits(d, pos)
    coef = [0] * 64
    n = 0
    for my in range(mcuy):
        for mx in range(mcux):
            if restart and n and n % restart == 0:
                b.reset()
                for c in comps:
                    c["pred"] = 0
            n += 1
            for c in comps:
                q = qt[c["tq"]]
                dc, ac = hts[(0, c["td"])], hts[(1, c["ta"])]
                for by in range(c["v"]):
                    for bx in range(c["h"]):
                        for i in range(64):
                            coef[i] = 0
                        t = b.decode(dc)
                        if t > 11:
                            raise JpegError("bad DC")
                        diff = _extend(b.get(t), t) if t else 0
                        c["pred"] += diff
                        coef[0] = c["pred"] * q[0]
                        k = 1
                        while k < 64:
                            rs = b.decode(ac)
                            r, s = rs >> 4, rs & 15
                            if s == 0:
                                if r == 15:
                                    k += 16
                                    continue
                                break
                            k += r
                            if k > 63:
                                raise JpegError("bad AC run")
                            coef[ZZ[k]] = _extend(b.get(s), s) * q[k]
                            k += 1
                        _idct(coef, c["plane"], (mx * c["h"] + bx) * 8, (my * c["v"] + by) * 8, c["pw"])
    out = bytearray(w * h * 4)
    if len(comps) == 1:
        p, pw = comps[0]["plane"], comps[0]["pw"]
        for y in range(h):
            for x in range(w):
                v = p[y * pw + x]
                o = (y * w + x) * 4
                out[o] = out[o + 1] = out[o + 2] = v
                out[o + 3] = 255
        return w, h, out
    c0, c1, c2 = comps
    rgb_direct = adobe_transform == 0
    # chroma at full size: libjpeg's "fancy" (triangle) upsampling for the usual 4:2:2 and
    # 4:2:0, the nearest sample for anything else
    full = []
    for c in (c1, c2):
        cw = (w * c["h"] + hmax - 1) // hmax
        ch = (h * c["v"] + vmax - 1) // vmax
        if c0["h"] == hmax and c0["v"] == vmax and c["h"] * 2 == hmax and c["v"] == vmax:
            full.append(_up_h2v1(c["plane"], c["pw"], cw, w, h))
        elif c0["h"] == hmax and c0["v"] == vmax and c["h"] * 2 == hmax and c["v"] * 2 == vmax:
            full.append(_up_h2v2(c["plane"], c["pw"], cw, ch, w, h))
        else:
            fp = bytearray(w * h)
            for y in range(h):
                for x in range(w):
                    fp[y * w + x] = c["plane"][((y * c["v"]) // vmax) * c["pw"] + (x * c["h"]) // hmax]
            full.append(fp)
    fcb, fcr = full
    for y in range(h):
        for x in range(w):
            yy = c0["plane"][((y * c0["v"]) // vmax) * c0["pw"] + (x * c0["h"]) // hmax]
            cb = fcb[y * w + x]
            cr = fcr[y * w + x]
            o = (y * w + x) * 4
            if rgb_direct:
                r, g, bl = yy, cb, cr
            else:
                r = yy + ((91881 * (cr - 128) + 32768) >> 16)
                g = yy - ((22554 * (cb - 128) + 46802 * (cr - 128) + 32768) >> 16)
                bl = yy + ((116130 * (cb - 128) + 32768) >> 16)
            out[o] = 0 if r < 0 else (255 if r > 255 else r)
            out[o + 1] = 0 if g < 0 else (255 if g > 255 else g)
            out[o + 2] = 0 if bl < 0 else (255 if bl > 255 else bl)
            out[o + 3] = 255
    return w, h, out


def _up_row(col, cw, out, o, w, shift, r_lo, r_hi, edge_lo, edge_hi):
    """Horizontal 2x triangle filter over column sums (libjpeg h2v1 / h2v2)."""
    def put(i, v):
        if i < w:
            out[o + i] = v
    if cw == 1:
        for i in range(w):
            out[o + i] = edge_lo(col[0])
        return
    put(0, edge_lo(col[0]))
    put(1, (col[0] * 3 + col[1] + r_hi) >> shift)
    for i in range(1, cw - 1):
        put(2 * i, (col[i] * 3 + col[i - 1] + r_lo) >> shift)
        put(2 * i + 1, (col[i] * 3 + col[i + 1] + r_hi) >> shift)
    i = cw - 1
    put(2 * i, (col[i] * 3 + col[i - 1] + r_lo) >> shift)
    put(2 * i + 1, edge_hi(col[i]))


def _up_h2v1(p, pw, cw, w, h):
    out = bytearray(w * h)
    for y in range(h):
        col = [p[y * pw + i] for i in range(cw)]
        _up_row(col, cw, out, y * w, w, 2, 1, 2, lambda v: v, lambda v: v)
    return out


def _up_h2v2(p, pw, cw, ch, w, h):
    out = bytearray(w * h)
    for y in range(h):
        iy = y // 2
        ny = iy - 1 if y % 2 == 0 else iy + 1
        ny = 0 if ny < 0 else (ch - 1 if ny > ch - 1 else ny)
        col = [p[iy * pw + i] * 3 + p[ny * pw + i] for i in range(cw)]
        _up_row(col, cw, out, y * w, w, 4, 8, 7, lambda v: (v * 4 + 8) >> 4, lambda v: (v * 4 + 7) >> 4)
    return out
