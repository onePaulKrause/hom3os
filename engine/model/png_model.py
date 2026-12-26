"""Reference PNG decoder: 8-bit grey/RGB/grey+alpha/RGBA, palette 1/2/4/8-bit with tRNS,
16-bit reduced to 8, non-interlaced. Returns (w, h, RGBA bytes). client/src/pngdec.rs ports it."""
from inflate_model import zlib_decompress, InflateError

MAX_SIDE = 4096


class PngError(Exception):
    pass


def _u32(d, o):
    return (d[o] << 24) | (d[o + 1] << 16) | (d[o + 2] << 8) | d[o + 3]


def _paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode(d):
    if len(d) < 8 or bytes(d[:8]) != b"\x89PNG\r\n\x1a\n":
        raise PngError("not a PNG")
    pos, w, h, depth, ctype, inter = 8, 0, 0, 0, 0, 0
    pal, trns, idat = b"", b"", bytearray()
    seen_ihdr = False
    while pos + 8 <= len(d):
        ln = _u32(d, pos)
        typ = bytes(d[pos + 4:pos + 8])
        if pos + 12 + ln > len(d):
            raise PngError("chunk past the end")
        body = d[pos + 8:pos + 8 + ln]
        pos += 12 + ln
        if typ == b"IHDR":
            if ln != 13:
                raise PngError("bad IHDR")
            w, h, depth, ctype, inter = _u32(body, 0), _u32(body, 4), body[8], body[9], body[12]
            seen_ihdr = True
        elif typ == b"PLTE":
            pal = bytes(body)
        elif typ == b"tRNS":
            trns = bytes(body)
        elif typ == b"IDAT":
            idat += body
        elif typ == b"IEND":
            break
    if not seen_ihdr or w == 0 or h == 0 or w > MAX_SIDE or h > MAX_SIDE:
        raise PngError("bad size")
    if inter != 0:
        raise PngError("interlaced PNG")
    chans = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}.get(ctype)
    if chans is None or depth not in (1, 2, 4, 8, 16) or (ctype != 3 and ctype != 0 and depth < 8) or (ctype == 3 and depth == 16):
        raise PngError("unsupported colour type or depth")
    bits = chans * depth
    stride = (w * bits + 7) // 8
    bpp = max(1, bits // 8)
    try:
        raw = zlib_decompress(bytes(idat), (stride + 1) * h)
    except InflateError as e:
        raise PngError(str(e))
    if len(raw) < (stride + 1) * h:
        raise PngError("image data too short")
    cur = bytearray(stride)
    prev = bytearray(stride)
    out = bytearray(w * h * 4)
    for y in range(h):
        f = raw[y * (stride + 1)]
        row = raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)]
        for i in range(stride):
            x = row[i]
            a = cur[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            if f == 0:
                v = x
            elif f == 1:
                v = x + a
            elif f == 2:
                v = x + b
            elif f == 3:
                v = x + ((a + b) >> 1)
            elif f == 4:
                v = x + _paeth(a, b, c)
            else:
                raise PngError("bad filter")
            cur[i] = v & 0xFF
        for x in range(w):
            o = (y * w + x) * 4
            if depth == 16:
                s = cur[x * chans * 2:(x + 1) * chans * 2:2]  # high bytes
            elif depth == 8:
                s = cur[x * chans:(x + 1) * chans]
            else:
                bitpos = x * depth
                byte = cur[bitpos >> 3]
                shift = 8 - depth - (bitpos & 7)
                s = [(byte >> shift) & ((1 << depth) - 1)]
            if ctype == 0:
                g = s[0] if depth >= 8 else (s[0] * 255) // ((1 << depth) - 1)
                al = 255
                if len(trns) >= 2:
                    tv = (trns[0] << 8) | trns[1]
                    raw_v = s[0] if depth < 16 else (cur[x * 2] << 8) | cur[x * 2 + 1]
                    if raw_v == tv:
                        al = 0
                out[o:o + 4] = bytes((g, g, g, al))
            elif ctype == 2:
                out[o:o + 4] = bytes((s[0], s[1], s[2], 255))
            elif ctype == 3:
                i = s[0]
                if 3 * i + 2 >= len(pal):
                    raise PngError("palette index out of range")
                al = trns[i] if i < len(trns) else 255
                out[o:o + 4] = bytes((pal[3 * i], pal[3 * i + 1], pal[3 * i + 2], al))
            elif ctype == 4:
                out[o:o + 4] = bytes((s[0], s[0], s[0], s[1]))
            else:
                out[o:o + 4] = bytes((s[0], s[1], s[2], s[3]))
        prev, cur = cur, prev
    return w, h, out
