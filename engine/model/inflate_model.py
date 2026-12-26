"""Reference DEFLATE / zlib decoder (RFC 1950/1951). Its Huffman decoding is modelled on puff.c
(Copyright (C) 2002-2013 Mark Adler, zlib licence: THIRD_PARTY_NOTICES.md); this is an altered
version, rewritten in Python, not the original. client/src/inflate.rs is a line-for-line port.
Checked against Python's zlib."""

MAXBITS = 15
LEN_BASE = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258]
LEN_EXTRA = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0]
DIST_BASE = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073,
             4097, 6145, 8193, 12289, 16385, 24577]
DIST_EXTRA = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13]
CL_ORDER = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15]


class InflateError(Exception):
    pass


class Bits(object):
    def __init__(self, data, pos):
        self.d, self.pos, self.buf, self.cnt = data, pos, 0, 0

    def need(self, n):
        v = self.buf
        while self.cnt < n:
            if self.pos >= len(self.d):
                raise InflateError("out of input")
            v |= self.d[self.pos] << self.cnt
            self.pos += 1
            self.cnt += 8
        self.buf = v >> n
        self.cnt -= n
        return v & ((1 << n) - 1)


class Huff(object):
    def __init__(self, lengths):
        self.count = [0] * (MAXBITS + 1)
        for l in lengths:
            self.count[l] += 1
        if self.count[0] == len(lengths):
            self.symbol = []
            return
        left = 1
        for ln in range(1, MAXBITS + 1):
            left = left * 2 - self.count[ln]
            if left < 0:
                raise InflateError("over-subscribed code")
        offs = [0] * (MAXBITS + 1)
        for ln in range(1, MAXBITS):
            offs[ln + 1] = offs[ln] + self.count[ln]
        self.symbol = [0] * len(lengths)
        for sym, l in enumerate(lengths):
            if l:
                self.symbol[offs[l]] = sym
                offs[l] += 1

    def decode(self, b):
        code = first = index = 0
        for ln in range(1, MAXBITS + 1):
            code |= b.need(1)
            count = self.count[ln]
            if code - count < first:
                return self.symbol[index + (code - first)]
            index += count
            first += count
            first <<= 1
            code <<= 1
        raise InflateError("bad code")


def _fixed():
    ll = [8] * 144 + [9] * 112 + [7] * 24 + [8] * 8
    return Huff(ll), Huff([5] * 30)


def _codes(b, out, lit, dist, limit):
    while True:
        sym = lit.decode(b)
        if sym < 256:
            out.append(sym)
        elif sym == 256:
            return
        else:
            sym -= 257
            if sym >= 29:
                raise InflateError("bad length symbol")
            ln = LEN_BASE[sym] + b.need(LEN_EXTRA[sym])
            ds = dist.decode(b)
            if ds >= 30:
                raise InflateError("bad distance symbol")
            d = DIST_BASE[ds] + b.need(DIST_EXTRA[ds])
            if d > len(out):
                raise InflateError("distance too far back")
            start = len(out) - d
            for i in range(ln):
                out.append(out[start + i])
        if len(out) > limit:
            raise InflateError("output too large")


def _dynamic(b):
    nlen = b.need(5) + 257
    ndist = b.need(5) + 1
    ncode = b.need(4) + 4
    if nlen > 286 or ndist > 30:
        raise InflateError("bad counts")
    lengths = [0] * 19
    for i in range(ncode):
        lengths[CL_ORDER[i]] = b.need(3)
    lencode = Huff(lengths)
    lens = []
    while len(lens) < nlen + ndist:
        sym = lencode.decode(b)
        if sym < 16:
            lens.append(sym)
        else:
            if sym == 16:
                if not lens:
                    raise InflateError("repeat with no first length")
                prev, rep = lens[-1], 3 + b.need(2)
            elif sym == 17:
                prev, rep = 0, 3 + b.need(3)
            else:
                prev, rep = 0, 11 + b.need(7)
            if len(lens) + rep > nlen + ndist:
                raise InflateError("too many lengths")
            lens.extend([prev] * rep)
    if lens[256] == 0:
        raise InflateError("no end-of-block code")
    return Huff(lens[:nlen]), Huff(lens[nlen:])


def inflate(data, pos=0, limit=64 * 1024 * 1024):
    return _inflate(data, pos, limit)[0]


def _inflate(data, pos, limit):
    b = Bits(data, pos)
    out = bytearray()
    while True:
        last = b.need(1)
        typ = b.need(2)
        if typ == 0:
            b.buf, b.cnt = 0, 0
            if b.pos + 4 > len(data):
                raise InflateError("out of input")
            ln = data[b.pos] | (data[b.pos + 1] << 8)
            nl = data[b.pos + 2] | (data[b.pos + 3] << 8)
            if ln != (~nl & 0xFFFF):
                raise InflateError("stored length mismatch")
            b.pos += 4
            if b.pos + ln > len(data):
                raise InflateError("out of input")
            out += data[b.pos:b.pos + ln]
            b.pos += ln
        elif typ == 1:
            lit, dist = _fixed()
            _codes(b, out, lit, dist, limit)
        elif typ == 2:
            lit, dist = _dynamic(b)
            _codes(b, out, lit, dist, limit)
        else:
            raise InflateError("bad block type")
        if len(out) > limit:
            raise InflateError("output too large")
        if last:
            return out, b.pos


def zlib_decompress(data, limit=64 * 1024 * 1024):
    if len(data) < 2 or (data[0] & 0x0F) != 8 or ((data[0] << 8) | data[1]) % 31 != 0 or (data[1] & 0x20):
        raise InflateError("not a zlib stream")
    out, pos = _inflate(data, 2, limit)
    if pos + 4 > len(data):
        raise InflateError("no checksum")
    want = (data[pos] << 24) | (data[pos + 1] << 16) | (data[pos + 2] << 8) | data[pos + 3]
    if adler32(out) != want:
        raise InflateError("checksum mismatch")
    return out


def adler32(d):
    a, b = 1, 0
    for x in d:
        a = (a + x) % 65521
        b = (b + a) % 65521
    return (b << 16) | a
