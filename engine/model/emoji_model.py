"""Reference colour emoji: CBLC/CBDT bitmap fonts (Noto Color Emoji), PNG glyphs
scaled to the text size with a box filter in premultiplied alpha. client/src/emoji.rs ports it."""
import png_model as P

ZERO_WIDTH = set([0xFE0E, 0xFE0F, 0x200D] + list(range(0x1F3FB, 0x1F400)))

# Characters shown as colour emoji by default (Unicode Emoji_Presentation), as ranges.
EMOJI_DEFAULT = [
    (0x231A, 0x231B), (0x23E9, 0x23EC), (0x23F0, 0x23F0), (0x23F3, 0x23F3), (0x25FD, 0x25FE),
    (0x2614, 0x2615), (0x2648, 0x2653), (0x267F, 0x267F), (0x2693, 0x2693), (0x26A1, 0x26A1),
    (0x26AA, 0x26AB), (0x26BD, 0x26BE), (0x26C4, 0x26C5), (0x26CE, 0x26CE), (0x26D4, 0x26D4),
    (0x26EA, 0x26EA), (0x26F2, 0x26F3), (0x26F5, 0x26F5), (0x26FA, 0x26FA), (0x26FD, 0x26FD),
    (0x2705, 0x2705), (0x270A, 0x270B), (0x2728, 0x2728), (0x274C, 0x274C), (0x274E, 0x274E),
    (0x2753, 0x2755), (0x2757, 0x2757), (0x2795, 0x2797), (0x27B0, 0x27B0), (0x27BF, 0x27BF),
    (0x2B1B, 0x2B1C), (0x2B50, 0x2B50), (0x2B55, 0x2B55), (0x1F004, 0x1F004), (0x1F0CF, 0x1F0CF),
    (0x1F18E, 0x1F18E), (0x1F191, 0x1F19A), (0x1F1E6, 0x1F1FF), (0x1F201, 0x1F201), (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F), (0x1F232, 0x1F236), (0x1F238, 0x1F23A), (0x1F250, 0x1F251), (0x1F300, 0x1F320),
    (0x1F32D, 0x1F335), (0x1F337, 0x1F37C), (0x1F37E, 0x1F393), (0x1F3A0, 0x1F3CA), (0x1F3CF, 0x1F3D3),
    (0x1F3E0, 0x1F3F0), (0x1F3F4, 0x1F3F4), (0x1F3F8, 0x1F43E), (0x1F440, 0x1F440), (0x1F442, 0x1F4FC),
    (0x1F4FF, 0x1F53D), (0x1F54B, 0x1F54E), (0x1F550, 0x1F567), (0x1F57A, 0x1F57A), (0x1F595, 0x1F596),
    (0x1F5A4, 0x1F5A4), (0x1F5FB, 0x1F64F), (0x1F680, 0x1F6C5), (0x1F6CC, 0x1F6CC), (0x1F6D0, 0x1F6D2),
    (0x1F6D5, 0x1F6D7), (0x1F6DC, 0x1F6DF), (0x1F6EB, 0x1F6EC), (0x1F6F4, 0x1F6FC), (0x1F7E0, 0x1F7EB),
    (0x1F7F0, 0x1F7F0), (0x1F90C, 0x1F93A), (0x1F93C, 0x1F945), (0x1F947, 0x1F9FF), (0x1FA70, 0x1FAFF),
]


def emoji_default(cp):
    for a, b in EMOJI_DEFAULT:
        if a <= cp <= b:
            return True
    return False


class EmojiError(Exception):
    pass


class Emoji(object):
    def __init__(self, face):
        self.f = face
        if "CBLC" not in face.tables or "CBDT" not in face.tables:
            raise EmojiError("no CBLC/CBDT tables")
        self.cblc = face.tables["CBLC"][0]
        self.cbdt = face.tables["CBDT"][0]
        n = face.u32(self.cblc + 4)
        best = None
        for i in range(n):
            rec = self.cblc + 8 + 48 * i
            ppem = face.u8(rec + 44)
            if best is None or ppem > best[0]:
                best = (ppem, rec)
        if best is None:
            raise EmojiError("no bitmap strikes")
        self.ppem, rec = best
        arr = self.cblc + face.u32(rec)
        nsub = face.u32(rec + 8)
        self.subs = []
        for i in range(nsub):
            e = arr + 8 * i
            first, last, add = face.u16(e), face.u16(e + 2), face.u32(e + 4)
            sub = arr + add
            self.subs.append((first, last, face.u16(sub), face.u16(sub + 2), face.u32(sub + 4), sub + 8))

    def locate(self, gid):
        """(image format, offset, length) of a glyph's data in CBDT, or None."""
        f = self.f
        for first, last, ifmt, imgfmt, dataoff, offs in self.subs:
            if first <= gid <= last:
                i = gid - first
                if ifmt == 1:
                    a, b = f.u32(offs + 4 * i), f.u32(offs + 4 * i + 4)
                elif ifmt == 3:
                    a, b = f.u16(offs + 2 * i), f.u16(offs + 2 * i + 2)
                else:
                    return None
                if b <= a:
                    return None
                return imgfmt, self.cbdt + dataoff + a, b - a
        return None

    def png(self, gid):
        """((height, width, bearing x, bearing y, advance), PNG bytes) or None."""
        loc = self.locate(gid)
        if loc is None:
            return None
        fmt, o, ln = loc
        f = self.f
        if fmt == 17:
            h, w, bx, by, adv = f.u8(o), f.u8(o + 1), _i8(f.u8(o + 2)), _i8(f.u8(o + 3)), f.u8(o + 4)
            dlen, p = f.u32(o + 5), o + 9
        elif fmt == 18:
            h, w, bx, by, adv = f.u8(o), f.u8(o + 1), _i8(f.u8(o + 2)), _i8(f.u8(o + 3)), f.u8(o + 4)
            dlen, p = f.u32(o + 8), o + 12
        else:
            return None
        if p + dlen > o + ln:
            return None
        return (h, w, bx, by, adv), bytes(f.d[p:p + dlen])

    def render(self, gid, size):
        """(w, h, left, top, adv, premultiplied RGBA bytes) at `size` pixels, or None."""
        got = self.png(gid)
        if got is None:
            return None
        (mh, mw, bx, by, adv), png = got
        try:
            sw, sh, rgba = P.decode(png)
        except P.PngError:
            return None
        pp = self.ppem
        w = max(1, (sw * size * 2 + pp) // (2 * pp))
        h = max(1, (sh * size * 2 + pp) // (2 * pp))
        left = (bx * size * 2 + pp) // (2 * pp)
        top = -((by * size * 2 + pp) // (2 * pp))
        advance = (adv * size * 2 + pp) // (2 * pp)
        return w, h, left, top, advance, box_scale(rgba, sw, sh, w, h)


def box_scale(rgba, sw, sh, w, h):
    """Straight RGBA scaled to w x h by averaging each output pixel's source box, premultiplied."""
    out = bytearray(w * h * 4)
    for oy in range(h):
        y0 = oy * sh // h
        y1 = max(y0 + 1, (oy + 1) * sh // h)
        for ox in range(w):
            x0 = ox * sw // w
            x1 = max(x0 + 1, (ox + 1) * sw // w)
            sr = sg = sb = sa = n = 0
            for yy in range(y0, y1):
                for xx in range(x0, x1):
                    i = (yy * sw + xx) * 4
                    a = rgba[i + 3]
                    sr += rgba[i] * a // 255
                    sg += rgba[i + 1] * a // 255
                    sb += rgba[i + 2] * a // 255
                    sa += a
                    n += 1
            o = (oy * w + ox) * 4
            out[o] = sr // n
            out[o + 1] = sg // n
            out[o + 2] = sb // n
            out[o + 3] = sa // n
    return out


def _i8(v):
    return v - 256 if v >= 128 else v
