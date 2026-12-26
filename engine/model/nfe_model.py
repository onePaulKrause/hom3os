#!/usr/bin/env python3
"""Reference model: the native client's layout and drawing, in Python.

The Rust client (client/src/) is a line-for-line port of this file; text comes from
TrueType faces through ttf_model.py exactly as client/src/text.rs does. Both use integer
math only, so both must produce the same pixels for the same view tree;
tools/compare.py compares them exactly. The theme colours and the built-in fallback letters
are the HOM3OS kernel's own (its src/ui.rs THEMES, src/font.rs and assets/*.alpha), never
re-typed. The text gamma, the blur of shadows and the dither follow Skia's own routines
(Copyright Google Inc., BSD terms: THIRD_PARTY_NOTICES.md).

    python3 nfe_model.py tree.json out.png [state.json]
(themes: client/src/theme.rs; fonts: $HOM3_FONTS, else fonts/)
"""
import json
import math
import os
import re
import struct
import sys
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ttf_model as TT  # noqa: E402
import emoji_model as EM  # noqa: E402
import png_model as PM  # noqa: E402
import jpeg_model as JM  # noqa: E402

W, H = 800, 1280
# the largest text drawn, in px: a 96 CSS px heading on a 4K monitor (a CSS px at 2)
MAX_TEXT_PX = 192
BAR_H_BASE = 64
BAND = 24  # the kernel's system band at the top of the panel
PAD_BASE = 16
GAP_BASE = 12
CARD_PAD_BASE = 16
BTN_H_BASE = 56
FIELD_H_BASE = 56
RADIUS_BASE = 10
KB_H_BASE = 400
TOAST_H_BASE = 56
NAV_H_BASE = 48


# ------------------------------------------------------------------ assets
SIZES = {"TITLE": 34, "UI": 21, "SMALL": 15, "MONO": 15}
REF_PPI10 = 1890  # the reference: the Surenoo SDSO080A 8.0-inch 800 x 1280 (189 ppi)
PPI10 = REF_PPI10


def ui_scale():
    return max(50, min(300, (PPI10 * 100 + REF_PPI10 // 2) // REF_PPI10))


def dp(v):
    """A size given for the reference 189-ppi panel, in this panel's pixels (client/src/gfx.rs dp)."""
    return (v * ui_scale() + 50) // 100


def dp_bar_h():
    return dp(BAR_H_BASE)


def dp_pad():
    return dp(PAD_BASE)


def dp_gap():
    return dp(GAP_BASE)


def dp_card_pad():
    return dp(CARD_PAD_BASE)


def dp_btn_h():
    return dp(BTN_H_BASE)


def dp_field_h():
    return dp(FIELD_H_BASE)


def dp_radius():
    return dp(RADIUS_BASE)


def dp_kb_h():
    return dp(KB_H_BASE)


def dp_toast_h():
    return dp(TOAST_H_BASE)


def dp_nav_h():
    return dp(NAV_H_BASE)



class TStyle(object):
    """One text style: its face order, size and line metrics (client/src/text.rs). With size64 a
    page's text as a browser sets it (text.rs Style::Fr): the size in 64ths of a px, each glyph
    advancing by its own width at that size, kerned, placed to a quarter of a pixel."""

    def __init__(self, name, faces, size, emoji, skew=0.0, size64=None):
        self.name, self.faces, self.size, self.emoji, self.skew = name, faces, size, emoji, skew
        self.frac = size64 is not None
        self.size64 = size64 if self.frac else size * 64
        self.asc, self.desc, self.line_h = TT.line_metrics(faces[0], self.size64 / 64.0)
        # text.rs metrics: a page's face as Chromium on Linux takes it at a scale above 1 (glyphs
        # placed between pixels): a descent rounded down borrows a pixel from the ascent
        f0 = faces[0]
        if self.frac and 1.3 * (PPI10 / 10.0) / 189.0 > 1.0 and self.desc < -f0.descent * (float(self.size64 / 64.0) / float(f0.upem)) and self.asc >= 1:
            self.asc -= 1
            self.desc += 1
        self.cache = {}

    def _emoji(self, ch):
        if self.emoji is None:
            return None
        gid = self.emoji.f.glyph_index(ord(ch))
        if not gid:
            return None
        r = self.emoji.render(gid, self.size)
        if r is None:
            return None
        w, h, left, top, adv, px = r
        return (w, h, left, top, adv, None, px, adv * 64, None, 0)

    def glyph(self, ch, pref=False, phase=0):
        """(w, h, left, top, adv, coverage or None, premultiplied RGBA or None, advance in 64ths
        of a px, the face that drew it or None, its glyph there)."""
        key = (ch, pref, phase)
        g = self.cache.get(key)
        if g is None:
            if pref:
                g = self._emoji(ch)
            if g is None:
                face, gid = None, 0
                for f in self.faces:
                    i = f.glyph_index(ord(ch))
                    if i:
                        face, gid = f, i
                        break
                if face is None:
                    g = self._emoji(ch)
                if g is None:
                    if face is None:
                        face = self.faces[0]
                    g = self._render(face, gid, phase)
            self.cache[key] = g
        return g

    def _render(self, face, gid, phase):
        """text.rs render: a face's glyph at this style's size (a page's a quarter of a pixel at a
        time)."""
        dx = phase * 0.25 if self.frac else 0.0
        try:
            gw, gh, left, top, adv, cov = TT.glyph_bitmap(face, gid, self.size64 / 64.0, self.skew, dx)
            adv64 = at_size(face.advance(gid), self.size64, face.upem) if self.frac else adv * 64
            return (gw, gh, left, top, adv, cov, None, adv64, face, gid)
        except Exception:
            return (0, 0, 0, 0, self.size // 2, bytearray(), None, (self.size // 2) * 64, None, 0)

    def gglyph(self, face, gid, phase):
        """text.rs gglyph: a glyph by its number in a face (a ligature's)."""
        key = ("G", id(face), gid, phase)
        g = self.cache.get(key)
        if g is None:
            g = self._render(face, gid, phase)
            self.cache[key] = g
        return g


MARK_RANGES = ((0x300, 0x36F), (0x1AB0, 0x1AFF), (0x1DC0, 0x1DFF), (0x20D0, 0x20FF), (0xFE20, 0xFE2F))


def is_mark(c):
    """text.rs is_mark: a combining mark, drawn over the letter before it with no advance."""
    o = ord(c)
    return any(a <= o <= b for a, b in MARK_RANGES)


def shape(f, s, liga):
    """text.rs shape: a page's text as glyphs, each [first char, prefers emoji, last char,
    characters, face, glyph, ligature, advance64, kerning64 before it, drawn left by64]."""
    v = []
    for c, pref in units(s):
        g = f.glyph(c, pref)
        face, gid, adv64 = g[8], g[9], g[7]
        mark = is_mark(c) and face is not None
        v.append([c, pref, c, 1, face, gid, False, 0 if mark else adv64, 0, adv64 if mark else 0])
    if liga and len(v) > 1:
        most = max([len(getattr(fc, "liga", [])) for fc in f.faces] + [0])
        for lk in range(most):
            i = 0
            while i + 1 < len(v):
                face = v[i][4]
                if face is None:
                    i += 1
                    continue
                gs = []
                for g in v[i:i + 8]:
                    if g[4] is not face:
                        break
                    gs.append(g[5])
                r = face.ligature(lk, gs)
                if r is not None:
                    lg, n = r
                    if 2 <= n <= len(gs):
                        try:
                            adv64 = at_size(face.advance(lg), f.size64, face.upem)
                        except Exception:
                            adv64 = 0
                        last = v[i + n - 1][2]
                        nch = sum(g[3] for g in v[i:i + n])
                        v[i] = [v[i][0], False, last, nch, face, lg, True, adv64, 0, 0]
                        del v[i + 1:i + n]
                i += 1
    for i in range(1, len(v)):
        if kerned(v[i - 1][2], v[i][0]):
            v[i][8] = kern64(f, (v[i - 1][4], v[i - 1][5]), (v[i][4], v[i][5]))
    return v


def puts(f, s, x, ls64):
    """text.rs puts: where each glyph of s goes drawn from x ([(pen, glyph)]), and the advance
    of the whole."""
    return puts64(f, s, x * 64, ls64)


def puts64(f, s, x64, ls64):
    """text.rs puts64: puts from x64 (64ths of a px)."""
    pen64 = x64
    k = 0
    if f.frac:
        sets = shape(f, s, ls64 == 0)
    else:
        sets = [[c, pref, c, 1, None, 0, False, 0, 0, 0] for c, pref in units(s)]
    out = []
    for sg in sets:
        pen64 += sg[8]
        at64 = pen64 + k * ls64 - sg[9]
        k += sg[3]
        if f.frac:
            q = (at64 + 8) // 16
            pen, phase = q // 4, q % 4
        else:
            pen, phase = (at64 + 32) // 64, 0
        g = f.gglyph(sg[4], sg[5], phase) if sg[6] else f.glyph(sg[0], sg[1], phase)
        out.append((pen, g))
        pen64 += sg[7] if f.frac else f.glyph(sg[0], sg[1], 0)[7]
    return out, round64(pen64 - x64 + k * ls64)


# glyphs' shadows (text.rs Sys.shades): (glyph, blur in 64ths) -> (glyph, w, h, left, top, mask)
SHADES = {}


def _gamma_tables():
    """text.rs gamma_tables: a browser's text gamma (contrast 0.2, gamma 1.2): a glyph's coverage
    as drawn, for each of 8 luminances of the text's colour."""
    t = []
    for k in range(8):
        src = ((k << 5) | (k << 2) | (k >> 1)) / 255.0
        lin_src = math.pow(src, 1.2)
        dst = 1.0 - src
        lin_dst = math.pow(dst, 1.2)
        adj = 0.2 * lin_dst
        tab = []
        for i in range(256):
            raw = i / 255.0
            srca = raw + (1.0 - raw) * adj * raw
            if abs(src - dst) < 1.0 / 256.0:
                r = srca
            else:
                lin_out = lin_src * srca + (1.0 - srca) * lin_dst
                r = (math.pow(lin_out, 1.0 / 1.2) - dst) / (src - dst)
            tab.append(max(0, min(255, int(math.floor(255.0 * r + 0.5)))))
        t.append(tab)
    return t


GAMMA_TABLES = _gamma_tables()


def gamma_for(c):
    """text.rs gamma_for: the text gamma table for words in colour c."""
    def ch(v_):
        return math.pow((v_ & 255) / 255.0, 1.2)
    luma = ch(c >> 16) * 0.2126 + ch(c >> 8) * 0.7152 + ch(c) * 0.0722
    lum = max(0, min(255, int(math.floor(math.pow(luma, 1.0 / 1.2) * 255.0 + 0.5))))
    return GAMMA_TABLES[lum >> 5]


def blur_reach(sigma):
    """text.rs blur_reach: how far a browser's blur of a mask by a Gaussian of sigma reaches."""
    if 3.0 * sigma <= 1.0:
        return 0
    if sigma < 2.0:
        return len(gauss_factors(sigma)) - 1
    return plan_gauss(sigma)[1]


def gauss_factors(sigma):
    """text.rs gauss_factors: the discrete Gaussian (Skia's SkGaussFilter) from the middle out."""
    var = sigma * sigma

    def i0(t):
        q = t * t / 4.0
        sum_, factor, k = 1.0, 1.0, 1.0
        while factor > 1.0 / 1000000.0:
            factor *= q / (k * k)
            sum_ += factor
            k += 1.0
        return sum_

    def i1(t):
        q = t * t / 4.0
        sum_ = t / 2.0
        factor, k = sum_, 1.0
        while factor > 1.0 / 1000000.0:
            factor *= q / (k * (k + 1.0))
            sum_ += factor
            k += 1.0
        return sum_

    d = math.exp(var)
    b = [i0(var), i1(var)]
    g = [b[0] / d, b[1] / d]
    n = 1
    while g[n] > 1.0 / 100.0 and n < 8:
        nxt = -(2.0 * n / var) * b[n] + b[n - 1]
        b.append(nxt)
        g.append(nxt / d)
        n += 1
    g = g[:n]
    sum_ = 0.0
    for i in range(n - 1, 0, -1):
        sum_ += 2.0 * g[i]
    sum_ += g[0]
    g = [v_ / sum_ for v_ in g]
    sum_ = 0.0
    for i in range(n - 1, 0, -1):
        sum_ += 2.0 * g[i]
    g[0] = 1.0 - sum_
    return g


def plan_gauss(sigma):
    """text.rs plan_gauss: Skia's three box sums for a sigma of 2 or more (window, reach,
    2^32 over their divisor)."""
    possible = math.floor(sigma * 3.0 * math.sqrt(2.0 * math.pi) / 4.0 + 0.5)
    window = max(1, int(possible))
    border = 3 * ((window - 1) // 2) if window & 1 else 3 * (window // 2) - 1
    w2 = window * window
    w3 = w2 * window
    divisor = w3 if window & 1 else w3 + w2
    weight = int(math.floor(1.0 / divisor * 4294967296.0 + 0.5))
    return window, border, weight


def blur_line(src, g, plan):
    """text.rs blur_line: one row or column of a mask blurred."""
    n = len(src)
    if g:
        r = len(g) - 1
        out = [0] * n
        for x in range(n):
            sum_ = 128
            for j in range(max(0, x - r), min(n - 1, x + r) + 1):
                sum_ += ((src[j] << 8) * g[abs(j - x)]) >> 16
            out[x] = sum_ >> 8
        return out
    window, border, weight = plan
    w2 = window if window & 1 else window + 1
    tn = n + border
    s0 = [0] * tn
    s1 = [0] * tn
    out = [0] * n
    a0 = a1 = a2 = 0
    for t in range(tn):
        if t < n:
            a0 += src[t]
        if t >= window and t - window < n:
            a0 -= src[t - window]
        s0[t] = a0
        a1 += a0
        if t >= window:
            a1 -= s0[t - window]
        s1[t] = a1
        a2 += a1
        if t >= w2:
            a2 -= s1[t - w2]
        if t >= border:
            out[t - border] = (weight * a2 + (1 << 31)) >> 32
    return out


def mask_blur(m, w, h, sigma):
    """text.rs mask_blur: a mask blurred in place as a browser blurs a glyph's shadow (Skia's
    SkMaskBlurFilter): across, then down, each pass rounded to 0..255."""
    if 3.0 * sigma <= 1.0 or w == 0 or h == 0:
        return
    g = [int(math.floor(d * 65536.0 + 0.5)) for d in gauss_factors(sigma)] if sigma < 2.0 else []
    plan = plan_gauss(sigma)
    for y in range(h):
        m[y * w:(y + 1) * w] = blur_line(m[y * w:(y + 1) * w], g, plan)
    for x in range(w):
        col = blur_line(m[x::w], g, plan)
        m[x::w] = col


def grad_at(g, t):
    """gfx.rs GradPaint::at: the colour (premultiplied) at a place along a gradient."""
    stops = g["stops"]
    n = len(stops)
    if g["repeating"]:
        a, b = stops[0][0], stops[n - 1][0]
        if b - a > 0.000001:
            t = a + (t - a) % (b - a)
    if t <= stops[0][0]:
        return stops[0][1]
    if t >= stops[n - 1][0]:
        return stops[n - 1][1]
    for i in range(n - 1):
        p0, c0 = stops[i]
        p1, c1 = stops[i + 1]
        if t < p1:
            if p1 <= p0:
                return c1
            f = (t - p0) / (p1 - p0)
            return (c0[0] + (c1[0] - c0[0]) * f, c0[1] + (c1[1] - c0[1]) * f, c0[2] + (c1[2] - c0[2]) * f, c0[3] + (c1[3] - c0[3]) * f)
    return stops[n - 1][1]


def at_size(units, size64, upem):
    """text.rs at_size: units x size64 / upem, the nearest 64th (halves up)."""
    return (2 * units * size64 + upem) // (2 * upem)


def kerned(a, b):
    """text.rs kerned: inside a word, never across a space."""
    def spacey(c):
        return c == " " or c == "\u00a0" or "\u2000" <= c <= "\u200b" or c in "\u202f\u205f\u3000"
    return not (spacey(a) or spacey(b))


def join_kern(a, b, f):
    """text.rs join_kern: the kerning between the end of one piece of a page's word and the start
    of the next on the same line."""
    if not getattr(f, "frac", False):
        return 0
    ua, ub = units(a), units(b)
    if not ua or not ub:
        return 0
    (ca, pa), (cb, pb) = ua[-1], ub[0]
    if not kerned(ca, cb):
        return 0
    ga, gb = f.glyph(ca, pa), f.glyph(cb, pb)
    return kern64(f, (ga[8], ga[9]), (gb[8], gb[9]))


def kern64(f, a, b):
    """text.rs kern64: the kerning in 64ths of a px between two glyphs of a page's text (a and b:
    (face, glyph)); none across faces."""
    if not f.frac or a[0] is None or a[0] is not b[0]:
        return 0
    face = a[0]
    kc = face.__dict__.setdefault("_kern_cache", {})
    units = kc.get((a[1], b[1]))
    if units is None:
        units = face.kern(a[1], b[1])
        kc[(a[1], b[1])] = units
    if units == 0:
        return 0
    return at_size(units, f.size64, face.upem)


def units(s):
    """(char, prefers emoji) for each drawn character: line breaks, tabs and zero-width
    joiners/selectors/skin-tone modifiers draw nothing. Emoji-by-default characters, or any followed
    by U+FE0F, ask for the colour emoji face; U+FE0E after one asks for text."""
    out = []
    n = len(s)
    for i in range(n):
        ch = s[i]
        if ch in "\r\n\t" or ord(ch) in EM.ZERO_WIDTH:
            continue
        nxt = s[i + 1] if i + 1 < n else ""
        out.append((ch, nxt == "\ufe0f" or (EM.emoji_default(ord(ch)) and nxt != "\ufe0e")))
    return out


def load_fonts(fdir):
    def face(name):
        p = os.path.join(fdir, name)
        return TT.Face(open(p, "rb").read()) if os.path.isfile(p) else None
    sans = face("SpaceGrotesk-Regular.ttf") or face("DejaVuSans.ttf")  # the app's own face first
    if sans is None:
        raise SystemExit("no sans face in " + fdir)
    bold = face("SpaceGrotesk-Bold.ttf") or face("DejaVuSans-Bold.ttf")
    mono_jb = face("JetBrainsMono-Regular.ttf")
    mono = mono_jb or face("DejaVuSansMono.ttf")
    # the mono face's own bold (text.rs init); serif from DejaVu
    if mono_jb is not None:
        mono_bold = face("JetBrainsMono-Bold.ttf")
    elif mono is not None:
        mono_bold = face("DejaVuSansMono-Bold.ttf")
    else:
        mono_bold = None
    serif = face("DejaVuSerif.ttf")
    serif_bold = face("DejaVuSerif-Bold.ttf") if serif is not None else None
    wide = face("DejaVuSans.ttf") if os.path.isfile(os.path.join(fdir, "SpaceGrotesk-Regular.ttf")) else None
    ef = face("NotoColorEmoji.ttf")
    emoji = EM.Emoji(ef) if ef is not None else None
    order = {
        "TITLE": [f for f in (bold, sans, wide) if f is not None],
        "MONO": [f for f in (mono, sans, wide) if f is not None],
        "UI": [f for f in (sans, mono, wide) if f is not None],
        "SMALL": [f for f in (sans, mono, wide) if f is not None],
    }
    fonts = dict((k, TStyle(k, order[k], dp(SIZES[k]), emoji)) for k in SIZES)
    for k in SIZES:
        fonts[k].kind = {"TITLE": 1, "MONO": 2}.get(k, 0)  # text.rs kind_of
    fonts["_order"] = {0: order["UI"], 1: order["TITLE"], 2: order["MONO"],
                       3: [f for f in (mono_bold, mono, sans, wide) if f is not None],
                       4: [f for f in (serif, sans, mono, wide) if f is not None],
                       5: [f for f in (serif_bold, serif, bold, sans, wide) if f is not None]}
    fonts["_emoji"] = emoji
    return fonts


ITALIC = 8
SKEW = 0.25  # Skia's synthetic oblique: a browser's italic for a family that has none


def kind_for(bold, family, italic):
    """text.rs kind_for: bold, family (0 sans, 1 mono, 2 serif) and italic as a kind."""
    k = {(1, False): 2, (1, True): 3, (2, False): 4, (2, True): 5}.get((family, bool(bold)), 1 if bold else 0)
    return k | (ITALIC if italic else 0)


def px_style(fonts, kind, size):
    """client/src/text.rs Style::Px(kind, size): 0 sans, 1 bold, 2 mono, 3 mono bold, 4 serif,
    5 serif bold (unknown: sans), plus ITALIC (8) for slanted."""
    size = max(9, min(MAX_TEXT_PX, size))
    fk = kind & 7
    if fk > 5:
        fk = 0
    kind = fk | (kind & ITALIC)
    key = ("PX", kind, size)
    if key not in fonts:
        fonts[key] = TStyle("PX", fonts["_order"][fk], size, fonts["_emoji"], SKEW if kind & ITALIC else 0.0)
        fonts[key].kind = kind
    return fonts[key]


def field_metrics(f):
    """text.rs field_metrics: a style's first face's average character width, the reach of its
    glyphs' bounds and the advance of "0", in ems."""
    face = f.faces[0]
    u = float(face.upem)
    gid = face.glyph_index(ord("0"))
    zero = face.advance(gid) if gid else 0
    return max(0, face.avg_w) / u, (face.x_max - face.x_min) / u, zero / u


def fr_style(fonts, kind, size64):
    """client/src/text.rs Style::Fr(kind, size64): a page's face at a size in 64ths of a px."""
    size64 = max(9 * 64, min(MAX_TEXT_PX * 64, size64))
    fk = kind & 7
    if fk > 5:
        fk = 0
    kind = fk | (kind & ITALIC)
    key = ("FR", kind, size64)
    if key not in fonts:
        size = max(9, min(MAX_TEXT_PX, (size64 + 32) // 64))
        fonts[key] = TStyle("FR", fonts["_order"][fk], size, fonts["_emoji"], SKEW if kind & ITALIC else 0.0, size64)
        fonts[key].kind = kind
    return fonts[key]


NAMED_SIZE = {"TITLE": 34, "UI": 21, "SMALL": 15, "MONO": 15}
NAMED_KIND = {"TITLE": 1, "UI": 0, "SMALL": 0, "MONO": 2}
READABLE = 70


def st_color(n, key):
    st = n.get("st")
    v = st.get(key) if isinstance(st, dict) else None
    if isinstance(v, str) and len(v) == 7 and v.startswith("#"):
        try:
            return int(v[1:], 16)
        except ValueError:
            return None
    return None


def st_int(n, key):
    st = n.get("st")
    v = st.get(key) if isinstance(st, dict) else None
    return v if isinstance(v, int) and not isinstance(v, bool) else None


def luma(c):
    return (((c >> 16) & 255) * 299 + ((c >> 8) & 255) * 587 + (c & 255) * 114) // 1000


def readable(fg, bg):
    return abs(luma(fg) - luma(bg)) >= READABLE


def node_font(cx, n, base_name):
    """The node's own size, weight, family and slant when the page gives them (view.rs node_font)."""
    fs, fw, ff, it = st_int(n, "fs"), st_int(n, "fw"), st_int(n, "ff"), st_int(n, "it")
    fz = st_int(n, "fz")  # a page's size in 64ths of a px (text.rs Style::Fr)
    if fs is None and fz is None and fw is None and ff is None and it is None:
        return cx.f[base_name]
    if fz is not None:
        # a page's run or block gives its whole face (view.rs)
        return fr_style(cx.f, kind_for((fw if fw is not None else 400) >= 600, max(0, min(2, ff or 0)), bool(it)), fz)
    size = max(9, min(MAX_TEXT_PX, fs)) if fs is not None else dp(NAMED_SIZE[base_name])
    if ff is not None or it is not None:
        kind = kind_for((fw if fw is not None else 400) >= 600, max(0, min(2, ff or 0)), bool(it))
    elif (fw if fw is not None else 400) >= 600:
        kind = 1
    elif NAMED_KIND[base_name] == 2:
        kind = 2
    elif fw is not None:
        kind = 0
    else:
        kind = NAMED_KIND[base_name]
    return px_style(cx.f, kind, size)


def lerp_c(c1, c2, i, n):
    if n <= 1:
        return c1
    d = n - 1
    t = max(0, min(d, i))

    def ch(s):
        a, b = (c1 >> s) & 255, (c2 >> s) & 255
        return (a * (d - t) + b * t + d // 2) // d
    return (ch(16) << 16) | (ch(8) << 8) | ch(0)


def st_grad(n):
    a, b = st_color(n, "g1"), st_color(n, "g2")
    if a is None or b is None:
        return None
    st = n.get("st") if isinstance(n.get("st"), dict) else {}
    return a, b, st.get("gd") != "h"


_ALNUM = set("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789")


def breaks_after(chars, i):
    """Whether a line may break after chars[i]: a hyphen with an ASCII letter or digit on each
    side (well-known, 2026-11-02), as a browser breaks (text.rs breaks_after)."""
    return chars[i] == "-" and 0 < i < len(chars) - 1 and chars[i - 1] in _ALNUM and chars[i + 1] in _ALNUM


def hyphen_pieces(s):
    """A word in the pieces a line may break it into (after its hyphens)."""
    out, cur = [], ""
    for i, ch in enumerate(s):
        cur += ch
        if breaks_after(s, i):
            out.append(cur)
            cur = ""
    if cur or not out:
        out.append(cur)
    return out


# how far under its top the first line of the text rich_text laid out last has its baseline
# (view.rs last_first_base: a row that sets its boxes on one baseline asks after measuring one)
FIRST_LA = [0]
# and its last line's (view.rs LAST_LA); where it put the boxes among its words (ATOMS_AT)
LAST_LA = [0]
# the same exactly: 64ths of a px past the y it was given (view.rs FIRST_B64, LAST_B64)
FIRST_B64 = [0]
LAST_B64 = [0]
# handed to the next rich_text: how far past its y its exact top is (64ths of a px); from the last
# one: its exact height (view.rs RICH_REM, RICH_H64)
RICH_REM = [0]
RICH_H64 = [0]
ATOMS_AT = []
OBJ = "\ufffc"  # a box among the words of a run (view.rs OBJ)
VA_BASELINE, VA_MIDDLE, VA_TOP, VA_BOTTOM, VA_TEXT_TOP, VA_TEXT_BOTTOM = 0, 1, 2, 3, 4, 5


def lead64(lq, a, d):
    """view.rs lead64: text in a line height (64ths of a px) from its face's ascent and descent:
    half the leading above, rounded down to the whole pixel (halved toward zero first), the rest
    below. (reach above the baseline, reach below it) in 64ths."""
    diff = lq - (a + d) * 64
    half = diff // 2 if diff >= 0 else -((-diff) // 2)
    top = a * 64 + (half // 64) * 64
    return top, lq - top


def rich_text(cx, n, runs, x, y, w):
    """view.rs rich_text: styled runs wrapped across runs on one baseline per line."""
    # its exact top past y (handed by the block it is in; none for the engine's own screens)
    r0, RICH_REM[0] = RICH_REM[0], 0
    t, f, cv = cx.t, cx.f, cx.cv
    sy = y - cx.scroll
    st = n.get("s") if isinstance(n.get("s"), str) else ""
    base_name = STYLE_FONT.get(st, "UI")
    base = node_font(cx, n, base_name)
    base_col = s_color(t, st)
    if base_col == t["text"] or cx.styled:
        base_col = cx.fg
    c = st_color(n, "fg")
    if c is not None and readable(c, cx.bg):
        base_col = c
    fonts, cols = [], []
    # a box among the words: one piece of its own width that the line may break before or after;
    # its height, baseline and vertical-align say how the line stands around it (view.rs)
    atom = [(r["aw"], r.get("ah", 0), r.get("ab", 0), r.get("va", VA_BASELINE)) if isinstance(r.get("aw"), int) else None for r in runs]
    del ATOMS_AT[:]
    # the inline element round a run's words with a box of its own to show (view.rs Dx)
    dxs = [dx_of(cx, r["dx"], base) if isinstance(r.get("dx"), dict) else None for r in runs]
    for r in runs:
        fonts.append(node_font_from(cx, r, base))
        dflt = t["accent"] if (isinstance(r.get("go"), str) and readable(t["accent"], cx.bg)) else base_col
        rc = st_color(r, "fg")
        cols.append(rc if (rc is not None and readable(rc, cx.bg)) else dflt)
    # letter-spacing (64ths of a px) and line height (px; 0: the font's own) of each run
    lss = [st_int(r, "ls") or 0 for r in runs]
    # how solid a run's colour is (view.rs alphas): wholly see-through, its words are not drawn
    alphas = [max(0, min(255, st_int(r, "fa"))) if st_int(r, "fa") is not None else 255 for r in runs]
    clear = [a_ == 0 for a_ in alphas]
    # the white space a run keeps: pre-wrap (3) lets a line break after its spaces (view.rs)
    wss = [r.get("ws") if isinstance(r.get("ws"), int) else 0 for r in runs]
    lhs = [st_int(r, "lh") or 0 for r in runs]
    # the same in 64ths of a px: a page's own, as a browser keeps it (view.rs)
    lq = [max(0, st_int(r, "lq") if st_int(r, "lq") is not None else lhs[i] * 64) for i, r in enumerate(runs)]

    # widths in 64ths of a px: exact, so a line's pieces add up to what its text was measured at
    def tw(s_, ri_):
        if atom[ri_] is not None:
            return atom[ri_][0] * 64
        return text_w64(s_, fonts[ri_], lss[ri_])
    w64 = w * 64
    # words, each with its run and the run of the space before it (the space is the run's it
    # was written in: its font, its lines)
    items, joins, pending = [], [], None
    for ri, r in enumerate(runs):
        if atom[ri] is not None:
            items.append((OBJ, ri, pending))
            joins.append(False)
            pending = None
            continue
        if (st_int(r, "sr") or 0) > 0:
            # an empty inline element: a piece with no width of its own whose face and line
            # height stand in its line, after the space before it (view.rs)
            items.append(("", ri, pending))
            joins.append(False)
            pending = None
            continue
        word = ""
        join_next = False
        chars = r.get("x") if isinstance(r.get("x"), str) else ""
        for ci, ch in enumerate(chars):
            if ch == " ":
                if word:
                    items.append((word, ri, pending))
                    joins.append(join_next)
                    word = ""
                join_next = False
                pending = ri
            else:
                word += ch
                # pre-wrap: a line may break after the spaces it keeps (they stay on the line before)
                kept_break = wss[ri] == 3 and ch == "\xa0" and ci + 1 < len(chars) and chars[ci + 1] != "\xa0"
                if breaks_after(chars, ci) or kept_break:
                    # a line may break after a hyphen between letters or digits, as a browser's
                    # does (well-known, 2026-11-02); no space goes back when it does not
                    items.append((word, ri, pending))
                    joins.append(join_next)
                    join_next = True
                    word = ""
                    pending = None
        if word:
            items.append((word, ri, pending))
            joins.append(join_next)
            pending = None
    # an element's edges go with its first and last words (64ths of a px: before, after)
    first_i, last_i = {}, {}
    for i, (_w, ri, _sp) in enumerate(items):
        if dxs[ri] is not None:
            first_i.setdefault(dxs[ri]["id"], i)
            last_i[dxs[ri]["id"]] = i
    edges = []
    for i, (_w, ri, _sp) in enumerate(items):
        d = dxs[ri]
        if d is None:
            edges.append((0, 0))
        else:
            edges.append((d["pre"] * 64 if first_i.get(d["id"]) == i else 0, d["post"] * 64 if last_i.get(d["id"]) == i else 0))
    lines, cur, cur_w = [], [], 0
    # a page's text keeps a word too long for its line whole (it runs past the end) unless the
    # page lets it be cut; the engine's own screens cut it where it fits
    keep_words = isinstance(n.get("st"), dict) and n["st"].get("kw") == 1
    for ii, (word, ri, sp) in enumerate(items):
        pre, post = edges[ii]
        ww = pre + tw(word, ri) + post
        sw = tw(" ", sp) if (sp is not None and cur) else 0
        # the rest of a word after its hyphen, on the line of the piece before it: kerned to it
        jk = 0
        if cur and joins[ii] and sw == 0 and pre == 0 and cur[-1][1] == ri and cur[-1][3] == 0:
            jk = join_kern(cur[-1][0], word, fonts[ri])
        if cur and cur_w + sw + ww + jk <= w64:
            if sw > 0:
                cur.append((" ", sp, 0, 0))
                cur_w += sw
            cur.append((word, ri, pre + jk, post))
            cur_w += ww + jk
            continue
        if cur:
            lines.append(cur)
            cur = []
        if ww <= w64 or len(word) <= 1 or keep_words or pre > 0 or post > 0:
            cur.append((word, ri, pre, post))
            cur_w = ww
            continue
        chars = list(word)
        while chars:
            cut = 1
            while cut < len(chars) and tw("".join(chars[:cut + 1]), ri) <= w64:
                cut += 1
            piece = "".join(chars[:cut])
            chars = chars[cut:]
            cur_w = tw(piece, ri)
            cur.append((piece, ri, 0, 0))
            if chars:
                lines.append(cur)
                cur = []
                cur_w = 0
    if cur or not lines:
        lines.append(cur)
    sst = n.get("st") if isinstance(n.get("st"), dict) else {}
    ta = sst.get("ta")

    # in 64ths of a px: each line's top, baseline and bottom rounded where they fall (view.rs)
    def text_tb(ri):
        fo = fonts[ri]
        if lq[ri] > 0:
            return lead64(lq[ri], fo.asc, fo.desc)
        a = fo.asc * 64
        return a, fo.line_h * 64 - a
    # a line with boxes in it stands on the block's own text (its face and line height, slq)
    slq = st_int(n, "slq")
    if slq is None:
        slq = (st_int(n, "slh") or 0) * 64
    slq = max(0, slq)
    if slq > 0:
        strut = lead64(slq, base.asc, base.desc)
    else:
        strut = (base.asc * 64, base.line_h * 64 - base.asc * 64)

    # a box's reach above and below the baseline where its vertical-align puts it (64ths of a px)
    def atom_tb(ah, ab, va):
        if va == VA_MIDDLE:
            t_ = ((ah + (base.size // 2) * 64 + 64) // 128) * 64
            return t_, ah - t_
        if va == VA_TEXT_TOP:
            return base.asc * 64, ah - base.asc * 64
        if va == VA_TEXT_BOTTOM:
            return ah - base.desc * 64, base.desc * 64
        return ab, ah - ab
    # a page's block (its node carries the block's face, "fz"): every line stands on the strut
    page = st_int(n, "fz") is not None
    h64 = 0
    for li, line in enumerate(lines):
        if any(atom[ri] is not None for _s, ri, _a, _b in line):
            top, bot = strut
            for _s, ri, _a, _b in line:
                a = atom[ri]
                if a is not None:
                    if a[3] in (VA_TOP, VA_BOTTOM):
                        continue
                    t_, b_ = atom_tb(a[1], a[2], a[3])
                else:
                    t_, b_ = text_tb(ri)
                top, bot = max(top, t_), max(bot, b_)
            # a box set to the line's top hangs from it, one set to its bottom stands on it
            for _s, ri, _a, _b in line:
                a = atom[ri]
                if a is not None and a[3] == VA_TOP and a[1] > top + bot:
                    bot = a[1] - top
                elif a is not None and a[3] == VA_BOTTOM and a[1] > top + bot:
                    top = a[1] - bot
            lh64, la64 = top + bot, top
        elif page or any(lq[ri] > 0 for _s, ri, _a, _b in line):
            # a line height the page gives: each run's text centred in it (half the leading above,
            # half below), the line as tall as what its runs reach above and below the baseline;
            # a page's line never less than its block's strut (view.rs)
            top, bot = strut if page else (0, 0)
            for _s, ri, _a, _b in line:
                t_, b_ = text_tb(ri)
                top, bot = max(top, t_), max(bot, b_)
            lh64, la64 = top + bot, top
        else:
            lh64 = max([fonts[ri].line_h for _s, ri, _a, _b in line], default=base.line_h) * 64
            la64 = max([fonts[ri].asc for _s, ri, _a, _b in line], default=base.asc) * 64
        # the line's top, its height and its baseline below its top, in whole pixels
        h = round64(r0 + h64)
        lh = round64(r0 + h64 + lh64) - h
        la = round64(r0 + h64 + la64) - h
        if li == 0:
            FIRST_LA[0] = la
            FIRST_B64[0] = r0 + h64 + la64
        LAST_LA[0] = h + la
        LAST_B64[0] = r0 + h64 + la64
        lw = ceil64(sum(a_ + tw(s, ri) + b_ for s, ri, a_, b_ in line))
        x0 = x + max(0, w - lw) // 2 if ta == "center" else (x + max(0, w - lw) if ta == "right" else x)
        # each piece at its exact place rounded to the pixel: (its element's edge before it, its
        # text's start, its text's end, its edge after it) (view.rs)
        pen64 = x0 * 64
        at = []
        for s, ri, pre, post in line:
            o0 = round64(pen64)
            pen64 += pre
            tx = round64(pen64)
            pen64 += tw(s, ri)
            te = round64(pen64)
            pen64 += post
            at.append((o0, tx, te, round64(pen64)))
        if cx.draw:
            # the inline elements' own boxes behind the words, each one's part of this line
            k = 0
            while k < len(line):
                d = dxs[line[k][1]]
                if d is None:
                    k += 1
                    continue
                e = k
                while e + 1 < len(line) and dxs[line[e + 1][1]] is not None and dxs[line[e + 1][1]]["id"] == d["id"]:
                    e += 1
                left = at[k][0] + d["ml"] if line[k][2] > 0 else at[k][1]
                right = at[e][3] - d["mr"] if line[e][3] > 0 else at[e][2]
                base_y = sy + h + la
                top_ = base_y - d["f"].asc - d["pt"] - d["bw"][0]
                bot_ = base_y + d["f"].desc + d["pb"] + d["bw"][2]
                dx_paint(cv, d, left, top_, right - left, bot_ - top_)
                k = e + 1
        open_ = None
        px = x0
        for k, (s, ri, _pre, _post) in enumerate(line):
            fo = fonts[ri]
            px = at[k][1]
            pw = at[k][2] - at[k][1]
            a = atom[ri]
            if a is not None:
                # a box: where the line puts it (its exact top rounded to the pixel), for the
                # caller to lay out
                top64 = 0 if a[3] == VA_TOP else (lh64 - a[1] if a[3] == VA_BOTTOM else la64 - atom_tb(a[1], a[2], a[3])[0])
                e_ = r0 + h64 + top64
                t_ = round64(e_)
                ATOMS_AT.append((max(0, runs[ri].get("ai", 0)), px, y + t_, e_ - t_ * 64))
                if open_ is not None:
                    cx.hit(open_[0], y + h, px - open_[0], lh, {"k": "go", "path": runs[open_[1]]["go"]})
                    open_ = None
                px += pw
                continue
            if cx.draw:
                # its shadows or glows (text-shadow) under it, the first on top: at the first of
                # the run's pieces on this line, for them all (view.rs)
                first = k == 0 or line[k - 1][1] != ri
                pieces = []
                if first and runs[ri].get("tsh"):
                    j = k
                    while j < len(line) and line[j][1] == ri:
                        pieces.append((line[j][0], at[j][1]))
                        j += 1
                for tv in (reversed(runs[ri].get("tsh") or []) if first else []):
                    def num(k_):
                        return tv[k_] if len(tv) > k_ and isinstance(tv[k_], int) and not isinstance(tv[k_], bool) else 0
                    hx = tv[3] if len(tv) > 3 and isinstance(tv[3], str) and len(tv[3]) == 7 else None
                    try:
                        tc = int(hx[1:], 16) if hx else cols[ri]
                    except ValueError:
                        tc = cols[ri]
                    cv.glow(pieces, sy + h + (la - fo.asc), fo, lss[ri], num(0), num(1), num(2), tc, max(0, min(255, num(4))))
                # a see-through colour ("fa" 0) draws nothing: only its shadows and lines of
                # their own colour show
                if not clear[ri]:
                    cv.text(s, px, sy + h + (la - fo.asc), fo, cols[ri], lss[ri], alphas[ri])
                td = st_int(runs[ri], "td") or 0
                if td:
                    # the lines in their own colour, else the words' (as solid as they are)
                    dc = st_color(runs[ri], "dc")
                    if dc is not None and readable(dc, cx.bg):
                        deco_lines(cv, td, px, pw, sy + h + la, fo.asc, fo.size, dc, 255)
                    elif not clear[ri]:
                        deco_lines(cv, td, px, pw, sy + h + la, fo.asc, fo.size, cols[ri], alphas[ri])
            linked = isinstance(runs[ri].get("go"), str)
            if open_ is not None and open_[1] == ri:
                pass
            elif open_ is not None:
                cx.hit(open_[0], y + h, px - open_[0], lh, {"k": "go", "path": runs[open_[1]]["go"]})
                open_ = (px, ri) if linked else None
            elif linked:
                open_ = (px, ri)
            px += pw
        if open_ is not None:
            cx.hit(open_[0], y + h, px - open_[0], lh, {"k": "go", "path": runs[open_[1]]["go"]})
        h64 += lh64
    RICH_H64[0] = h64
    return round64(r0 + h64)


def dx_of(cx, d, base):
    """An inline element's own box as a run carries it (view.rs Dx::of)."""
    wrap = {"st": d}
    bw = [max(0, z) if isinstance(z, int) else 0 for z in (d.get("bw") or [])] + [0, 0, 0, 0]
    return {"id": d.get("id", 0), "pre": max(0, d.get("pre", 0)), "post": max(0, d.get("post", 0)),
            "ml": d.get("ml", 0), "mr": d.get("mr", 0), "bg": st_color(wrap, "bg"), "bd": st_color(wrap, "bd"),
            "bw": bw[:4], "r": max(0, d.get("r", 0)), "pt": d.get("pt", 0), "pb": d.get("pb", 0),
            "f": node_font_from(cx, wrap, base)}


def dx_paint(cv, d, x, y, w, h):
    """Its background and border over x, y, w, h (view.rs Dx::paint)."""
    if w <= 0 or h <= 0:
        return
    r = max(0, min(d["r"], w // 2, h // 2))
    bw = d["bw"]
    edged = any(z > 0 for z in bw)
    if d["bd"] is not None and d["bg"] is not None and edged:
        cv.round_rect(x, y, w, h, r, d["bd"])
        iw, ih = w - bw[1] - bw[3], h - bw[0] - bw[2]
        if iw > 0 and ih > 0:
            cv.round_rect(x + bw[3], y + bw[0], iw, ih, max(0, r - max(bw[0], bw[3])), d["bg"])
    elif d["bd"] is not None and edged:
        cv.fill(x, y, w, bw[0], d["bd"])
        cv.fill(x, y + h - bw[2], w, bw[2], d["bd"])
        cv.fill(x, y, bw[3], h, d["bd"])
        cv.fill(x + w - bw[1], y, bw[1], h, d["bd"])
    elif d["bg"] is not None:
        cv.round_rect(x, y, w, h, r, d["bg"])


def deco_lines(cv, td, x, w, base, asc, size, c, a=255):
    """view.rs deco_lines: underline (1) just under the baseline, line-through (2) a third of the
    ascent up, overline (4) at the top of the ascent, about a twentieth of the size thick; as
    solid as a of 255."""
    t = max(1, (size + 12) // 24)

    def bar(y_):
        if a >= 255:
            cv.fill(x, y_, w, t, c)
        else:
            cv.fill_a(x, y_, w, t, c, a)
    if td & 1:
        bar(base + max(1, (size + 8) // 16))
    if td & 2:
        bar(base - (asc + 1) // 3 - t // 2)
    if td & 4:
        bar(base - asc)


def node_font_from(cx, r, base):
    """node_font for a run over an already resolved base style (view.rs node_font(run, base))."""
    fs, fw, ff, it = st_int(r, "fs"), st_int(r, "fw"), st_int(r, "ff"), st_int(r, "it")
    fz = st_int(r, "fz")
    if fs is None and fz is None and fw is None and ff is None and it is None:
        return base
    if fz is not None:
        # a page's run gives its whole face: what it leaves out is the plain face (view.rs)
        return fr_style(cx.f, kind_for((fw if fw is not None else 400) >= 600, max(0, min(2, ff or 0)), bool(it)), fz)
    size = max(9, min(MAX_TEXT_PX, fs)) if fs is not None else base.size
    base_kind = base.kind
    if ff is not None or it is not None:
        kind = kind_for((fw if fw is not None else 400) >= 600, max(0, min(2, ff or 0)), bool(it))
    elif (fw if fw is not None else 400) >= 600:
        kind = 1
    elif base_kind == 2:
        kind = 2
    elif fw is not None:
        kind = 0
    else:
        kind = base_kind
    if fs is None and getattr(base, "frac", False):
        return fr_style(cx.f, kind, base.size64)
    return px_style(cx.f, kind, size)


def st_pad(n):
    p = st_int(n, "pd")
    return max(4, min(40, p)) if p is not None else dp_card_pad()


def st_radius(n):
    r = st_int(n, "r")
    return max(0, min(48, r)) if r is not None else dp_radius()


MAX_IMAGE_H = 480


class Images(object):
    """The app's PNG images, read from a folder by file name (client/src/images.rs in folder mode)."""

    def __init__(self, folder):
        self.folder, self.imgs, self.scaled = folder, {}, {}

    def size(self, src):
        if src not in self.imgs:
            name = src.split("?")[0].rsplit("/", 1)[-1]
            img = None
            if name and ".." not in name and self.folder:
                p = os.path.join(self.folder, name)
                if os.path.isfile(p) and os.path.getsize(p) <= 4 * 1024 * 1024:
                    data = open(p, "rb").read()
                    try:
                        img = JM.decode(data) if data[:2] == b"\xff\xd8" else PM.decode(data)
                    except (PM.PngError, JM.JpegError):
                        img = None
            self.imgs[src] = img
        img = self.imgs[src]
        return (img[0], img[1]) if img else None

    def failed(self, src):
        return src in self.imgs and self.imgs[src] is None

    def draw(self, cv, src, x, y, dw, dh):
        key = (src, dw, dh)
        if key not in self.scaled:
            img = self.imgs.get(src)
            if not img:
                return
            self.scaled[key] = EM.box_scale(img[2], img[0], img[1], dw, dh)
        px = self.scaled[key]
        for row in range(dh):
            for col in range(dw):
                i = (row * dw + col) * 4
                if px[i + 3]:
                    cv.blend_pm(x + col, y + row, px[i], px[i + 1], px[i + 2], px[i + 3])


def fit_image(sw, sh, aw, ah, w):
    if aw and ah and aw > 0 and ah > 0:
        dw, dh = aw, ah
    elif aw and aw > 0:
        dw, dh = aw, (aw * sh + sw // 2) // sw
    else:
        dw, dh = sw, sh
    if dw > w:
        dh = (dh * w + dw // 2) // dw
        dw = w
    if dh > MAX_IMAGE_H:
        dw = (dw * MAX_IMAGE_H + dh // 2) // dh
        dh = MAX_IMAGE_H
    return max(dw, 1), max(dh, 1)


IMAGES = Images(os.environ.get("HOM3_IMAGES", os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "fixtures", "images")))


def load_themes(path):
    src = open(path, encoding="utf-8").read()
    out = []
    for m in re.finditer(r'Theme \{ name: "(\w+)", bg: 0x([0-9A-Fa-f_]+), panel: 0x([0-9A-Fa-f_]+), text: 0x([0-9A-Fa-f_]+), '
                         r'dim: 0x([0-9A-Fa-f_]+), accent: 0x([0-9A-Fa-f_]+), warn: 0x([0-9A-Fa-f_]+) \}', src):
        vals = [int(v.replace("_", ""), 16) for v in m.groups()[1:]]
        out.append({"name": m.group(1), "bg": vals[0], "panel": vals[1], "text": vals[2], "dim": vals[3],
                    "accent": vals[4], "warn": vals[5]})
    if len(out) != 5:
        raise SystemExit("ui.rs: expected 5 themes, found %d" % len(out))
    return out


def theme_index(themes, name, default):
    if not isinstance(name, str):
        return default
    n = name.strip().lower()
    for i, t in enumerate(themes):
        if t["name"].lower() == n:
            return i
    return default


# ------------------------------------------------------------------ canvas
def mix(a, b, t):
    """Blend colour b over a with weight t (0..255)."""
    def ch(sh):
        return (((b >> sh) & 0xFF) * t + ((a >> sh) & 0xFF) * (255 - t)) // 255
    return (ch(16) << 16) | (ch(8) << 8) | ch(0)


def dither(x, y):
    """gfx.rs dither: Skia's 8 by 8 ordered dither of a gradient at x, y."""
    xx = x & 0xFFFFFFFF
    yy = (y & 0xFFFFFFFF) ^ xx
    m = ((yy & 1) << 5) | ((xx & 1) << 4) | ((yy & 2) << 2) | ((xx & 2) << 1) | ((yy & 4) >> 1) | ((xx & 4) >> 2)
    return (m * 2.0 - 63.0) / 128.0


class Canvas(object):
    def __init__(self, bg):
        self.px = [bg] * (W * H)
        self.clip = (0, 0, W, H)

    def set_clip(self, x0, y0, x1, y1):
        self.clip = (max(0, x0), max(0, y0), min(W, x1), min(H, y1))

    def fill(self, x, y, w, h, c):
        cx0, cy0, cx1, cy1 = self.clip
        x0, y0, x1, y1 = max(x, cx0), max(y, cy0), min(x + w, cx1), min(y + h, cy1)
        if x1 <= x0 or y1 <= y0:
            return
        row = [c] * (x1 - x0)
        for yy in range(y0, y1):
            self.px[yy * W + x0:yy * W + x1] = row

    def blend(self, x, y, c, a):
        cx0, cy0, cx1, cy1 = self.clip
        if a <= 0 or x < cx0 or y < cy0 or x >= cx1 or y >= cy1:
            return
        i = y * W + x
        if a >= 255:
            self.px[i] = c
        else:
            self.px[i] = mix(self.px[i], c, a)

    def fill_a(self, x, y, w, h, c, a):
        """A see-through fill: the colour mixed into what is already there (a of 255)."""
        if a <= 0:
            return
        if a >= 255:
            self.fill(x, y, w, h, c)
            return
        cx0, cy0, cx1, cy1 = self.clip
        x0, y0, x1, y1 = max(x, cx0), max(y, cy0), min(x + w, cx1), min(y + h, cy1)
        for yy in range(y0, y1):
            i = yy * W
            for xx in range(x0, x1):
                self.px[i + xx] = mix(self.px[i + xx], c, a)

    def round_rect(self, x, y, w, h, r, c):
        if w <= 0 or h <= 0:
            return
        r = min(r, w // 2, h // 2)
        if r <= 0:
            self.fill(x, y, w, h, c)
            return
        self.fill(x, y + r, w, h - 2 * r, c)
        self.fill(x + r, y, w - 2 * r, r, c)
        self.fill(x + r, y + h - r, w - 2 * r, r, c)
        rr = (8 * r) * (8 * r)
        for py in range(r):
            for px in range(r):
                n = 0
                for sy in range(4):
                    for sx in range(4):
                        dx = 8 * r - (8 * px + 2 * sx + 1)
                        dy = 8 * r - (8 * py + 2 * sy + 1)
                        if dx * dx + dy * dy <= rr:
                            n += 1
                if n == 0:
                    continue
                a = n * 255 // 16
                self.blend(x + px, y + py, c, a)
                self.blend(x + w - 1 - px, y + py, c, a)
                self.blend(x + px, y + h - 1 - py, c, a)
                self.blend(x + w - 1 - px, y + h - 1 - py, c, a)

    def round_rect_a(self, x, y, w, h, r, c, a):
        """A see-through rounded box (gfx.rs round_rect_a)."""
        if w <= 0 or h <= 0 or a <= 0:
            return
        r = max(0, min(r, w // 2, h // 2))
        if r <= 0:
            self.fill_a(x, y, w, h, c, a)
            return
        self.fill_a(x, y + r, w, h - 2 * r, c, a)
        self.fill_a(x + r, y, w - 2 * r, r, c, a)
        self.fill_a(x + r, y + h - r, w - 2 * r, r, c, a)
        rr = (8 * r) * (8 * r)
        for py in range(r):
            for px in range(r):
                n = 0
                for sy in range(4):
                    for sx in range(4):
                        dx = 8 * r - (8 * px + 2 * sx + 1)
                        dy = 8 * r - (8 * py + 2 * sy + 1)
                        if dx * dx + dy * dy <= rr:
                            n += 1
                if n == 0:
                    continue
                aa = a * n // 16
                self.blend(x + px, y + py, c, aa)
                self.blend(x + w - 1 - px, y + py, c, aa)
                self.blend(x + px, y + h - 1 - py, c, aa)
                self.blend(x + w - 1 - px, y + h - 1 - py, c, aa)

    def ring_a(self, x, y, w, h, r, inner, c, a):
        """gfx.rs ring_a: a see-through frame, the ring between a rounded box and the rounded box
        inside it, both edges antialiased as round_rect's corners are."""
        if w <= 0 or h <= 0 or a <= 0:
            return
        r = max(0, min(r, w // 2, h // 2))
        ix, iy, iw, ih, ir = inner
        hole = iw > 0 and ih > 0
        ir = max(0, min(ir, iw // 2, ih // 2)) if hole else 0
        cx0, cy0, cx1, cy1 = self.clip
        for py in range(max(y, cy0), min(y + h, cy1)):
            through = hole and iy + ir <= py < iy + ih - ir
            px = max(x, cx0)
            x1 = min(x + w, cx1)
            while px < x1:
                if through and ix <= px < ix + iw:
                    px = ix + iw
                    continue
                n = max(0, rr_cov(x, y, w, h, r, px, py) - (rr_cov(ix, iy, iw, ih, ir, px, py) if hole else 0))
                if n > 0:
                    self.blend(px, py, c, a * n // 16)
                px += 1

    def gradient(self, x, y, w, h, r, g):
        """gfx.rs gradient: a gradient over a box (corners rounded by r), mixed into what is under
        it pixel by pixel."""
        if w <= 0 or h <= 0 or len(g["stops"]) < 2:
            return
        rr = float(max(0, min(r, w // 2, h // 2)))
        hx, hy = w / 2.0, h / 2.0
        cx0, cy0, cx1, cy1 = self.clip
        x0, y0, x1, y1 = max(x, cx0), max(y, cy0), min(x + w, cx1), min(y + h, cy1)
        px_ = self.px
        radial, sn, cs, ln = g["radial"], g["sin"], g["cos"], g["len"]
        gcx, gcy, grx, gry = g["cx"], g["cy"], g["rx"], g["ry"]
        for yy in range(y0, y1):
            py = (yy - y) + 0.5
            bdy = abs(py - hy) - (hy - rr)
            row = yy * W
            for xx in range(x0, x1):
                pxc = (xx - x) + 0.5
                cov = 1.0
                if rr > 0.0:
                    bdx = abs(pxc - hx) - (hx - rr)
                    if bdx > 0.0 and bdy > 0.0:
                        cov = min(1.0, max(0.0, 0.5 - (math.sqrt(bdx * bdx + bdy * bdy) - rr)))
                if cov <= 0.0:
                    continue
                if radial:
                    dx = (pxc - gcx) / grx
                    dy = (py - gcy) / gry
                    t = math.sqrt(dx * dx + dy * dy)
                else:
                    t = ((pxc - hx) * sn - (py - hy) * cs) / ln + 0.5
                c = grad_at(g, t)
                a = c[3]
                if a <= 0.0:
                    continue
                # dithered as a browser dithers every gradient, over what is under it (gfx.rs)
                d = dither(xx - x, yy - y)
                under = px_[row + xx]
                out = 0
                for k, sh in ((0, 16), (1, 8), (2, 0)):
                    u = (under >> sh) & 255
                    s_ = min(max(c[k] + d, 0.0), a * 255.0)
                    out |= max(0, min(255, int(math.floor(u + (s_ - u * a) * cov + 0.5)))) << sh
                px_[row + xx] = out

    def gradient_tiles(self, x, y, w, h, r, g, tile, rep):
        """gfx.rs gradient_tiles: a gradient in tiles over a box (corners rounded by r), each pixel
        coloured by where its centre falls in its tile."""
        ox, oy, tw, th = tile
        if w <= 0 or h <= 0 or len(g["stops"]) < 2 or not (tw > 0.0 and th > 0.0):
            return
        rr = float(max(0, min(r, w // 2, h // 2)))
        hx, hy = w / 2.0, h / 2.0
        cx0, cy0, cx1, cy1 = self.clip
        x0, y0, x1, y1 = max(x, cx0), max(y, cy0), min(x + w, cx1), min(y + h, cy1)
        px_ = self.px
        radial, sn, cs, ln = g["radial"], g["sin"], g["cos"], g["len"]
        gcx, gcy, grx, gry = g["cx"], g["cy"], g["rx"], g["ry"]
        thx, thy = tw / 2.0, th / 2.0

        def inside(f, size, step):
            if step is None:
                return f if 0.0 <= f < size else None
            p_, n_ = step
            k = math.floor(f / p_)
            if n_ is not None and (k < 0 or k >= n_):
                return None
            u_ = f - k * p_
            return u_ if u_ < size else None
        for yy in range(y0, y1):
            py = (yy - y) + 0.5
            vv = inside(yy + 0.5 - oy, th, rep[1])
            if vv is None:
                continue
            bdy = abs(py - hy) - (hy - rr)
            row = yy * W
            for xx in range(x0, x1):
                uu = inside(xx + 0.5 - ox, tw, rep[0])
                if uu is None:
                    continue
                pxc = (xx - x) + 0.5
                cov = 1.0
                if rr > 0.0:
                    bdx = abs(pxc - hx) - (hx - rr)
                    if bdx > 0.0 and bdy > 0.0:
                        cov = min(1.0, max(0.0, 0.5 - (math.sqrt(bdx * bdx + bdy * bdy) - rr)))
                if cov <= 0.0:
                    continue
                if radial:
                    dx = (uu - gcx) / grx
                    dy = (vv - gcy) / gry
                    t = math.sqrt(dx * dx + dy * dy)
                else:
                    t = ((uu - thx) * sn - (vv - thy) * cs) / ln + 0.5
                c = grad_at(g, t)
                a = c[3]
                if a <= 0.0:
                    continue
                d = dither(xx - x, yy - y)
                under = px_[row + xx]
                out = 0
                for k, sh in ((0, 16), (1, 8), (2, 0)):
                    u = (under >> sh) & 255
                    s_ = min(max(c[k] + d, 0.0), a * 255.0)
                    out |= max(0, min(255, int(math.floor(u + (s_ - u * a) * cov + 0.5)))) << sh
                px_[row + xx] = out

    def gradient_bitmap(self, x, y, w, h, r, g, tile, rep):
        """gfx.rs gradient_bitmap: a gradient layer that repeats, drawn as Chrome draws one: the
        tile painted once into a picture of whole pixels (its size, in 64ths of a pixel, rounded
        up), colours taken at the picture's pixel centres and kept to 8 bits, then laid over the
        painting area at the tile's exact place and size, each pixel mixed from the four picture
        pixels about its centre (bilinear, wrapping round the tile)."""
        ox, oy, tw, th = tile
        if w <= 0 or h <= 0 or len(g["stops"]) < 2 or not (tw > 0.0 and th > 0.0):
            return

        def lu(v):
            return math.floor(v * 64.0 + 1e-6) / 64.0
        tw, th = lu(tw), lu(th)
        pw = lu(rep[0][0]) if rep[0] is not None else tw
        ph = lu(rep[1][0]) if rep[1] is not None else th
        if not (tw > 0.0 and th > 0.0 and pw > 0.0 and ph > 0.0):
            return
        bw, bh = int(math.ceil(pw - 1e-9)), int(math.ceil(ph - 1e-9))
        if bw <= 0 or bh <= 0 or bw * bh > 4194304:
            return
        kx, ky = bw / pw, bh / ph
        radial, sn, cs, ln = g["radial"], g["sin"], g["cos"], g["len"]
        gcx, gcy, grx, gry = g["cx"], g["cy"], g["rx"], g["ry"]
        thx, thy = tw / 2.0, th / 2.0
        zero = (0.0, 0.0, 0.0, 0.0)
        tex = [zero] * (bw * bh)
        for j in range(bh):
            v_ = (j + 0.5) / ky
            if v_ >= th:
                continue
            for i in range(bw):
                u_ = (i + 0.5) / kx
                if u_ >= tw:
                    continue
                if radial:
                    dx = (u_ - gcx) / grx
                    dy = (v_ - gcy) / gry
                    t = math.sqrt(dx * dx + dy * dy)
                else:
                    t = ((u_ - thx) * sn - (v_ - thy) * cs) / ln + 0.5
                c = grad_at(g, t)
                a = c[3]
                if a <= 0.0:
                    continue
                d = dither(i, j)
                a8 = min(255.0, max(0.0, math.floor(a * 255.0 + 0.5)))
                tex[j * bw + i] = tuple(min(math.floor(min(max(c[k] + d, 0.0), a * 255.0) + 0.5), a8) for k in range(3)) + (a8,)
        rr = float(max(0, min(r, w // 2, h // 2)))
        hx, hy = w / 2.0, h / 2.0
        cx0, cy0, cx1, cy1 = self.clip
        x0, y0, x1, y1 = max(x, cx0), max(y, cy0), min(x + w, cx1), min(y + h, cy1)

        def one(o, size, lo):
            o2 = math.floor(o + 0.5) if o > lo else o
            return o2, int(math.floor(o + 0.5)), int(math.floor(o + size + 0.5))
        sx, sy = ox, oy
        if rep[0] is None:
            sx, a_, e_ = one(ox, tw, x)
            x0, x1 = max(x0, a_), min(x1, e_)
        if rep[1] is None:
            sy, a_, e_ = one(oy, th, y)
            y0, y1 = max(y0, a_), min(y1, e_)
        if x0 >= x1 or y0 >= y1:
            return

        def at(f, period, cnt, k, n):
            t = math.floor(f / period)
            if cnt is not None and (t < 0 or t >= cnt):
                return None
            s_ = (f - t * period) * k - 0.5
            i0 = math.floor(s_)
            return (int(i0) % n, (int(i0) + 1) % n, s_ - i0)
        cnt_x = rep[0][1] if rep[0] is not None else None
        cnt_y = rep[1][1] if rep[1] is not None else None
        cols = [at(xx + 0.5 - sx, pw, cnt_x, kx, bw) for xx in range(x0, x1)]
        px_ = self.px
        for yy in range(y0, y1):
            rw = at(yy + 0.5 - sy, ph, cnt_y, ky, bh)
            if rw is None:
                continue
            ja, jb, fy = rw
            pyc = (yy - y) + 0.5
            bdy = abs(pyc - hy) - (hy - rr)
            ra, rb = ja * bw, jb * bw
            row = yy * W
            for xx in range(x0, x1):
                cl = cols[xx - x0]
                if cl is None:
                    continue
                ia, ib, fx = cl
                pxc = (xx - x) + 0.5
                cov = 1.0
                if rr > 0.0:
                    bdx = abs(pxc - hx) - (hx - rr)
                    if bdx > 0.0 and bdy > 0.0:
                        cov = min(1.0, max(0.0, 0.5 - (math.sqrt(bdx * bdx + bdy * bdy) - rr)))
                if cov <= 0.0:
                    continue
                t00, t10, t01, t11 = tex[ra + ia], tex[ra + ib], tex[rb + ia], tex[rb + ib]
                c = []
                for k in range(4):
                    top = t00[k] + (t10[k] - t00[k]) * fx
                    bot = t01[k] + (t11[k] - t01[k]) * fx
                    c.append(top + (bot - top) * fy)
                a = c[3] / 255.0
                if a <= 0.0:
                    continue
                under = px_[row + xx]
                out = 0
                for k, sh in ((0, 16), (1, 8), (2, 0)):
                    u = (under >> sh) & 255
                    out |= max(0, min(255, int(math.floor(u + (c[k] - u * a) * cov + 0.5)))) << sh
                px_[row + xx] = out

    def shadow(self, x, y, w, h, r, c, a, blur, under):
        """A box's shadow, its edge faded smoothly over blur px each side, each pixel by how far
        its centre is from the edge; the inside of the box under it (put back afterwards) not
        drawn (gfx.rs shadow)."""
        if a <= 0 or w <= 0 or h <= 0:
            return
        if blur <= 0:
            self.round_rect_a(x, y, w, h, r, c, a)
            return
        a = float(min(a, 255))
        r = float(max(0, min(r, w // 2, h // 2)))
        hx, hy = w / 2.0, h / 2.0
        mx, my = x + hx, y + hy
        b = float(blur)
        ux, uy, uw, uh, ur = under
        ur = max(0, min(ur, uw // 2, uh // 2))
        cx0, cy0, cx1, cy1 = self.clip
        x0, y0, x1, y1 = max(x - blur, cx0), max(y - blur, cy0), min(x + w + blur, cx1), min(y + h + blur, cy1)
        px = self.px
        for yy in range(y0, y1):
            dy = abs((yy + 0.5) - my) - (hy - r)
            if uy <= yy < uy + uh:
                s0, s1 = (ux + ur, ux + uw - ur) if (yy < uy + ur or yy >= uy + uh - ur) else (ux, ux + uw)
            else:
                s0, s1 = x1, x1
            row = yy * W
            for xx in list(range(x0, min(x1, s0))) + list(range(max(x0, s1), x1)):
                dx = abs((xx + 0.5) - mx) - (hx - r)
                out = math.sqrt(dx * dx + dy * dy) if (dx > 0.0 and dy > 0.0) else max(dx, dy, 0.0)
                d = out + min(max(dx, dy), 0.0) - r
                t = min(1.0, max(0.0, (d + b) / (2.0 * b)))
                al = int(a * (1.0 - t * t * (3.0 - 2.0 * t)) + 0.5)
                if al == 0:
                    continue
                px[row + xx] = mix(px[row + xx], c, al)

    def inset_shadow(self, x, y, w, h, r, hole, c, a, blur):
        """A box's inner shadow over its padding box, all but a hole faded at its edge
        (gfx.rs inset_shadow)."""
        if a <= 0 or w <= 0 or h <= 0:
            return
        a = float(min(a, 255))
        r = float(max(0, min(r, w // 2, h // 2)))
        bhx, bhy = w / 2.0, h / 2.0
        bmx, bmy = x + bhx, y + bhy
        hx, hy, hw, hh, hr = hole
        open_ = hw > 0 and hh > 0
        hr = max(0, min(hr, hw // 2, hh // 2))
        ohx, ohy = hw / 2.0, hh / 2.0
        omx, omy = hx + ohx, hy + ohy
        hrf = float(hr)
        b = float(max(0, blur))
        m = max(1, blur)
        cx0, cy0, cx1, cy1 = self.clip
        x0, y0, x1, y1 = max(x, cx0), max(y, cy0), min(x + w, cx1), min(y + h, cy1)
        px = self.px
        for yy in range(y0, y1):
            if open_ and hy + hr + m <= yy < hy + hh - hr - m:
                s0, s1 = hx + hr + m, hx + hw - hr - m
            else:
                s0, s1 = x1, x1
            py = yy + 0.5
            bdy = abs(py - bmy) - (bhy - r)
            ody = abs(py - omy) - (ohy - hrf)
            row = yy * W
            for xx in list(range(x0, min(x1, s0))) + list(range(max(x0, s1), x1)):
                pxc = xx + 0.5
                bdx = abs(pxc - bmx) - (bhx - r)
                bout = math.sqrt(bdx * bdx + bdy * bdy) if (bdx > 0.0 and bdy > 0.0) else max(bdx, bdy, 0.0)
                bd = bout + min(max(bdx, bdy), 0.0) - r
                cov = min(1.0, max(0.0, 0.5 - bd))
                if cov <= 0.0:
                    continue
                if not open_:
                    s = 1.0
                else:
                    odx = abs(pxc - omx) - (ohx - hrf)
                    oout = math.sqrt(odx * odx + ody * ody) if (odx > 0.0 and ody > 0.0) else max(odx, ody, 0.0)
                    d = oout + min(max(odx, ody), 0.0) - hrf
                    if b > 0.0:
                        t = min(1.0, max(0.0, (d + b) / (2.0 * b)))
                        s = t * t * (3.0 - 2.0 * t)
                    else:
                        s = min(1.0, max(0.0, d + 0.5))
                al = int(a * s * cov + 0.5)
                if al == 0:
                    continue
                px[row + xx] = mix(px[row + xx], c, al)

    def region_keep(self, x, y, w, h):
        """What is inside a box, to be put back by inside_back (gfx.rs region_keep)."""
        sh = len(self.px) // W if W > 0 else 0
        out = []
        for yy in range(y, y + h):
            for xx in range(x, x + w):
                out.append(0 if (xx < 0 or yy < 0 or xx >= W or yy >= sh) else self.px[yy * W + xx])
        return out

    def inside_back(self, x, y, w, h, r, keep):
        """What region_keep kept, put back inside the box rounded by r (gfx.rs inside_back)."""
        if w <= 0 or h <= 0 or len(keep) != w * h:
            return
        r = max(0, min(r, w // 2, h // 2))
        rr = (8 * r) * (8 * r)
        cov = [16] * (r * r)
        for py in range(r):
            for px in range(r):
                n = 0
                for sy in range(4):
                    for sx in range(4):
                        dx = 8 * r - (8 * px + 2 * sx + 1)
                        dy = 8 * r - (8 * py + 2 * sy + 1)
                        if dx * dx + dy * dy <= rr:
                            n += 1
                cov[py * r + px] = n
        cx0, cy0, cx1, cy1 = self.clip
        for yy in range(h):
            cy = yy if yy < r else (h - 1 - yy if yy >= h - r else None)
            for xx in range(w):
                gx, gy = x + xx, y + yy
                if gx < cx0 or gy < cy0 or gx >= cx1 or gy >= cy1:
                    continue
                cxp = xx if xx < r else (w - 1 - xx if xx >= w - r else None)
                n = cov[cy * r + cxp] if (cxp is not None and cy is not None) else 16
                if n == 0:
                    continue
                i = gy * W + gx
                k = keep[yy * w + xx]
                self.px[i] = k if n >= 16 else mix(self.px[i], k, n * 255 // 16)

    def dashes(self, x, y, w, h, along_x, dotted, c):
        """A dashed or dotted border side (gfx.rs dashes)."""
        if w <= 0 or h <= 0:
            return
        ln, t = (w, h) if along_x else (h, w)
        t = max(1, t)
        if dotted:
            on, off = t, t
        elif t < 3:
            on, off = 3 * t, 2 * t
        else:
            on, off = 2 * t, t
        p = 0
        while p < ln:
            l_ = min(on, ln - p)
            if along_x:
                self.fill(x + p, y, l_, h, c)
            else:
                self.fill(x, y + p, w, l_, c)
            p += on + off

    def corners_keep(self, x, y, w, h, r):
        """What is at the four corners of a box rounded by r (r by r px each, corner by corner),
        to be handed to corners_back once the box's content is drawn (gfx.rs)."""
        r = min(r, w // 2, h // 2)
        out = []
        if r <= 0:
            return out
        sh = len(self.px) // W if W > 0 else 0

        def at(xx, yy):
            if xx < 0 or yy < 0 or xx >= W or yy >= sh:
                return 0
            return self.px[yy * W + xx]
        for py in range(r):
            for px in range(r):
                out.append(at(x + px, y + py))
                out.append(at(x + w - 1 - px, y + py))
                out.append(at(x + px, y + h - 1 - py))
                out.append(at(x + w - 1 - px, y + h - 1 - py))
        return out

    def corners_back(self, x, y, w, h, r, keep):
        """The content of a box clipped to its round corners: what corners_keep kept is put
        back outside the round and mixed along its edge (gfx.rs)."""
        r = min(r, w // 2, h // 2)
        if r <= 0 or len(keep) != 4 * r * r:
            return
        cx0, cy0, cx1, cy1 = self.clip
        rr = (8 * r) * (8 * r)
        k = 0
        for py in range(r):
            for px in range(r):
                n = 0
                for sy in range(4):
                    for sx in range(4):
                        dx = 8 * r - (8 * px + 2 * sx + 1)
                        dy = 8 * r - (8 * py + 2 * sy + 1)
                        if dx * dx + dy * dy <= rr:
                            n += 1
                if n < 16:
                    a = n * 255 // 16
                    at = ((x + px, y + py), (x + w - 1 - px, y + py), (x + px, y + h - 1 - py), (x + w - 1 - px, y + h - 1 - py))
                    for i, (xx, yy) in enumerate(at):
                        if cx0 <= xx < cx1 and cy0 <= yy < cy1:
                            j = yy * W + xx
                            self.px[j] = mix(keep[k + i], self.px[j], a)
                k += 4

    def round_rect_grad(self, x, y, w, h, r, c1, c2, vertical):
        """client/src/gfx.rs round_rect_grad: two-stop gradient, corners as round_rect."""
        if w <= 0 or h <= 0:
            return
        r = max(0, min(r, w // 2, h // 2))
        n = h if vertical else w
        for py in range(h):
            x0, x1 = (r, w - r) if (py < r or py >= h - r) else (0, w)
            if vertical:
                self.fill(x + x0, y + py, x1 - x0, 1, lerp_c(c1, c2, py, n))
            else:
                for px in range(x0, x1):
                    self.fill(x + px, y + py, 1, 1, lerp_c(c1, c2, px, n))
        if r == 0:
            return
        rr = (8 * r) * (8 * r)
        for py in range(r):
            for px in range(r):
                cov = 0
                for sy in range(4):
                    for sx in range(4):
                        dx = 8 * r - (8 * px + 2 * sx + 1)
                        dy = 8 * r - (8 * py + 2 * sy + 1)
                        if dx * dx + dy * dy <= rr:
                            cov += 1
                if cov == 0:
                    continue
                a = cov * 255 // 16
                for qx, qy in ((px, py), (w - 1 - px, py), (px, h - 1 - py), (w - 1 - px, h - 1 - py)):
                    self.blend(x + qx, y + qy, lerp_c(c1, c2, qy if vertical else qx, n), a)

    def frame_grad(self, x, y, w, h, r, c, c1, c2, vertical):
        self.round_rect(x, y, w, h, r, c)
        self.round_rect_grad(x + 2, y + 2, w - 4, h - 4, max(0, r - 2), c1, c2, vertical)

    def frame(self, x, y, w, h, r, c, inner):
        """A rounded outline 2 px wide: the outer shape in c, the inner in `inner`."""
        self.round_rect(x, y, w, h, r, c)
        self.round_rect(x + 2, y + 2, w - 4, h - 4, max(0, r - 2), inner)

    def blend_pm(self, x, y, r, g, b, a):
        """A premultiplied colour pixel (colour emoji) over the canvas."""
        cx0, cy0, cx1, cy1 = self.clip
        if a <= 0 or x < cx0 or y < cy0 or x >= cx1 or y >= cy1:
            return
        i = y * W + x
        if a >= 255:
            self.px[i] = (r << 16) | (g << 8) | b
            return
        d = self.px[i]
        k = 255 - a
        nr = r + ((d >> 16) & 0xFF) * k // 255
        ng = g + ((d >> 8) & 0xFF) * k // 255
        nb = b + (d & 0xFF) * k // 255
        self.px[i] = (min(nr, 255) << 16) | (min(ng, 255) << 8) | min(nb, 255)

    def text(self, s, x, y, f, c, ls64=0, alpha=255):
        """text.rs draw_ls_a: the k-th character at the advances (and kerning) before it plus the
        letter-spacing after k characters, in 64ths of a pixel; a page's text to a quarter of a
        pixel; in a see-through colour each glyph's coverage times alpha (of 255)."""
        base = y + f.asc
        lut = gamma_for(c)
        k = min(alpha, 255) + 1
        ps, adv_all = puts(f, s, x, ls64)
        for pen, g in ps:
            gw, gh, left, top, adv, cov, col, adv64 = g[:8]
            if col is not None:
                for row in range(gh):
                    for cl in range(gw):
                        i = (row * gw + cl) * 4
                        if col[i + 3]:
                            self.blend_pm(pen + left + cl, base + top + row, (col[i] * k) >> 8, (col[i + 1] * k) >> 8, (col[i + 2] * k) >> 8, (col[i + 3] * k) >> 8)
            else:
                for row in range(gh):
                    for cl in range(gw):
                        a = (lut[cov[row * gw + cl]] * k) >> 8
                        if a:
                            self.blend(pen + left + cl, base + top + row, c, a)
        return adv_all

    def glow(self, pieces, y, f, ls64, ox64, oy64, blur64, c, a):
        """text.rs glow: a text's shadow or glow as a browser draws one: each glyph of the pieces
        (text, x) moved by ox64, oy64 (64ths of a px: across to a quarter pixel, down to a pixel),
        its mask blurred by a Gaussian of half blur64, laid over glyph by glyph in colour c as solid
        as a of 255."""
        base = y + f.asc + (oy64 + 32) // 64
        blur64 = max(0, blur64)
        sigma = blur64 / 128.0
        # a shadow not blurred has the text gamma of its colour; a blurred one has none
        lut = gamma_for(c) if blur64 == 0 else None
        for s, x in pieces:
            ps, _adv = puts64(f, s, x * 64 + ox64, ls64)
            for pen, g in ps:
                key = (id(g), blur64)
                sh = SHADES.get(key)
                if sh is None or sh[0] is not g:
                    gw, gh, left, top, _adv, cov, col = g[:7]
                    reach = 0 if gw == 0 or gh == 0 else blur_reach(sigma)
                    w, h = gw + 2 * reach, gh + 2 * reach
                    m = [0] * (w * h)
                    for row in range(gh):
                        for cl in range(gw):
                            m[(row + reach) * w + cl + reach] = col[(row * gw + cl) * 4 + 3] if col is not None else cov[row * gw + cl]
                    if w * h <= 4000000:
                        mask_blur(m, w, h, sigma)
                    if len(SHADES) > 4096:
                        SHADES.clear()
                    sh = (g, w, h, left - reach, top - reach, m)
                    SHADES[key] = sh
                _g, w, h, left, top, m = sh
                for yy in range(h):
                    o = yy * w
                    for xx in range(w):
                        v_ = m[o + xx]
                        if lut is not None:
                            v_ = lut[v_]
                        if not v_:
                            continue
                        al = (v_ * a + 127) // 255
                        if al:
                            self.blend(pen + left + xx, base + top + yy, c, al)

    def png(self, path):
        raw = bytearray()
        for yy in range(H):
            raw.append(0)
            for v in self.px[yy * W:(yy + 1) * W]:
                raw += bytes(((v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF))
        def chunk(t, d):
            return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
        with open(path, "wb") as fh:
            fh.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b""))


def chars(s):
    """Text as font codes: ASCII as is, anything else one '?' per character."""
    return [ord(c) if 0x20 <= ord(c) < 0x7F else 0x3F for c in s if c not in "\r\n\t"] if s else []


def text_w(s, f):
    if f.frac:
        return ceil64(text_w64(s, f, 0))
    return sum(f.glyph(ch, pref)[4] for ch, pref in units(s))


def spacing(n, ls64):
    """text.rs spacing: letter-spacing (64ths of a pixel) after n characters, rounded once."""
    return (n * ls64 + 32) // 64


def text_w64(s, f, ls64):
    """text.rs width64: width in 64ths of a pixel with letter-spacing (64ths) after every
    character: exact, so the widths of a text's pieces add up to the width of the whole."""
    if not f.frac:
        return text_w(s, f) * 64 + (len(units(s)) * ls64 if ls64 else 0)
    sets = shape(f, s, ls64 == 0)
    return sum(g[8] + g[7] for g in sets) + sum(g[3] for g in sets) * ls64


def ceil64(v):
    return (v + 63) // 64


def round64(v):
    return (v + 32) // 64


def text_w_ls(s, f, ls64):
    """text.rs width_ls: width with letter-spacing after every character."""
    if f.frac:
        return round64(text_w64(s, f, ls64))
    if not ls64:
        return text_w(s, f)
    return text_w(s, f) + spacing(len(units(s)), ls64)


def ellipsize(s, f, w):
    if text_w(s, f) <= w:
        return s
    dots = text_w("...", f)
    out = ""
    for c in s:
        if text_w(out + c, f) + dots > w:
            break
        out += c
    return out + "..."


def wrap(s, f, w):
    """Greedy word wrap on spaces; a word wider than the line is cut by characters."""
    lines = []
    for para in (s or "").split("\n"):
        line = ""
        for word in para.split(" "):
            cand = word if line == "" else line + " " + word
            if text_w(cand, f) <= w:
                line = cand
                continue
            if line != "":
                lines.append(line)
                line = ""
            while text_w(word, f) > w and len(word) > 1:
                cut = 1
                while cut < len(word) and text_w(word[:cut + 1], f) <= w:
                    cut += 1
                lines.append(word[:cut])
                word = word[cut:]
            line = word
        lines.append(line)
    return lines


# ------------------------------------------------------------------ layout + draw
STYLE_FONT = {"h1": "TITLE", "h2": "UI", "sub": "UI", "muted": "SMALL", "dim": "SMALL", "mono": "MONO", "head": "SMALL"}


def s_color(t, s):
    if s in ("accent", "h2", "primary", "ok"):
        return t["accent"]
    if s in ("warn", "bad"):
        return t["warn"]
    if s in ("sub", "muted", "dim", "head"):
        return t["dim"]
    return t["text"]


def num(v, default=0):
    return v if isinstance(v, int) and not isinstance(v, bool) else default


class Ctx(object):
    """Everything a draw pass needs. draw=False measures only."""

    def __init__(self, cv, t, fonts, state, draw, bg=None, fg=None):
        self.cv, self.t, self.f, self.st, self.draw, self.hits = cv, t, fonts, state, draw, []
        self.scroll = state.get("scroll", 0)
        self.bg = t["bg"] if bg is None else bg
        self.fg = t["text"] if fg is None else fg
        self.styled = False

    def hit(self, x, y, w, h, act):
        if self.draw and act:
            self.hits.append((x, y - self.scroll, w, h, act))


def node_kids(n):
    """A node's children to lay out: hidden form values are carried, never drawn."""
    return [c for c in (n.get("c", []) or []) if isinstance(c, dict) and c.get("t") != "hidden"]


def act_of(n):
    for k in ("go", "post", "api"):
        if isinstance(n.get(k), str):
            return {"k": k, "path": n[k], "d": n.get("d"), "json": n.get("json"), "next": n.get("next"), "n": n.get("n")}
    sw = n.get("swap")
    if isinstance(sw, dict) and isinstance(sw.get("url"), str) and isinstance(sw.get("target"), str):
        return {"k": "swap", "url": sw["url"], "target": sw["target"]}
    if isinstance(n.get("submit"), str):
        return {"k": "submit", "form": n["submit"], "bn": n.get("bn"), "bv": n.get("bv")}
    sd = n.get("send")
    steps = sd if isinstance(sd, list) else ([sd] if isinstance(sd, dict) else [])
    if steps and all(isinstance(x, dict) and isinstance(x.get("action"), str) for x in steps):
        return {"k": "send", "steps": steps, "confirm": n.get("confirm")}
    return None


def field_val(cx, n):
    name = n.get("n") if isinstance(n.get("n"), str) else ""
    vals = cx.st.get("fields", {})
    return vals[name] if name in vals else (n.get("v") if isinstance(n.get("v"), str) else "")


def block(cx, n, x, y, w):
    """Lay out (and draw) node n in [x, x+w) starting at y. Returns its height."""
    t, f, cv = cx.t, cx.f, cx.cv
    k = n.get("t")
    sy = y - cx.scroll
    if k in ("column", "screen"):
        h = 0
        for c in node_kids(n):
            if isinstance(c, dict):
                if h:
                    h += dp_gap()
                h += block(cx, c, x, y + h, w)
        return h
    if k == "row":
        kids = node_kids(n)
        if not kids:
            return 0
        weights = [max(1, num(c.get("w"), 1)) for c in kids]
        total = sum(weights)
        gap = st_int(n, "gap")
        gap = dp_gap() if gap is None else max(0, min(48, gap))
        avail = max(0, w - gap * (len(kids) - 1))
        cx_ = x
        h = 0
        for i, c in enumerate(kids):
            cw = avail * weights[i] // total if i < len(kids) - 1 else x + w - cx_
            saved = cx.cv.clip
            if cx.draw:
                cx.cv.clip = (max(saved[0], cx_), saved[1], min(saved[2], cx_ + cw), saved[3])
            h = max(h, block(cx, c, cx_, y, cw))
            cx.cv.clip = saved
            cx_ += cw + gap
        return h
    if k == "card":
        pad = st_pad(n)
        inner = w - 2 * pad
        h = pad
        title = n.get("x")
        if isinstance(title, str) and title:
            h += f["SMALL"].line_h + 6
        first = True
        before = len(cx.hits)
        saved_bg = cx.bg
        cbg = st_color(n, "bg")
        cx.bg = t["panel"] if cbg is None else cbg
        for c in node_kids(n):
            if isinstance(c, dict):
                if not first:
                    h += 10
                first = False
                h += block(cx, c, x + pad, y + h, inner)
        cx.bg = saved_bg
        if cx.draw and isinstance(n.get("go"), str) and n.get("go"):
            a = act_of(n)
            if a is not None:
                cx.hits.insert(before, (x, y - cx.scroll, w, h + pad, a))
        return h + pad
    if k == "text":
        if isinstance(n.get("r"), list) and n.get("r"):
            return rich_text(cx, n, n["r"], x, y, w)
        s = n.get("x") if isinstance(n.get("x"), str) else ""
        st = n.get("s") if isinstance(n.get("s"), str) else ""
        font = node_font(cx, n, STYLE_FONT.get(st, "UI"))
        lines = wrap(s, font, w)
        if cx.draw:
            col = s_color(t, st)
            if col == t["text"] or cx.styled:
                col = cx.fg
            c = st_color(n, "fg")
            if c is not None and readable(c, cx.bg):
                col = c
            ta = (n.get("st") or {}).get("ta") if isinstance(n.get("st"), dict) else None
            for i, line in enumerate(lines):
                lw = text_w(line, font)
                lx = x + max(0, w - lw) // 2 if ta == "center" else (x + max(0, w - lw) if ta == "right" else x)
                cv.text(line, lx, sy + i * font.line_h, font, col)
            if n.get("go"):
                cx.hit(x, y, w, len(lines) * font.line_h, act_of(n))
        return len(lines) * font.line_h
    if k == "kv":
        label = n.get("x") if isinstance(n.get("x"), str) else ""
        val = n.get("r") if isinstance(n.get("r"), str) else ""
        st = n.get("s") if isinstance(n.get("s"), str) else ""
        lf, vf = f["UI"], f["UI"]
        lw, vw = text_w(label, lf), text_w(val, vf)
        if lw + 24 + vw <= w:
            if cx.draw:
                cv.text(label, x, sy, lf, t["dim"])
                cv.text(val, x + w - vw, sy, vf, s_color(t, st))
            hh = lf.line_h
        else:
            vlines = wrap(val, vf, w)
            if cx.draw:
                cv.text(ellipsize(label, lf, w), x, sy, lf, t["dim"])
                for i, line in enumerate(vlines):
                    cv.text(line, x, sy + lf.line_h + i * vf.line_h, vf, s_color(t, st))
            hh = lf.line_h + len(vlines) * vf.line_h
        if cx.draw and (n.get("go") or n.get("swap")):
            cx.hit(x, y, w, hh, act_of(n))
        return hh
    if k == "list":
        h = 0
        items = node_kids(n)
        for i, c in enumerate(items):
            if i and cx.draw:
                cv.fill(x, sy + h, w, 1, t["dim"])
            if i:
                h += 1
            h += block(cx, c, x, y + h, w)
        return h
    if k == "item":
        title = n.get("x") if isinstance(n.get("x"), str) else ""
        sub = n.get("sub") if isinstance(n.get("sub"), str) else ""
        right = n.get("r") if isinstance(n.get("r"), str) else ""
        a = act_of(n)
        rw = text_w(right, f["UI"]) + (16 if right else 0)
        chev = 24 if a else 0
        tw = max(40, w - rw - chev)
        tf = node_font(cx, n, "UI")
        tlines = wrap(title, tf, tw)[:3]
        slines = wrap(sub, f["SMALL"], tw)[:3] if sub else []
        hh = 12 + len(tlines) * tf.line_h + len(slines) * f["SMALL"].line_h + 12
        if cx.draw:
            yy = sy + 12
            tc = s_color(t, n.get("s") if isinstance(n.get("s"), str) else "")
            if cx.styled and tc == t["text"]:
                tc = cx.fg
            c = st_color(n, "fg")
            if c is not None and readable(c, cx.bg):
                tc = c
            for line in tlines:
                cv.text(line, x, yy, tf, tc)
                yy += tf.line_h
            for line in slines:
                cv.text(line, x, yy, f["SMALL"], t["dim"])
                yy += f["SMALL"].line_h
            if right:
                cv.text(right, x + w - chev - text_w(right, f["UI"]), sy + 12, f["UI"], t["dim"])
            if a:
                cv.text(">", x + w - text_w(">", f["UI"]), sy + 12, f["UI"], t["accent"])
                cx.hit(x, y, w, hh, a)
        return hh
    if k == "table":
        rows = node_kids(n)
        if not rows:
            return 0
        head = rows[0].get("c", []) or []
        weights = [max(1, num(c.get("w"), 1)) if isinstance(c, dict) else 1 for c in head] or [1]
        ncol = max(len(weights), max(len(r.get("c", []) or []) for r in rows))
        weights = (weights + [1] * ncol)[:ncol]
        total = sum(weights)
        h = 0
        for ri, r in enumerate(rows):
            is_head = r.get("s") == "head"
            font = f["SMALL"] if is_head else f["UI"]
            rh = font.line_h + 12
            if cx.draw:
                cxx = x
                cells = r.get("c", []) or []
                for ci in range(ncol):
                    cw = (w * weights[ci] // total) if ci < ncol - 1 else (x + w - cxx)
                    cell = cells[ci] if ci < len(cells) and isinstance(cells[ci], dict) else {}
                    s = cell.get("x") if isinstance(cell.get("x"), str) else ""
                    st = "head" if is_head else (cell.get("s") if isinstance(cell.get("s"), str) else "")
                    cv.text(ellipsize(s, font, cw - 8), cxx, sy + h + 6, font, s_color(t, st))
                    cxx += cw
                if ri:
                    cv.fill(x, sy + h, w, 1, t["dim"])
                if act_of(r):
                    cx.hit(x, y + h, w, rh, act_of(r))
            h += rh
        return h
    if k == "button":
        label = n.get("x") if isinstance(n.get("x"), str) else ""
        st = n.get("s") if isinstance(n.get("s"), str) else ""
        lf = node_font(cx, n, "UI")
        if cx.draw:
            r = st_radius(n)
            sbg, sbd, sfg = st_color(n, "bg"), st_color(n, "bd"), st_color(n, "fg")
            if sbg is not None:
                g = st_grad(n)
                if g is not None and sbd is not None:
                    cv.frame_grad(x, sy, w, dp_btn_h(), r, sbd, g[0], g[1], g[2])
                elif g is not None:
                    cv.round_rect_grad(x, sy, w, dp_btn_h(), r, g[0], g[1], g[2])
                elif sbd is not None:
                    cv.frame(x, sy, w, dp_btn_h(), r, sbd, sbg)
                else:
                    cv.round_rect(x, sy, w, dp_btn_h(), r, sbg)
                col = sfg if (sfg is not None and readable(sfg, sbg)) else (t["bg"] if readable(t["bg"], sbg) else t["text"])
            elif sbd is not None:
                cv.frame(x, sy, w, dp_btn_h(), r, sbd, cx.bg)
                col = sfg if (sfg is not None and readable(sfg, cx.bg)) else (sbd if readable(sbd, cx.bg) else cx.fg)
            elif st in ("primary", "warn"):
                fill = t["accent"] if st == "primary" else t["warn"]
                cv.round_rect(x, sy, w, dp_btn_h(), dp_radius(), fill)
                col = t["bg"]
            elif st == "dim":
                cv.frame(x, sy, w, dp_btn_h(), dp_radius(), t["dim"], t["panel"])
                col = t["dim"]
            else:
                cv.frame(x, sy, w, dp_btn_h(), dp_radius(), t["accent"], t["panel"])
                col = t["accent"]
            lab = ellipsize(label, lf, w - 24)
            cv.text(lab, x + max(0, w - text_w(lab, lf)) // 2, sy + (dp_btn_h() - lf.line_h) // 2, lf, col)
            cx.hit(x, y, w, dp_btn_h(), act_of(n))
        return dp_btn_h()
    if k == "field":
        label = n.get("x") if isinstance(n.get("x"), str) else ""
        name = n.get("n") if isinstance(n.get("n"), str) else ""
        val = field_val(cx, n)
        secret = n.get("s") == "secret"
        focused = cx.st.get("focus") == name and name != ""
        lh = f["SMALL"].line_h + 4 if label else 0
        if cx.draw:
            if label:
                cv.text(label, x, sy, f["SMALL"], t["dim"])
            cv.frame(x, sy + lh, w, dp_field_h(), dp_radius(), t["accent"] if focused else t["dim"], t["bg"])
            shown = ("*" * len(val)) if secret else val
            if shown:
                cv.text(ellipsize(shown, f["UI"], w - 32), x + 16, sy + lh + (dp_field_h() - f["UI"].line_h) // 2, f["UI"], t["text"])
            elif isinstance(n.get("ph"), str):
                cv.text(ellipsize(n["ph"], f["UI"], w - 32), x + 16, sy + lh + (dp_field_h() - f["UI"].line_h) // 2, f["UI"], t["dim"])
            cx.hit(x, y + lh, w, dp_field_h(), {"k": "focus", "n": name, "secret": secret})
        return lh + dp_field_h()
    if k == "toggle":
        label = n.get("x") if isinstance(n.get("x"), str) else ""
        name = n.get("n") if isinstance(n.get("n"), str) else ""
        on = cx.st.get("toggles", {}).get(name, bool(n.get("on")))
        hh = max(f["UI"].line_h, 32)
        if cx.draw:
            cv.text(ellipsize(label, f["UI"], w - 80), x, sy + (hh - f["UI"].line_h) // 2, f["UI"], t["text"])
            tx = x + w - 56
            cv.round_rect(tx, sy + (hh - 28) // 2, 56, 28, 14, t["accent"] if on else t["dim"])
            kx = tx + (30 if on else 2)
            cv.round_rect(kx, sy + (hh - 28) // 2 + 2, 24, 24, 12, t["bg"])
            cx.hit(x, y, w, hh, {"k": "toggle", "n": name, "post": n.get("post"), "d": n.get("d")})
        return hh
    if k == "file":
        label = n.get("x") if isinstance(n.get("x"), str) else ""
        name = n.get("n") if isinstance(n.get("n"), str) else ""
        chosen = (cx.st.get("files") or {}).get(name)
        full = chosen.rsplit("/", 1)[-1] if isinstance(chosen, str) else "Choose a file"
        shown = ellipsize(full, f["UI"], max(40, w // 2))
        hh = f["UI"].line_h + 12
        if cx.draw:
            vw = text_w(shown, f["UI"])
            cv.text(ellipsize(label, f["UI"], max(40, w - vw - 48)), x, sy + 6, f["UI"], t["text"])
            cv.text(shown, x + w - 24 - vw, sy + 6, f["UI"], t["accent"])
            cv.text(">", x + w - text_w(">", f["UI"]), sy + 6, f["UI"], t["accent"])
            cx.hit(x, y, w, hh, {"k": "pick", "n": name})
        return hh
    if k == "select":
        label = n.get("x") if isinstance(n.get("x"), str) else ""
        name = n.get("n") if isinstance(n.get("n"), str) else ""
        opts = [o for o in (n.get("o", []) or []) if isinstance(o, dict)]
        cur = cx.st.get("selects", {}).get(name, n.get("v") if isinstance(n.get("v"), str) else None)
        shown = ""
        for o in opts:
            ov = o.get("v") if isinstance(o.get("v"), str) else None
            if cur is not None and ov == cur:
                shown = o.get("x") if isinstance(o.get("x"), str) else ""
        if not shown and opts:
            shown = opts[0].get("x") if isinstance(opts[0].get("x"), str) else ""
        shown = ellipsize(shown, f["UI"], max(40, w // 2))
        hh = f["UI"].line_h + 12
        if cx.draw:
            vw = text_w(shown, f["UI"])
            cv.text(ellipsize(label, f["UI"], max(40, w - vw - 48)), x, sy + 6, f["UI"], t["text"])
            cv.text(shown, x + w - 24 - vw, sy + 6, f["UI"], t["accent"])
            cv.text(">", x + w - text_w(">", f["UI"]), sy + 6, f["UI"], t["accent"])
            cx.hit(x, y, w, hh, {"k": "select", "n": name, "opts": [o.get("v") for o in opts], "post": n.get("post"), "d": n.get("d")})
        return hh
    if k == "divider":
        if cx.draw:
            cv.fill(x, sy + 6, w, 1, t["dim"])
        return 13
    if k == "spacer":
        return max(0, min(400, num(n.get("h"), 16)))
    if k == "badge":
        label = n.get("x") if isinstance(n.get("x"), str) else ""
        bw = text_w(label, f["SMALL"]) + 20
        bh = f["SMALL"].line_h + 8
        if cx.draw:
            col = s_color(t, n.get("s") if isinstance(n.get("s"), str) else "accent")
            cv.frame(x, sy, min(bw, w), bh, bh // 2, col, t["panel"])
            cv.text(ellipsize(label, f["SMALL"], w - 20), x + 10, sy + 4, f["SMALL"], col)
            if n.get("go"):
                cx.hit(x, y, min(bw, w), bh, act_of(n))
        return bh
    if k == "progress":
        label = n.get("x") if isinstance(n.get("x"), str) else ""
        p = max(0, min(100, num(n.get("p"), 0)))
        lh = f["SMALL"].line_h + 4 if label else 0
        if cx.draw:
            if label:
                cv.text(ellipsize(label, f["SMALL"], w - 60), x, sy, f["SMALL"], t["dim"])
                pct = "%d%%" % p
                cv.text(pct, x + w - text_w(pct, f["SMALL"]), sy, f["SMALL"], t["dim"])
            cv.round_rect(x, sy + lh, w, 10, 5, t["dim"])
            if p:
                cv.round_rect(x, sy + lh, max(10, w * p // 100), 10, 5, s_color(t, n.get("s") if isinstance(n.get("s"), str) else "accent"))
        return lh + 10
    if k == "svg":
        cw = n.get("w") if isinstance(n.get("w"), int) and not isinstance(n.get("w"), bool) else 24
        ch = n.get("h") if isinstance(n.get("h"), int) and not isinstance(n.get("h"), bool) else 24
        dw, dh = max(1, min(dp(cw), w)), max(1, dp(ch))
        if cx.draw:
            el = _svg_el(n.get("src") if isinstance(n.get("src"), str) else "")
            if el is not None:
                cur = _hex_rgb(n.get("c")) if isinstance(n.get("c"), str) else None
                cur = t["text"] if cur is None else cur
                import svg_model as SVG
                SVG.Svg(el, _server()._walk).draw(cv, x, sy, dw, dh, ((cur >> 16) & 255, (cur >> 8) & 255, cur & 255))
        return dh
    if k == "img":
        src = n.get("src") if isinstance(n.get("src"), str) else ""
        sz = IMAGES.size(src)
        if sz:
            aw = n.get("w") if isinstance(n.get("w"), int) and not isinstance(n.get("w"), bool) else None
            ah = n.get("h") if isinstance(n.get("h"), int) and not isinstance(n.get("h"), bool) else None
            dw, dh = fit_image(sz[0], sz[1], aw, ah, w)
            if cx.draw:
                IMAGES.draw(cv, src, x, sy, dw, dh)
            return dh
        if IMAGES.failed(src) and isinstance(n.get("x"), str):
            if cx.draw:
                cv.text(ellipsize(n["x"], f["SMALL"], w), x, sy, f["SMALL"], t["dim"])
            return f["SMALL"].line_h
        return 0
    if k == "image":
        alt = n.get("x") if isinstance(n.get("x"), str) else "image"
        if cx.draw:
            cv.frame(x, sy, w, 120, dp_radius(), t["dim"], t["panel"])
            cv.text(ellipsize(alt, f["SMALL"], w - 32), x + 16, sy + 50, f["SMALL"], t["dim"])
        return 120
    # unknown node type: show it was skipped, never fail the screen
    if cx.draw:
        cv.text(ellipsize("[%s]" % (k if isinstance(k, str) else "?"), f["SMALL"], w), x, sy, f["SMALL"], t["dim"])
    return f["SMALL"].line_h


def draw_cards(cx, n, x, y, w):
    """Cards are drawn before their contents: a measure pass finds each card's height first."""
    k = n.get("t")
    if k == "card":
        m = Ctx(cx.cv, cx.t, cx.f, cx.st, False, cx.bg, cx.fg)
        m.styled = cx.styled
        m.scroll = cx.scroll
        h = block(m, n, x, y, w)
        sy = y - cx.scroll
        t = cx.t
        bg = st_color(n, "bg")
        bg = t["panel"] if bg is None else bg
        r = st_radius(n)
        bd = st_color(n, "bd")
        g = st_grad(n)
        if g is not None and bd is not None:
            cx.cv.frame_grad(x, sy, w, h, r, bd, g[0], g[1], g[2])
        elif g is not None:
            cx.cv.round_rect_grad(x, sy, w, h, r, g[0], g[1], g[2])
        elif bd is not None:
            cx.cv.frame(x, sy, w, h, r, bd, bg)
        else:
            cx.cv.round_rect(x, sy, w, h, r, bg)
        title = n.get("x")
        if isinstance(title, str) and title:
            tc = t["dim"] if readable(t["dim"], bg) else (t["text"] if readable(t["text"], bg) else t["bg"])
            pad = st_pad(n)
            cx.cv.text(ellipsize(title.upper(), cx.f["SMALL"], w - 2 * pad), x + pad, sy + pad, cx.f["SMALL"], tc)
        if act_of(n):
            cx.hit(x, y, w, h, act_of(n))
        return h
    return None


WALL_VEIL = 150


def wall_from(rgba, iw, ih, pw, ph):
    """client/src/gfx.rs wall_from: cover-fit, centred crop, box filter, alpha over black."""
    if iw <= 0 or ih <= 0 or pw <= 0 or ph <= 0 or len(rgba) < iw * ih * 4:
        return None
    if iw * ph > ih * pw:
        cw, ch = ih * pw // ph, ih
    else:
        cw, ch = iw, iw * ph // pw
    cw, ch = max(1, min(iw, cw)), max(1, min(ih, ch))
    x0, y0 = (iw - cw) // 2, (ih - ch) // 2
    px = [0] * (pw * ph)
    xs = [(x0 + tx * cw // pw, min(iw, max(x0 + tx * cw // pw + 1, x0 + (tx + 1) * cw // pw))) for tx in range(pw)]
    for ty in range(ph):
        sy0 = y0 + ty * ch // ph
        sy1 = min(ih, max(sy0 + 1, y0 + (ty + 1) * ch // ph))
        row = ty * pw
        for tx in range(pw):
            sx0, sx1 = xs[tx]
            r = g = b = n = 0
            for sy in range(sy0, sy1):
                o = (sy * iw + sx0) * 4
                for sx in range(sx0, sx1):
                    a = rgba[o + 3]
                    r += rgba[o] * a // 255
                    g += rgba[o + 1] * a // 255
                    b += rgba[o + 2] * a // 255
                    n += 1
                    o += 4
            px[row + tx] = (((r + n // 2) // n) << 16) | (((g + n // 2) // n) << 8) | ((b + n // 2) // n)
    return px


def veiled(bg, wall):
    v = WALL_VEIL
    br, bgc, bb = (bg >> 16) & 255, (bg >> 8) & 255, bg & 255
    out = []
    for w in wall:
        r, g, b = (w >> 16) & 255, (w >> 8) & 255, w & 255
        out.append((((r * (255 - v) + br * v + 127) // 255) << 16) | (((g * (255 - v) + bgc * v + 127) // 255) << 8)
                   | ((b * (255 - v) + bb * v + 127) // 255))
    return out


def render(fonts, themes, tree, state):
    """Draw a whole screen. Returns (canvas, hits, content_height)."""
    t = themes[theme_index(themes, tree.get("theme"), state.get("theme", 0))]
    pbg = st_color(tree, "bg")
    page_bg = t["bg"] if pbg is None else pbg
    pfg = st_color(tree, "fg")
    page_fg = pfg if (pfg is not None and readable(pfg, page_bg)) else (t["text"] if readable(t["text"], page_bg) else t["bg"])
    cv = Canvas(page_bg)
    wp = state.get("wallpaper")
    if isinstance(wp, str) and os.path.isfile(wp):
        data = open(wp, "rb").read()
        try:
            iw, ih, rgba = JM.decode(data) if data[:2] == b"\xff\xd8" else PM.decode(data)
            wall = wall_from(rgba, iw, ih, W, H)
        except (PM.PngError, JM.JpegError):
            wall = None
        if wall is not None:
            cv.px = veiled(page_bg, wall)
    kb = bool(state.get("focus")) and not state.get("hw_kb")
    view_bottom = H - (dp_kb_h() if kb else 0)
    top = BAND + dp_bar_h()
    nav = [c for c in (tree.get("nav") or []) if isinstance(c, dict)]
    if nav:
        top += dp_nav_h()
    # content: measure, then draw cards, then everything, clipped to the content area
    m = Ctx(cv, t, fonts, state, False, page_bg, page_fg)
    m.styled = isinstance(tree.get("st"), dict)
    content_h = dp_pad() + block(m, tree, dp_pad(), top + dp_pad(), W - 2 * dp_pad()) + dp_pad()
    cx = Ctx(cv, t, fonts, state, True, page_bg, page_fg)
    cx.styled = isinstance(tree.get("st"), dict)
    cv.set_clip(0, top, W, view_bottom)
    paint(cx, tree, dp_pad(), top + dp_pad(), W - 2 * dp_pad())
    cv.set_clip(0, 0, W, H)
    # bar
    cv.fill(0, 0, W, BAND, t["bg"])
    cv.round_rect(W // 2 - 20, 10, 40, 4, 2, t["dim"])
    cv.fill(0, BAND, W, dp_bar_h(), t["panel"])
    cv.fill(0, BAND + dp_bar_h() - 2, W, 2, t["accent"])
    if state.get("back"):
        cv.text("<", 24, BAND + (dp_bar_h() - fonts["UI"].line_h) // 2, fonts["UI"], t["accent"])
        cx.hits.append((0, BAND, 64, dp_bar_h(), {"k": "back"}))
    title = tree.get("x") if isinstance(tree.get("x"), str) else "HOM3"
    cv.text(ellipsize(title, fonts["UI"], W - 64 - 120), 64, BAND + (dp_bar_h() - fonts["UI"].line_h) // 2, fonts["UI"], t["text"])
    if not tree.get("door"):
        mw = text_w("Pages", fonts["UI"])
        cv.text("Pages", W - 24 - mw, BAND + (dp_bar_h() - fonts["UI"].line_h) // 2, fonts["UI"], t["accent"])
        cx.hits.append((W - 120, BAND, 120, dp_bar_h(), {"k": "go", "path": "/ui/pages"}))
    if nav:
        cv.fill(0, BAND + dp_bar_h(), W, dp_nav_h(), t["bg"])
        xx = dp_pad()
        for chip in nav:
            label = chip.get("x") if isinstance(chip.get("x"), str) else ""
            cw = text_w(label, fonts["SMALL"]) + 24
            if xx + cw > W - dp_pad():
                break
            sel = isinstance(chip.get("go"), str) and chip.get("go") == tree.get("at")
            cv.frame(xx, BAND + dp_bar_h() + 8, cw, dp_nav_h() - 16, (dp_nav_h() - 16) // 2, t["accent"] if sel else t["dim"], t["bg"])
            cv.text(label, xx + 12, BAND + dp_bar_h() + 8 + (dp_nav_h() - 16 - fonts["SMALL"].line_h) // 2, fonts["SMALL"], t["accent"] if sel else t["text"])
            if isinstance(chip.get("go"), str):
                cx.hits.append((xx, BAND + dp_bar_h(), cw, dp_nav_h(), {"k": "go", "path": chip["go"]}))
            xx += cw + 8
    if kb:
        keyboard(cv, t, fonts, state, cx.hits)
    msg = state.get("toast")
    if isinstance(msg, str) and msg:
        ty = view_bottom - dp_toast_h() - 12
        cv.round_rect(dp_pad(), ty, W - 2 * dp_pad(), dp_toast_h(), dp_radius(), t["warn"])
        cv.text(ellipsize(msg, fonts["UI"], W - 2 * dp_pad() - 32), dp_pad() + 16, ty + (dp_toast_h() - fonts["UI"].line_h) // 2, fonts["UI"], t["bg"])
    return cv, cx.hits, content_h


def paint(cx, n, x, y, w):
    """Draw pass: cards first (behind), then the node itself."""
    k = n.get("t")
    if k in ("column", "screen"):
        h = 0
        for c in node_kids(n):
            if isinstance(c, dict):
                if h:
                    h += dp_gap()
                h += paint(cx, c, x, y + h, w)
        return h
    if k == "row":
        kids = node_kids(n)
        if not kids:
            return 0
        weights = [max(1, num(c.get("w"), 1)) for c in kids]
        total = sum(weights)
        gap = st_int(n, "gap")
        gap = dp_gap() if gap is None else max(0, min(48, gap))
        avail = max(0, w - gap * (len(kids) - 1))
        cx_ = x
        h = 0
        for i, c in enumerate(kids):
            cw = avail * weights[i] // total if i < len(kids) - 1 else x + w - cx_
            saved = cx.cv.clip
            if cx.draw:
                cx.cv.clip = (max(saved[0], cx_), saved[1], min(saved[2], cx_ + cw), saved[3])
            h = max(h, paint(cx, c, cx_, y, cw))
            cx.cv.clip = saved
            cx_ += cw + gap
        return h
    if k == "card":
        h = draw_cards(cx, n, x, y, w)
        pad = st_pad(n)
        inner = w - 2 * pad
        hh = pad
        title = n.get("x")
        if isinstance(title, str) and title:
            hh += cx.f["SMALL"].line_h + 6
        first = True
        for c in node_kids(n):
            if isinstance(c, dict):
                if not first:
                    hh += 10
                first = False
                hh += paint(cx, c, x + pad, y + hh, inner)
        return h
    return block(cx, n, x, y, w)


KB_ROWS = ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"]
PIN_ROWS = ["123", "456", "789"]


def keyboard(cv, t, fonts, state, hits):
    y0 = H - dp_kb_h()
    cv.fill(0, y0, W, dp_kb_h(), t["panel"])
    cv.fill(0, y0, W, 2, t["accent"])
    if state.get("kb_pin"):
        kw, kh = (W - 4 * 12) // 3, (dp_kb_h() - 5 * 12) // 4
        rows = PIN_ROWS + ["<0>"]
        for r, row in enumerate(rows):
            for c, ch in enumerate(row):
                x, y = 12 + c * (kw + 12), y0 + 12 + r * (kh + 12)
                label = {"<": "Del", ">": "OK"}.get(ch, ch)
                key = {"<": "back", ">": "enter"}.get(ch, ch)
                cv.round_rect(x, y, kw, kh, dp_radius(), t["accent"] if ch == ">" else t["bg"])
                col = t["bg"] if ch == ">" else t["text"]
                cv.text(label, x + (kw - text_w(label, fonts["UI"])) // 2, y + (kh - fonts["UI"].line_h) // 2, fonts["UI"], col)
                hits.append((x, y, kw, kh, {"k": "key", "key": key}))
        return
    shift = bool(state.get("shift"))
    kh = (dp_kb_h() - 6 * 8) // 5
    for r, row in enumerate(KB_ROWS):
        n = len(row)
        kw = (W - 8 * (n + 1)) // 10
        x0 = (W - (n * kw + (n - 1) * 8)) // 2
        for c, ch in enumerate(row):
            label = ch.upper() if shift else ch
            x, y = x0 + c * (kw + 8), y0 + 8 + r * (kh + 8)
            cv.round_rect(x, y, kw, kh, 8, t["bg"])
            cv.text(label, x + (kw - text_w(label, fonts["UI"])) // 2, y + (kh - fonts["UI"].line_h) // 2, fonts["UI"], t["text"])
            hits.append((x, y, kw, kh, {"k": "key", "key": label}))
    y = y0 + 8 + 4 * (kh + 8)
    specials = [("Shift", "shift", 140), ("Space", " ", 300), ("Del", "back", 140), ("OK", "enter", 140)]
    total = sum(s[2] for s in specials) + 8 * (len(specials) - 1)
    x = (W - total) // 2
    for label, key, kw in specials:
        cv.round_rect(x, y, kw, kh, 8, t["accent"] if key == "enter" else t["bg"])
        cv.text(label, x + (kw - text_w(label, fonts["UI"])) // 2, y + (kh - fonts["UI"].line_h) // 2, fonts["UI"],
                t["bg"] if key == "enter" else t["text"])
        hits.append((x, y, kw, kh, {"k": "key", "key": key}))
        x += kw + 8


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    tree_path, out = argv[0], argv[1]
    state = json.load(open(argv[2])) if len(argv) > 2 else {}
    global W, H
    p = os.environ.get("HOM3_PANEL", "")
    wh = [int(v) for v in p.split(";")[0].split("x") if v.strip().isdigit()] if p else []
    if len(wh) == 2 and 240 <= wh[0] <= 4096 and 240 <= wh[1] <= 4096:
        W, H = wh[0], wh[1]
    global PPI10
    if ";" in p:
        try:
            v = int(round(float(p.split(";")[1]) * 10))
            if 500 <= v <= 8000:
                PPI10 = v
        except ValueError:
            pass
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    fonts = load_fonts(os.environ.get("HOM3_FONTS", os.path.join(root, "fonts")))
    themes = load_themes(os.path.join(root, "client", "src", "theme.rs"))
    tree = json.load(open(tree_path, encoding="utf-8"))
    cv, hits, ch = render(fonts, themes, tree, state)
    cv.png(out)
    print("rendered %s -> %s (%d hit regions, content %d px)" % (tree_path, out, len(hits), ch))
    return 0



def _server():
    """The converter module (its HTML parser and walker), from the server folder."""
    import importlib
    sd = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "server")
    if sd not in sys.path:
        sys.path.insert(0, sd)
    return importlib.import_module("hom3os_screens")


def _svg_el(src):
    V = _server()
    t = V._Tree()
    try:
        t.feed(src)
        t.close()
    except Exception:  # noqa: BLE001
        return None
    for el in V._walk(t.root):
        if el.tag == "svg":
            return el
    return None


def _hex_rgb(s):
    if not s or not s.startswith("#") or len(s) != 7:
        return None
    try:
        return int(s[1:], 16)
    except ValueError:
        return None


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))


def rr_cov(x, y, w, h, r, px, py):
    """gfx.rs rr_cov: how much of a pixel a rounded box covers, in sixteenths."""
    if px < x or py < y or px >= x + w or py >= y + h:
        return 0
    if r <= 0:
        return 16
    if px < x + r:
        qx = px - x
    elif px >= x + w - r:
        qx = x + w - 1 - px
    else:
        return 16
    if py < y + r:
        qy = py - y
    elif py >= y + h - r:
        qy = y + h - 1 - py
    else:
        return 16
    rr = (8 * r) * (8 * r)
    n = 0
    for sy in range(4):
        for sx in range(4):
            dx = 8 * r - (8 * qx + 2 * sx + 1)
            dy = 8 * r - (8 * qy + 2 * sy + 1)
            if dx * dx + dy * dy <= rr:
                n += 1
    return n
