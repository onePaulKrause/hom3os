"""The layout engine's reference: a page laid out by CSS rules instead of converted into
cards. Block and inline formatting with the box model (margins with sibling collapsing,
borders, padding, width/min/max, auto margins centring, border-box), backgrounds and
borders with radius, and wrapped text in its own sizes, weights and colours, aligned.
Flex rows and columns, grids and tables have their own passes; images are sized boxes.
It reads the page with the server module's tree and computed styles and draws with the
model's canvas and text, so the Rust port (client/src/layout.rs) can be compared pixel
for pixel the same way the rest of the engine is.

    python3 model/layout_model.py PAGE.html OUT.png [WxH;PPI] [STATIC_DIR]
"""
import math
import os
import re
import struct
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "server"))
sys.path.insert(0, os.path.join(ROOT, "model"))
import hom3os_screens as v  # noqa: E402
import nfe_model as M  # noqa: E402
import svg_model as SVG  # noqa: E402
import xform_model as XF  # noqa: E402

BLOCK = {"html", "body", "div", "section", "article", "header", "footer", "nav", "main", "aside", "form", "p",
         "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "dl", "dt", "dd", "table", "tr", "blockquote",
         "pre", "fieldset", "figure", "figcaption", "details", "summary", "hr", "address", "menu", "center"}
SKIP = {"head", "script", "style", "template", "noscript", "meta", "link", "title", "iframe", "object"}
# the browser's own margins (CSS px), applied before the page's CSS
UA_MARGIN = {"body": (8, 8, 8, 8), "p": ("1em", 0, "1em", 0), "h1": ("0.67em", 0, "0.67em", 0),
             "h2": ("0.83em", 0, "0.83em", 0), "h3": ("1em", 0, "1em", 0), "h4": ("1.33em", 0, "1.33em", 0),
             "h5": ("1.67em", 0, "1.67em", 0), "h6": ("2.33em", 0, "2.33em", 0),
             "ul": ("1em", 0, "1em", 0), "ol": ("1em", 0, "1em", 0), "blockquote": ("1em", 40, "1em", 40),
             "figure": ("1em", 40, "1em", 40), "hr": ("0.5em", 0, "0.5em", 0), "dl": ("1em", 0, "1em", 0),
             "pre": ("1em", 0, "1em", 0), "menu": ("1em", 0, "1em", 0), "dd": (0, 0, 0, 40)}
UA_PAD_LEFT = {"ul": 40, "ol": 40, "menu": 40}
INF_MB = 2147483647  # layout.rs i32::MAX: a first child's top margin already met
INF64 = 9223372036854775807  # layout.rs i64::MAX
MAX_BOXES = 4000
# form controls and images: atomic boxes in a line, drawn by the engine (the browser's look
# where the page leaves them unstyled); select and textarea children are their data
ATOMIC = {"input", "select", "textarea", "button", "img", "svg", "canvas", "audio"}
UA_CONTROL_PX = 13.333  # the browser's control font size (controls do not inherit it)


def sc():
    return v.css_scale()


def _css_px(val):
    """A computed box length that is CSS px (layout.rs BoxLen::Px), else None."""
    if val is None or isinstance(val, tuple) or isinstance(val, bool):
        return None
    try:
        return float(val)
    except (TypeError, ValueError):
        return None


def px(x, em, cb):
    """A computed box length to panel px: numbers are CSS px, ("%", n) is of the containing width."""
    if isinstance(x, tuple):
        kind = x[0]
        if kind == "%":
            return int(round(cb * x[1] / 100.0))
        if kind == "lin":
            # a calc() sum: CSS px and a percentage of the containing block
            return int(round(x[1] * sc() + cb * x[2] / 100.0))
        vals = [a * sc() + cb * b / 100.0 for a, b in x[1]]
        if kind == "min":
            return int(round(min(vals)))
        if kind == "max":
            return int(round(max(vals)))
        return int(round(max(vals[0], min(vals[1], vals[2]))))  # clamp(low, value, high)
    if x == "auto" or x is None:
        return 0
    return int(round(float(x) * sc()))


def ua_margin(tag, em):
    m = UA_MARGIN.get(tag)
    if not m:
        return None
    out = []
    for x in m:
        if isinstance(x, str) and x.endswith("em"):
            out.append(float(x[:-2]) * em)
        else:
            out.append(float(x))
    return out



def text_st(b, align=True):
    """layout.rs text_st: a paragraph's alignment (centre, right), and whether a word too long
    for its line is kept whole ("kw": it runs past the end, as a browser keeps it unless the
    page lets words be cut: overflow-wrap, word-break)."""
    st = {}
    ta = b.st.get("text-align")
    if align and ta in ("center", "right"):
        st["ta"] = ta
    if not b.st.get("wrap_any"):
        st["kw"] = 1
    return st

def select_room():
    """layout.rs select_room: a select's own room round its words (whole pixels of the screen,
    rounded down): 4 px before them, 16 after, 1 above and below. (start, end, top)."""
    s = sc()
    return int(4.0 * s), int(16.0 * s), int(s)


def field_w(fonts, b, em):
    """layout.rs field_w: a text field's own width as Chromium sizes one."""
    st = b.st
    f = M.fr_style(fonts, M.kind_for(st.get("font-weight", 400) >= 600, st.get("ff", 0), bool(st.get("italic"))), int(round(em * sc() * 64.0)))
    # a number field with a min and a max: as many characters as they take, and its spin
    # buttons (15px) (layout.rs)
    num = number_chars(b)
    try:
        n = int((b.el.a.get("size") or "").strip())
    except ValueError:
        n = 0
    n = n if n > 0 else 20
    if num is not None:
        n = num
    spin = int(15.0 * sc()) if num is not None else 0
    avg, reach, zero = M.field_metrics(f)
    if avg > 0.0:
        fs = em * sc()
        # the average width, rounded to the pixel when that rounds it up (layout.rs)
        c = max(_round_half_away(avg * fs), avg * fs)
        return spin + int(math.ceil(c * (n - 1) + _round_half_away(reach * fs)))
    if zero > 0.0:
        return spin + int(math.ceil(zero * em * sc() * n))
    return spin + int(round(11.5 * em * sc()))


def number_chars(b):
    """layout.rs number_chars: how many characters wide a number field with a min and a max is
    (and a step that is not any); None for any other field."""
    a = b.el.a if b.el is not None else {}
    if (a.get("type") or "").strip().lower() != "number":
        return None
    step = (a.get("step") or "1").strip()
    if step.lower() == "any":
        return None
    if a.get("min") is None or a.get("max") is None:
        return None
    lo, hi = num_size(a["min"]), num_size(a["max"])
    if lo is None or hi is None:
        return None
    st = num_size(step) or (1, 0)
    return max(lo[0], hi[0], st[0]) + max(lo[1], hi[1], st[1])


def num_size(v_):
    """layout.rs num_size: the characters a number takes before its point (its sign too) and
    after it, as a browser counts them for a number field's width."""
    t = v_.strip()
    try:
        x = float(t)
    except ValueError:
        return None
    if t.lower() in ("inf", "+inf", "-inf", "infinity", "+infinity", "-infinity", "nan", "+nan", "-nan") or not math.isfinite(x):
        return None
    sign = 1 if x < 0.0 else 0
    body = t.lstrip("+-")
    plain = _rust_f64(abs(x)) if ("e" in body or "E" in body) else body
    ip, _, fp = plain.partition(".")
    coef = (ip + fp).lstrip("0")
    digits = len(coef) if coef else 1
    exp = -len(fp)
    if exp >= 0:
        return (sign + digits, 0)
    before = exp + digits
    return (sign + before, 1 - exp) if before > 0 else (sign + 1, -before + digits)


def _rust_f64(x):
    """A float as Rust's {} writes it: its shortest digits, never in e-notation."""
    r = repr(x)
    if "e" not in r and "E" not in r:
        return r[:-2] if r.endswith(".0") else r
    import decimal
    d = decimal.Decimal(r)
    s_ = format(d, "f")
    if "." in s_:
        s_ = s_.rstrip("0").rstrip(".")
    return s_


def _round_half_away(x):
    """Rust's f64::round: halves away from zero."""
    return math.floor(x + 0.5) if x >= 0 else -math.floor(-x + 0.5)


def draw_audio(cv, fonts, x, y, w, h, hf, frac):
    """layout.rs draw_audio: an audio element's controls as Chromium draws them, in its box on
    the screen (x, y, w, h; hf its exact height), all of it set from the pixel nearest where the
    box is exactly (frac px below y): a pill of #f1f3f4 54 px high (the box's height when lower,
    at its bottom when higher); across it, from 10 px in, the play button, the time played and
    its length, the timeline (what is left), the mute and menu buttons; fewer of them the
    narrower it is. Drawn as before anything has loaded: "0:00 / 0:00", play and mute grey."""
    s = sc()
    wf = float(w)
    wc = wf / s
    y = int(round(y + frac))
    ph = min(hf, 54.0 * s)
    top = max(0.0, hf - ph)
    pt = y + int(round(top))
    pill = max(1, y + h - pt)
    cv.round_rect(x, pt, w, pill, pill // 2, 0xF1F3F4)
    mid = y + top + ph / 2.0
    play, mute, now, ln = wc >= 100.0, wc >= 143.0, wc >= 175.0, wc >= 211.0
    f = M.fr_style(fonts, M.kind_for(False, 0, False), int(round(14.0 * s * 64.0)))

    def wide(t):
        return M.text_w64(t, f, 0) / 64.0
    btn = 32.0 * s
    x0 = float(x)
    clip = (x, y, w, h)
    at = 10.0 * s
    play_x = at
    if play:
        at += btn
    now_x = at + 5.0 * s
    if now:
        at = now_x + wide("0:00")
    len_x = at + 4.0 * s
    if ln:
        at = len_x + wide("/ 0:00")
    track_x = at + 16.0 * s
    track = max(0.0, wf - 10.0 * s - (2.0 * btn if mute else btn) - at - 32.0 * s)
    at += 32.0 * s + track
    mute_x = at
    if mute:
        at += btn
    # with no play button the menu button keeps to the right end
    menu_x = at if play else min(at, wf - 26.0 * s)
    grey = 77.5 / 255.0
    if play:
        audio_icon(cv, "M8 5v14l11-7z", x0 + play_x + 6.0 * s, mid - 10.0 * s, s, grey, clip)
    asc = f.asc
    base = int(math.floor(mid + (asc - f.desc) / 2.0))
    if now:
        cv.text("0:00", int(round(x0 + now_x)), base - asc, f, 0x202020)
    if ln:
        cv.text("/ 0:00", int(round(x0 + len_x)), base - asc, f, 0x202020)
    if track > 0.0:
        l_, r_ = int(round(x0 + track_x)), int(round(x0 + track_x + track))
        t_, b_ = int(round(mid - 2.0 * s)), int(round(mid + 2.0 * s))
        if r_ > l_ and b_ > t_:
            cv.round_rect(l_, t_, r_ - l_, b_ - t_, min(int(round(2.0 * s)), (r_ - l_) // 2), 0xC0C2C3)
    if mute:
        audio_icon(cv, "M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z", x0 + mute_x + 6.0 * s, mid - 10.0 * s, s, grey, clip)
    audio_icon(cv, "M12 8c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm0 2c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm0 6c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z", x0 + menu_x + 6.0 * s, mid - 10.0 * s, s, 1.0, clip)


def draw_grip(cv, right, bottom):
    """layout.rs draw_grip: a textarea's resize grip as Chromium paints it: a long and a short
    diagonal, each dark then light beside it, 60% solid, not smoothed, square ends."""
    s_ = sc()

    def k(v_):
        return int(_round_half_away(v_ * s_ / 1.3))
    half = int(math.floor(math.ceil(s_) / math.sqrt(2.0) + 1e-9))
    lines = ((k(-16.0), k(-8.0), k(9.0), 0x000000), (k(-11.0), k(-3.0), k(4.0), 0x000000),
             (k(-14.0), k(-6.0), k(7.0), 0xFFFFFF), (k(-9.0), k(-1.0), k(2.0), 0xFFFFFF))
    span = k(20.0)
    for mid, lo, hi, col in lines:
        for py in range(bottom - span, bottom):
            for px_ in range(right - span, right):
                v_, u = px_ + py - (right + bottom), px_ - py - (right - bottom)
                if abs(v_ - mid) <= half and lo <= u <= hi:
                    cv.blend(px_, py, col, 153)


def audio_icon(cv, d, left, top, s, a, clip):
    """layout.rs audio_icon: a 24-unit icon path filled 20 px across from (left, top), black at
    a strength, inside the box clip."""
    k = 20.0 * s / 24.0
    polys = [[(left + px_ * k, top + py_ * k) for (px_, py_) in pts] for (pts, _closed) in SVG.path_polys(d, k)]
    SVG.Svg._fill(cv, polys, (0, 0, 0), a, clip[0], clip[1], clip[2], clip[3])


def face_st(b):
    """layout.rs face_st: text_st and the block's own face and line height (its lines' strut)."""
    nst = dict(text_st(b, True))
    nst["fz"] = fz_of(b.st)
    if b.st.get("font-weight", 400) >= 600:
        nst["fw"] = 700
    if b.st.get("ff"):
        nst["ff"] = b.st["ff"]
    if b.st.get("italic"):
        nst["it"] = 1
    if lh64(b.st):
        nst["slq"] = lh64(b.st)
    return nst


class Box(object):
    __slots__ = ("el", "st", "kids", "text", "inline", "atomic")

    def __init__(self, el, st):
        self.el, self.st, self.kids, self.text, self.inline, self.atomic = el, st, [], None, False, False


def svg_styled(el, styler):
    """An svg element with what the page's stylesheets say of its shapes' paint (fill, stroke
    and the rest) written onto each shape as attributes, which the drawing reads. Stylesheet
    values win over the shape's own attributes; an inline style still wins over both."""
    def copy(n, up):
        if not hasattr(n, "tag"):
            return n
        c = v._El(n.tag, dict(n.a), up)
        c.a.update(styler.style(n).get("svg") or {})
        c.kids = [copy(k, c) for k in n.kids]
        return c
    return copy(el, el.up)


def build(el, styler, count):
    """The box tree: elements shown as blocks, inline content kept as runs of (text, style)."""
    st = styler.style(el)
    if st.get("hidden"):
        return None
    disp = st.get("display") or ("block" if el.tag in BLOCK else "inline")
    if disp == "none" or el.tag in SKIP:
        return None
    if el.tag == "input" and (el.a.get("type") or "").lower() == "hidden":
        return None
    # an audio element shows only with its controls (a browser's own style hides one without)
    if el.tag == "audio" and "controls" not in el.a:
        return None
    if el.tag in ATOMIC:
        st = control_style(el, st)
    # a flex or grid box that sits in a line of text: flex or grid inside, one piece outside
    inner = {"inline-flex": "flex", "inline-grid": "grid", "inline-table": "table"}.get(disp)
    if inner:
        st = dict(st, display=inner)
    b = Box(el, st)
    b.inline = disp.startswith("inline")
    b.atomic = el.tag in ATOMIC or disp == "inline-block" or inner is not None
    if el.tag in ("select", "textarea", "img", "input", "svg", "canvas", "audio"):
        if el.tag == "svg":
            b.el = svg_styled(el, styler)
        return b  # their children (options, text, shapes) are data, drawn by the box itself
    if st.get("before"):
        count[0] += 1
        pb = pseudo_box(st["before"])
        if pb is not None:
            b.kids.append(pb)
    for k in el.kids:
        if count[0] > MAX_BOXES:
            break
        if isinstance(k, str):
            if k.strip() or k:
                t = Box(None, st)
                t.text = k
                t.inline = True
                b.kids.append(t)
            continue
        if not isinstance(k, v._El):
            continue
        count[0] += 1
        kb = build(k, styler, count)
        if kb is not None:
            b.kids.append(kb)
    if st.get("after"):
        count[0] += 1
        pb = pseudo_box(st["after"])
        if pb is not None:
            b.kids.append(pb)
    # the children of a flex or grid container are blocks (CSS blockifies them) from the start,
    # so the measuring pass sees what the drawing pass draws (the port does the same)
    if disp.endswith("flex") or disp.endswith("grid"):
        for k in b.kids:
            if k.text is None:
                k.inline = False
    else:
        b.kids = [split_inline(k) if holds_block(k) else k for k in b.kids]
    return b


def holds_block(k):
    """layout.rs holds_block: an inline element with a block among its children."""
    return k.text is None and k.inline and not k.atomic and any(g.text is None and not g.inline and not out_of_flow(g) for g in k.kids)


def split_inline(k):
    """layout.rs split_inline: an inline element with a block in it, as a browser splits it: a block
    of its own whose words before, between and after its blocks keep its look."""
    if out_of_flow(k):
        k.inline = False
        return k
    out = Box(k.el, anon_style(k.st))
    words = []

    def line():
        if any(w_.text is None or w_.text.strip() for w_ in words):
            st = dict((n_, x_) for n_, x_ in k.st.items() if n_ not in ("fade", "position"))
            piece = Box(v._El(k.el.tag, {}, None), st)
            piece.inline = True
            piece.kids = list(words)
            out.kids.append(piece)
        del words[:]
    for g in k.kids:
        if g.text is None and not g.inline and not out_of_flow(g):
            line()
            out.kids.append(g)
        else:
            words.append(g)
    line()
    for key in ("fade", "position", "pos-top", "pos-right", "pos-bottom", "pos-left", "z"):
        if key in k.st:
            out.st[key] = k.st[key]
    return out


def sin_cos_deg(d):
    """layout.rs sin_cos_deg: sin and cos of an angle in degrees, exact at the quarter turns."""
    m = d % 360.0
    if m == 0.0:
        return 0.0, 1.0
    if m == 90.0:
        return 1.0, 0.0
    if m == 180.0:
        return 0.0, -1.0
    if m == 270.0:
        return -1.0, 0.0
    r = m * math.pi / 180.0
    return math.sin(r), math.cos(r)


def grad_paint(g, wf, hf):
    """layout.rs grad_paint: a gradient layer as the canvas paints it, for a tile (or a box) wf by
    hf; None where there is nothing to paint."""
    s = sc()

    def at(l, of):
        if l[0] == "c":
            return of * l[2] / 100.0 + l[1] * s
        return of * l[1] / 100.0 if l[0] == "p" else l[1] * s
    gp = {"radial": False, "sin": 0.0, "cos": 1.0, "len": 1.0, "cx": 0.0, "cy": 0.0, "rx": 1.0, "ry": 1.0, "repeating": g["repeating"], "stops": []}
    if g["radial"] is None:
        d = g["dir"]
        if d[0] == "deg":
            sn, cs = sin_cos_deg(d[1])
        else:
            dd = math.sqrt(hf * hf + wf * wf)
            sn, cs = d[1] * hf / dd, -d[2] * wf / dd
        gp["sin"], gp["cos"] = sn, cs
        gp["len"] = abs(wf * sn) + abs(hf * cs)
        if gp["len"] <= 0.0:
            return None
        ray = gp["len"]
    else:
        circle, size, ax, ay = g["radial"]
        gp["radial"] = True
        gp["cx"], gp["cy"] = at(ax, wf), at(ay, hf)
        l_, rt, t_, b_ = abs(gp["cx"]), abs(wf - gp["cx"]), abs(gp["cy"]), abs(hf - gp["cy"])

        def corner(cx_, cy_):
            if circle:
                m_ = math.sqrt(cx_ * cx_ + cy_ * cy_)
                return m_, m_
            return cx_ * math.sqrt(2.0), cy_ * math.sqrt(2.0)
        if size == "cs":
            rx, ry = (min(l_, rt, t_, b_),) * 2 if circle else (min(l_, rt), min(t_, b_))
        elif size == "fs":
            rx, ry = (max(l_, rt, t_, b_),) * 2 if circle else (max(l_, rt), max(t_, b_))
        elif size == "cc":
            rx, ry = corner(min(l_, rt), min(t_, b_))
        elif size == "fc":
            rx, ry = corner(max(l_, rt), max(t_, b_))
        else:
            rx, ry = (at(size[1], wf),) * 2 if circle else (at(size[1], wf), at(size[2], hf))
        if rx <= 0.0 or ry <= 0.0:
            return None
        gp["rx"], gp["ry"] = rx, ry
        ray = rx
    n = len(g["stops"])
    def stop_at(p):
        if p is None:
            return None
        if p[0] == "c":
            return p[2] / 100.0 + p[1] * s / ray
        return p[1] / 100.0 if p[0] == "p" else p[1] * s / ray
    pos = [stop_at(p) for _c, p in g["stops"]]
    if pos[0] is None:
        pos[0] = 0.0
    if pos[n - 1] is None:
        pos[n - 1] = 1.0
    most = -sys.float_info.max
    for k in range(n):
        if pos[k] is not None:
            if pos[k] < most:
                pos[k] = most
            most = max(most, pos[k])
    i = 0
    while i < n:
        if pos[i] is None:
            a = i - 1
            b = i
            while pos[b] is None:
                b += 1
            pa, pb = pos[a], pos[b]
            for k in range(i, b):
                pos[k] = pa + (pb - pa) * (k - a) / (b - a)
            i = b
        else:
            i += 1
    gp["stops"] = [(pos[k], (c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3])) for k, (c, _p) in enumerate(g["stops"])]
    return gp


def bg_tiles(g, area, own):
    """layout.rs bg_tiles: a layer laid out in its positioning area: (tw, th, ox, oy, step across,
    step down), each step None (no repeat) or (distance, how many or None); None where the tile
    has no size."""
    ax, ay, aw, ah = area
    if not (aw > 0.0 and ah > 0.0):
        return None
    s = sc()

    def ln(l, of):
        if l[0] == "c":
            return of * l[2] / 100.0 + l[1] * s
        return of * l[1] / 100.0 if l[0] == "p" else l[1] * s
    if own is not None and not (own[0] > 0.0 and own[1] > 0.0):
        own = None
    ratio = own[0] / own[1] if own is not None else None
    if g["fit"] in (1, 2):
        if own is not None:
            iw, ih = own
            k = min(aw / iw, ah / ih) if g["fit"] == 1 else max(aw / iw, ah / ih)
            tw, th = iw * k, ih * k
        else:
            tw, th = aw, ah
    else:
        gw, gh = g["w"], g["h"]
        if gw is not None and gh is not None:
            tw, th = ln(gw, aw), ln(gh, ah)
        elif gw is not None:
            tw = ln(gw, aw)
            th = tw / ratio if ratio is not None else ah
        elif gh is not None:
            th = ln(gh, ah)
            tw = th * ratio if ratio is not None else aw
        else:
            tw, th = own if own is not None else (aw, ah)
    if not (tw > 0.0 and th > 0.0):
        return None
    repx, repy = g["rep"]
    if repx == 2:
        nw = aw / max(round_away(aw / tw), 1.0)
        if repy != 2 and g["fit"] == 0 and g["h"] is None:
            th *= nw / tw
        tw = nw
    if repy == 2:
        nh = ah / max(round_away(ah / th), 1.0)
        if repx != 2 and g["fit"] == 0 and g["w"] is None:
            tw *= nh / th
        th = nh

    def place(a, room, tile):
        off = ln(a[1], room - tile)
        return room - tile - off if a[0] else off
    ox = ax + place(g["x"], aw, tw)
    oy = ay + place(g["y"], ah, th)

    def step(rep_, room, tile, o, start):
        if rep_ == 1:
            return None, o
        if rep_ == 3:
            n = math.floor(room / tile)
            if n >= 2.0:
                return (tile + (room - n * tile) / (n - 1.0), int(n)), start
            return None, o
        return (tile, None), o
    rx, ox = step(repx, aw, tw, ox, ax)
    ry, oy = step(repy, ah, th, oy, ay)
    return (tw, th, ox, oy, rx, ry)


def round_away(v):
    """Rust's f64 round: halves away from zero."""
    return math.floor(v + 0.5) if v >= 0 else -math.floor(-v + 0.5)


def bg_areas(g, b):
    """layout.rs bg_areas: a layer's positioning area (the screen at the page's top for one fixed
    to it) and painting area, each (x, y, w, h, r)."""
    origin = b["view"] if g["fixed"] else (b["border"] if g["origin"] == 1 else (b["content"] if g["origin"] == 2 else b["pad"]))
    clip = b["content"] if g["clip"] == 2 else b["pad"]
    return origin, clip


def paint_grad(cx, st, g, b):
    """layout.rs paint_grad: one gradient layer of a box, over its whole padding box where its
    size, place and repeat leave it so, else in tiles."""
    geos = st.get("bg-geo") or []
    geo = geos[g["layer"]] if g["layer"] < len(geos) else v.BG_GEO
    whole = (geo["fit"] == 0 and geo["w"] is None and geo["h"] is None and geo["origin"] == 0 and geo["clip"] != 2 and not geo["fixed"]
             and geo["rep"][0] != 3 and geo["rep"][1] != 3 and geo["x"] == (False, ("p", 0.0)) and geo["y"] == (False, ("p", 0.0)))
    if whole:
        x, y, w, h, r = b["pad"]
        if w <= 0 or h <= 0:
            return
        gp = grad_paint(g, float(w), float(h))
        if gp is not None:
            cx.cv.gradient(x, y, w, h, r, gp)
        return
    o, c = bg_areas(geo, b)
    t = bg_tiles(geo, (float(o[0]), float(o[1]), float(o[2]), float(o[3])), None)
    if t is None:
        return
    gp = grad_paint(g, t[0], t[1])
    if gp is None:
        return
    # one tile over all of the painting area it reaches: drawn once, from the whole pixel
    # nearest its corner; else tiled as Chrome tiles a gradient (layout.rs paint_grad)

    def covers(o_, size, rep, lo, ln):
        return rep is None or (o_ <= lo + 1e-6 and o_ + size >= (lo + ln) - 1e-6)
    if covers(t[2], t[0], t[4], c[0], c[2]) and covers(t[3], t[1], t[5], c[1], c[3]):
        sx, sy = math.floor(t[2] + 0.5), math.floor(t[3] + 0.5)
        cx.cv.gradient_tiles(c[0], c[1], c[2], c[3], c[4], gp, (sx, sy, t[0], t[1]), (None, None))
    else:
        cx.cv.gradient_bitmap(c[0], c[1], c[2], c[3], c[4], gp, (t[2], t[3], t[0], t[1]), (t[4], t[5]))


def paint_grads(cx, st, b):
    """layout.rs paint_layers (its gradients): a box's gradient layers, the bottom one first."""
    for g in reversed(st["grads"]):
        paint_grad(cx, st, g, b)


def pseudo_box(ps):
    """The box a ::before or ::after generates (layout.rs pseudo_box): a span of its own style
    holding the text its content gives."""
    text = ps.get("gen") or ""
    disp = ps.get("display") or "inline"
    if disp == "none":
        return None
    inner = {"inline-flex": "flex", "inline-grid": "grid", "inline-table": "table"}.get(disp)
    st = dict(ps, display=inner) if inner else ps
    b = Box(v._El("span", {}, None), st)
    b.inline = disp.startswith("inline")
    b.atomic = disp == "inline-block" or inner is not None
    if text:
        t = Box(None, st)
        t.text = text
        t.inline = True
        b.kids.append(t)
    return b


def spare_top(b, spare):
    """How far down a box's content starts when the box is `spare` px taller than it: half for
    a button's label and a one-line field's text (a browser sets them in the middle), by
    justify-content for a flex column; else 0."""
    st = b.st
    tag = b.el.tag if b.el is not None else ""
    typ = (b.el.a.get("type") or "text").lower() if b.el is not None else ""
    if tag in ("button", "select") or (tag == "input" and typ not in ("checkbox", "radio", "range", "file", "image", "hidden")):
        return spare // 2
    if (st.get("display") or "") == "flex" and st.get("flex-direction", "row").startswith("column"):
        j = st.get("justify-content", "flex-start")
        if j == "center":
            return spare // 2
        if j in ("flex-end", "end"):
            return spare
    if (st.get("display") or "") == "table-cell":
        # a cell in a taller row: its content where its vertical-align puts it
        va = st.get("valign") or ""
        if va == "middle":
            return spare // 2
        if va in ("bottom", "text-bottom"):
            return spare
    return 0


def disp_of(b):
    return b.st.get("display") or ""


def collapses_through(b):
    """layout.rs collapses_through: an empty plain block whose top and bottom margins meet."""
    return (disp_of(b) in ("", "block", "list-item") and not b.st.get("ovx") and not b.st.get("ovy")
            and b.el is not None and b.el.tag not in ("input", "select", "textarea", "img", "svg", "canvas", "video", "audio", "iframe", "hr")
            and all(out_of_flow(k) or (k.text is not None and not k.text.strip()) for k in b.kids))


def span_attr(b, k):
    try:
        return max(0, int((b.el.a.get(k) or "1").strip())) if b.el is not None else 1
    except ValueError:
        return 1


class TCell(object):
    """One cell of a table's grid: its box, the row and column it starts at, its spans."""
    __slots__ = ("b", "row", "col", "cs", "rs")

    def __init__(self, b, row, col, cs, rs):
        self.b, self.row, self.col, self.cs, self.rs = b, row, col, cs, rs


def table_grid(b):
    """A table's rows in drawing order (header groups first, footer groups last) as (row box or
    None, group box or None), its captions, its cells on the grid (colspan, rowspan; a rowspan
    of 0 runs to the last row), and its column count (layout.rs table_grid)."""
    head, body, foot, caps = [], [], [], []

    def cells_of(r):
        return [k for k in r.kids if k.text is None and not out_of_flow(k) and not disp_of(k).startswith("table-column")]

    def rows_of(g, kids, out):
        loose = []
        for k in kids:
            if k.text is not None or out_of_flow(k) or disp_of(k).startswith("table-column"):
                continue
            if disp_of(k) == "table-row":
                if loose:
                    out.append((None, g, loose))
                    loose = []
                out.append((k, g, cells_of(k)))
            else:
                loose.append(k)
        if loose:
            out.append((None, g, loose))
    loose = []
    for k in b.kids:
        if k.text is not None or out_of_flow(k):
            continue
        d = disp_of(k)
        if d == "table-caption":
            caps.append(k)
            continue
        if d.startswith("table-column"):
            continue
        if d in ("table-header-group", "table-footer-group", "table-row-group", "table-row") and loose:
            body.append((None, None, loose))
            loose = []
        if d == "table-header-group":
            rows_of(k, k.kids, head)
        elif d == "table-footer-group":
            rows_of(k, k.kids, foot)
        elif d == "table-row-group":
            rows_of(k, k.kids, body)
        elif d == "table-row":
            body.append((k, None, cells_of(k)))
        else:
            loose.append(k)
    if loose:
        body.append((None, None, loose))
    rows = head + body + foot
    n = len(rows)
    taken = [[] for _ in range(n)]
    cells, ncols = [], 0
    for ri, (_r, _g, cs) in enumerate(rows):
        col = 0
        for c in cs:
            while col < len(taken[ri]) and taken[ri][col]:
                col += 1
            span = min(1000, max(1, span_attr(c, "colspan")))
            rs0 = span_attr(c, "rowspan")
            rs = n - ri if rs0 == 0 else max(1, min(rs0, n - ri))
            for r in range(ri, ri + rs):
                if len(taken[r]) < col + span:
                    taken[r].extend([False] * (col + span - len(taken[r])))
                for q in range(col, col + span):
                    taken[r][q] = True
            cells.append(TCell(c, ri, col, span, rs))
            col += span
            ncols = max(ncols, col)
    return [(r, g) for r, g, _ in rows], cells, ncols, caps


def share(total, weights):
    """total shared out in whole panel px by weight (all alike when every weight is 0), the
    parts adding up to the total exactly (layout.rs share)."""
    n = len(weights)
    if n == 0:
        return []
    ws = [1] * n if all(w <= 0 for w in weights) else [max(0, w) for w in weights]
    tot = sum(ws)
    out, acc, prev = [], 0, 0
    for w in ws:
        acc += w
        cur = total * acc // tot
        out.append(cur - prev)
        prev = cur
    return out


def bw_px(z):
    """A border width in panel px as a browser snaps it: whole device pixels, rounded down (a
    hairline still one pixel) (layout.rs bw_px)."""
    x = z * sc()
    return 0 if x <= 0 else (1 if x < 1 else int(math.floor(x)))


def cell_borders(b):
    bw = b.st.get("border4") or [0, 0, 0, 0]
    return [bw_px(z) for z in bw]


def native_mark_of(b):
    """Whether the browser paints this box as a checkbox (False) or a radio button (True): an
    input of either type whose appearance is not none; else None (layout.rs)."""
    if b.el is None or b.el.tag != "input" or b.st.get("app-none"):
        return None
    typ = (b.el.a.get("type") or "").strip().lower()
    return True if typ == "radio" else (False if typ == "checkbox" else None)


def rel_lum(c):
    """How light a colour is to the eye (WCAG relative luminance, as Chromium works it out)."""
    def ch(v):
        v = max(0, min(255, int(v))) / 255.0
        return v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4
    return 0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])


def contrast(a, b):
    la, lb = rel_lum(a), rel_lum(b)
    return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)


def check_pts(p, hw):
    """The outline of a stroke along three points, its ends cut square and its corner pointed
    (Skia's defaults: butt caps, miter joins), hw either side (layout.rs)."""
    def side(a, b):
        dx, dy = b[0] - a[0], b[1] - a[1]
        ln = math.sqrt(dx * dx + dy * dy)
        return (-dy / ln * hw, dx / ln * hw)
    n1, n2 = side(p[0], p[1]), side(p[1], p[2])
    d1, d2 = (p[1][0] - p[0][0], p[1][1] - p[0][1]), (p[2][0] - p[1][0], p[2][1] - p[1][1])

    def meet(k):
        px, py = p[0][0] + k * n1[0], p[0][1] + k * n1[1]
        qx, qy = p[1][0] + k * n2[0], p[1][1] + k * n2[1]
        t_ = ((qx - px) * d2[1] - (qy - py) * d2[0]) / (d1[0] * d2[1] - d1[1] * d2[0])
        return (px + d1[0] * t_, py + d1[1] * t_)
    return [(p[0][0] + n1[0], p[0][1] + n1[1]), meet(1.0), (p[2][0] + n2[0], p[2][1] + n2[1]), (p[2][0] - n2[0], p[2][1] - n2[1]), meet(-1.0), (p[0][0] - n1[0], p[0][1] - n1[1])]


def native_mark(cv, x, y, w, h, radio, checked, off, accent, scheme_dark=False):
    """A checkbox or a radio button as Chromium paints it in its box (device px): its own face,
    edge and mark, whatever the page says of the box's background and border (layout.rs
    native_mark, measured against Chromium 153 at the panel's scale)."""
    z = sc()
    uw, uh = math.floor(float(w) / z + 1e-6), math.floor(float(h) / z + 1e-6)
    s = float(min(uw, uh))
    if s <= 0.0:
        return
    ox, oy = float(x) + (uw - s) / 2.0 * z, float(y) + (uh - s) / 2.0 * z
    bx = (x - 1, y - 1, w + 2, h + 2)

    def fill(poly, c):
        rgb = tuple(max(0, min(255, int(v))) for v in c[0])
        SVG.Svg._fill(cv, [poly], rgb, c[1], bx[0], bx[1], bx[2], bx[3])

    def sq(inset, rad):
        return SVG.rrect_pts(ox + inset * z, oy + inset * z, (s - 2.0 * inset) * z, (s - 2.0 * inset) * z, rad * z)
    if not scheme_dark:
        edge = ((118, 118, 118), 77.0 / 255.0 if off else 1.0)
    else:
        edge = ((98, 98, 98), 1.0) if off else ((133, 133, 133), 1.0)
    if s <= 2.0:
        fill(sq(0.0, 0.0), edge)  # too small for more: the square in the edge's colour
        return
    acc = ((accent[0], accent[1], accent[2]), max(0.0, min(1.0, accent[3]))) if accent is not None else None
    if scheme_dark:
        light = checked and not off and acc is not None and contrast(acc[0], (59, 59, 59)) < 3.0
        face = ((255, 255, 255) if light else (59, 59, 59), 1.0)
    elif off:
        face = ((255, 255, 255), 153.0 / 255.0)
    elif checked and acc is not None and contrast(acc[0], (255, 255, 255)) < 3.0:
        face = ((59, 59, 59), 1.0)
    else:
        face = ((255, 255, 255), 1.0)
    if not scheme_dark:
        ink = ((118, 118, 118), 77.0 / 255.0) if off else (acc if acc is not None else ((0, 117, 255), 1.0))
    else:
        ink = ((117, 117, 117), 1.0) if off else (acc if acc is not None else ((153, 200, 255), 1.0))
    r = s / 2.0 if radio else 2.0
    if off and not scheme_dark:
        fill(sq(0.2, r), ((169, 169, 169), 51.0 / 255.0))
    fill(sq(0.2, r), face)
    if radio or not checked:
        rb = min(r, (s - 1.0) / 2.0)
        fill(SVG.ring_pts(sq(0.0, rb + 0.5), sq(1.0, max(rb - 0.5, 0.0))), ink if checked else edge)
    if checked and radio:
        fill(sq(0.2 * s, r), ink)
    elif checked:
        fill(sq(0.0, r), ink)
        k = s * z
        fill(check_pts([(ox + 0.2 * k, oy + 0.5 * k), (ox + 0.4 * k, oy + 0.7 * k), (ox + 0.8 * k, oy + 0.2 * k)], 0.08 * k), face)


def control_style(el, st):
    """A form control's style: the page's where it set it, the browser's own otherwise
    (13.3 px text, a 1 px grey border, small padding, white fields, grey buttons)."""
    st = dict(st)
    tag = el.tag
    typ = (el.a.get("type") or "text").lower()
    if not st.get("fs-own"):
        st["font-size"] = UA_CONTROL_PX
    if tag in ("img", "svg", "canvas", "audio"):
        st.pop("font-size", None) if not st.get("fs-own") else None
        st["font-size"] = st.get("font-size", v.ROOT_PX)
        return st
    if typ in ("checkbox", "radio"):
        if not st.get("margin-set"):
            # a browser's: 3px 3px 3px 4px round a checkbox, 3px 3px 0 5px round a radio button
            st["margin4"] = [3.0, 3.0, 0.0, 5.0] if typ == "radio" else [3.0, 3.0, 3.0, 4.0]
            st["margin-set"] = True
        st["border-box"] = True
        if st.get("app-none"):
            # appearance: none: a box as the page styles it, no size of its own (layout.rs)
            st.setdefault("width", 0.0)
            st.setdefault("height", 0.0)
            return st
        # the browser's box, 13 px across; it paints the control in it itself (native_mark),
        # whatever background, border or corners the page gives the box (layout.rs)
        st.setdefault("width", 13.0)
        st.setdefault("height", 13.0)
        st["padding4"] = [0.0, 0.0, 0.0, 0.0]
        st["border4"] = [0.0, 0.0, 0.0, 0.0]
        for k in ("bd", "bd4", "r", "rp", "bg", "bga", "grads", "ishadows", "bg-geo"):
            st.pop(k, None)
        return st
    # a browser's button and field border is 2 px, drawn as a 1 px edge: the other pixel is
    # padding here, so the box is the browser's size (a select's and a text area's is 1 px)
    thin = not st.get("border-set") and tag not in ("select", "textarea")
    # a disabled control is greyed as a browser greys it: its own edge and face see-through
    # (the colours Chromium paints them with), and a select faded as a whole besides (layout.rs)
    off = "disabled" in el.a
    button = tag == "button" or typ in ("submit", "button", "reset")
    if off and tag == "select" and not st.get("fade"):
        st["fade"] = 77
    if not st.get("border-set"):
        st["border4"] = [1.0, 1.0, 1.0, 1.0]
        # (dark: the browser's dark colours, a dark button's edge its face) (layout.rs)
        if not st.get("dark"):
            st["bd"] = (118, 118, 118, 1.0) if not off else ((169, 169, 169, 0.49) if button else (196, 196, 196, 0.75))
        elif button:
            st["bd"] = (107, 107, 107, 0.27) if off else (107, 107, 107, 1.0)
        else:
            st["bd"] = (98, 98, 98, 1.0) if off else (133, 133, 133, 1.0)
        st.setdefault("r", 2)
    if not st.get("padding-set"):
        if tag == "button" or typ in ("submit", "button", "reset"):
            st["padding4"] = [1.0, 6.0, 1.0, 6.0]
        elif tag == "textarea":
            st["padding4"] = [2.0, 2.0, 2.0, 2.0]
        elif tag == "select":
            st["padding4"] = [0.0, 0.0, 0.0, 0.0]  # its room round its words is its own (select_room)
        else:
            st["padding4"] = [1.0, 2.0, 1.0, 2.0]
    if thin:
        # the rest of the 2 px border as padding: the border on the screen less its 1 px edge
        rest = (bw_px(2.0) - 1) / sc()
        st["padding4"] = [z + rest if not isinstance(z, tuple) else z for z in st["padding4"]]
    if not st.get("bg") and not st.get("bg-none"):
        if st.get("dark"):
            face = ((107, 107, 107, 0.27) if off else (107, 107, 107, 1.0)) if button else (59, 59, 59, 1.0)
        elif off:
            face = (216, 216, 216, 0.44) if button else (245, 245, 245, 0.68)
        else:
            face = (239, 239, 239, 1.0) if button else (255, 255, 255, 1.0)
        st["bg"] = face
        # what its words stand on (a see-through colour of theirs is mixed with it)
        st["bg_eff"] = v._over(face, st.get("bg_eff", (0, 0, 0, 1.0))) if face[3] < 1.0 else face
    if tag == "button" or typ in ("submit", "button", "reset"):
        st.setdefault("text-align", "center")
    st["margin-set"] = st.get("margin-set", True)
    return st


def control_text(el):
    """What a control shows: its value, else its placeholder (dimmed), a select's chosen option,
    a button input's label. Returns (text, is_placeholder)."""
    tag = el.tag
    typ = (el.a.get("type") or "text").lower()
    if tag == "select":
        opts = [o for o in v._walk(el) if o.tag == "option"]
        pick = next((o for o in opts if "selected" in o.a), opts[0] if opts else None)
        return ((v._text(pick) if pick is not None else "") + "  \u25be", False)
    if tag == "textarea":
        t = v._text(el)
        return (t, False) if t.strip() else (el.a.get("placeholder") or "", True)
    if typ in ("submit", "button", "reset"):
        return (el.a.get("value") or {"submit": "Submit", "reset": "Reset"}.get(typ, ""), False)
    if typ == "password" and el.a.get("value"):
        return ("\u2022" * len(el.a["value"]), False)
    if el.a.get("value"):
        return (el.a["value"], False)
    return (el.a.get("placeholder") or "", True)


POSITIONED = ("relative", "absolute", "fixed", "sticky")


def canvas_size(el):
    """A canvas's own size in CSS px from its width and height attributes (300 by 150 when not
    given or not a number)."""
    def num(k, d):
        m = re.match(r"\s*([0-9]+(?:\.[0-9]+)?)", el.a.get(k) or "")
        return max(1.0, float(m.group(1))) if m else d
    return num("width", 300.0), num("height", 150.0)


I64_MAX = (1 << 63) - 1
_I32_RE = re.compile(r"[+-]?[0-9]+", re.ASCII)
_USIZE_RE = re.compile(r"\+?[0-9]+", re.ASCII)


def _as_i64(x):
    """Rust's `as i64` of a float: cut toward zero, held to i64's range (NaN: 0)."""
    if x != x:
        return 0
    if x >= 9.223372036854775807e18:
        return I64_MAX
    if x <= -9.223372036854775808e18:
        return -I64_MAX - 1
    return int(x)


def _parse_i32(t):
    """Rust's str::parse::<i32>(): a sign and digits only; None when not that or out of range."""
    if not _I32_RE.fullmatch(t):
        return None
    k = int(t)
    return k if -(1 << 31) <= k < (1 << 31) else None


def grid_tokens(tpl):
    """layout.rs grid_tokens: a grid template's tracks, one word each: repeat(N, ...) written out
    N times, minmax(...) kept whole (lowercase)."""
    t = (tpl or "").strip().lower()
    out = []
    i, n = 0, len(t)
    while i < n:
        if t[i].isspace():
            i += 1
            continue
        # a word, up to the white space after it outside brackets
        j, depth = i, 0
        while j < n and (depth > 0 or not t[j].isspace()):
            if t[j] == "(":
                depth += 1
            elif t[j] == ")":
                depth -= 1
            j += 1
        word = t[i:j]
        if word.startswith("repeat(") and len(word) > 7 and word.endswith(")"):
            inner = word[7:-1]
            if "," in inner:
                k, rest = inner.split(",", 1)
                k = k.strip()
                if _USIZE_RE.fullmatch(k) and int(k) < (1 << 64):
                    one = grid_tokens(rest)
                    out.extend(one * min(int(k), 1000))
                    i = j
                    continue
        out.append(word)
        i = j
    return out


def grid_row_tracks(tpl, avail):
    """layout.rs grid_row_tracks: a grid's rows as written (grid-template-rows): the least and
    the most each may be (64ths of a panel px): a length both; minmax(a, b) its two; auto, fr and
    the content keywords nothing; a percentage of the grid's own height, if it has one."""
    def len64(t):
        t = t.strip()
        if t.endswith("%"):
            if avail is None:
                return None
            try:
                p = float(t[:-1].strip())
            except ValueError:
                return None
            return _as_i64(avail * 64.0 * p / 100.0)
        if t.endswith("fr") or t == "auto" or t.endswith("content"):
            return None
        l_ = v._length(t, v.ROOT_PX, 0)
        return None if l_ is None else _as_i64(l_ * sc() * 64.0)
    out = []
    for tok in grid_tokens(tpl):
        if tok.startswith("minmax(") and len(tok) > 7 and tok.endswith(")"):
            inner = tok[7:-1]
            lo, sep, hi = inner.partition(",")
            if not sep:
                lo, hi = inner, ""
            lo64 = len64(lo)
            lo64 = 0 if lo64 is None else lo64
            hi64 = len64(hi)
            out.append((lo64, max(I64_MAX if hi64 is None else hi64, lo64)))
        else:
            v64 = len64(tok)
            out.append((v64, v64) if v64 is not None else (0, I64_MAX))
    return out


def grid_fixed_cols(tpl):
    """layout.rs grid_fixed_cols: a grid's columns when every one is a length: their widths;
    else None (they share what the grid is given)."""
    toks = grid_tokens(tpl)
    if not toks:
        return None
    out = []
    for t in toks:
        if t.endswith("%") or t.endswith("fr") or "(" in t or t == "auto":
            return None
        l_ = v._length(t, v.ROOT_PX, 0)
        if l_ is None:
            return None
        out.append(int(round(l_ * sc())))
    return out


def grid_row_of(st):
    """layout.rs grid_row_of: the row a grid item is put on (grid-row, or its start: a line
    number, then "/ span N" or "/ end"): (first row from 0, rows it spans); None when the flow
    places it."""
    spec = st.get("grid-row")
    if spec is None:
        return None
    if "/" in spec:
        a, b = spec.split("/", 1)
        a, b = a.strip(), b.strip()
    else:
        a, b = spec.strip(), None
    start = _parse_i32(a)
    if start is None or start < 1:
        return None
    if b is None:
        span = 1
    elif b.startswith("span"):
        sp = _parse_i32(b[4:].strip())
        span = max(1 if sp is None else sp, 1)
    else:
        e = _parse_i32(b)
        span = 1 if e is None else max(e - start, 1)
    return start - 1, min(span, 1000)


def grid_side(v_):
    """layout.rs grid_side: a grid item's alignment as a number: 0 stretch (normal, and anything
    else), 1 center, 2 start, 3 end."""
    v_ = v_ or ""
    if v_ == "center":
        return 1
    if v_ in ("start", "flex-start", "self-start", "left", "baseline"):
        return 2
    if v_ in ("end", "flex-end", "self-end", "right"):
        return 3
    return 0


ANON_KEEPS = ("vars", "fs_set", "bg_eff", "font-size", "font-weight", "text-transform", "text-align", "visibility", "color", "inert", "nowrap", "ws", "wrap_any",
              "collapse", "spacing", "caption-bottom", "ff", "italic", "ls", "deco", "deco-c", "line-height", "lh-f", "lst")


def anon_style(pst):
    """The style of the box the layout makes for loose text in a flex row: what text inherits
    from the box around it (its font, colour, spacing, wrapping) and nothing of that box's own:
    not its size limits (a button's 44px least height made its label's box that tall again
    inside it), its place, its flex or its clipping (layout.rs anon_box)."""
    st = dict((k, pst[k]) for k in ANON_KEEPS if k in pst)
    st.update({"display": "block", "margin4": [0, 0, 0, 0], "padding4": [0, 0, 0, 0], "border4": [0, 0, 0, 0]})
    return st


def flex_groups(b):
    """A flex container's items for measuring, as flex() makes them: each element child on its
    own (inline or not), each run of loose text together, the white space between them and
    what is out of the flow left out."""
    out, pending = [], []
    for k in b.kids:
        if out_of_flow(k):
            continue
        if k.text is not None:
            if k.text.strip():
                pending.append(k)
            continue
        if pending:
            out.append(pending)
            pending = []
        out.append([k])
    if pending:
        out.append(pending)
    return out


def out_of_flow(b):
    """Taken out of the flow (position: absolute or fixed): it takes no space where it is written."""
    return b.text is None and b.st.get("position") in ("absolute", "fixed")


def lh64(st):
    """Line height in 64ths of a panel px (0: the font's own) (layout.rs lh64): a length to the
    nearest 64th; a number times the font size in 64ths, rounded down, as Chromium keeps it."""
    if st.get("line-height") is None:
        return 0
    if st.get("lh-f") is not None:
        return max(0, int(math.floor(fz_of(st) * st["lh-f"])))
    return max(0, int(round(st["line-height"] * sc() * 64.0)))


# the list markers written as words (numbers, letters): the rest are symbols (layout.rs LIST_WORDS)
LIST_WORDS = ("decimal", "decimal-leading-zero", "lower-alpha", "lower-latin", "upper-alpha", "upper-latin", "lower-roman", "upper-roman")


def list_marker(kind, n):
    """A list item's marker as a browser writes it (the symbol or number and a space after it),
    or None (layout.rs list_marker)."""
    def alpha(n, upper):
        if n <= 0:
            return str(n)
        out = []
        while n > 0:
            n -= 1
            c = chr(ord("a") + n % 26)
            out.append(c.upper() if upper else c)
            n //= 26
        return "".join(reversed(out))

    def roman(n, upper):
        if n <= 0 or n >= 4000:
            return str(n)
        out = ""
        for val, sym in ((1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"),
                         (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")):
            while n >= val:
                out += sym
                n -= val
        return out.upper() if upper else out
    if kind == "none":
        return None
    if kind == "circle":
        return "\u25e6 "
    if kind == "square":
        return "\u25aa "
    if kind == "decimal":
        return "%d. " % n
    if kind == "decimal-leading-zero":
        return ("0%d. " % n) if 0 <= n < 10 else ("%d. " % n)
    if kind in ("lower-alpha", "lower-latin"):
        return alpha(n, False) + ". "
    if kind in ("upper-alpha", "upper-latin"):
        return alpha(n, True) + ". "
    if kind == "lower-roman":
        return roman(n, False) + ". "
    if kind == "upper-roman":
        return roman(n, True) + ". "
    return "\u2022 "


def ls64(st):
    """Letter-spacing in 64ths of a panel px (layout.rs ls64)."""
    return int(round(st["ls"] * sc() * 64.0)) if st.get("ls") is not None else 0


def run_style(fonts, rst):
    """The face a run is drawn with (layout.rs Run::style)."""
    kind = M.kind_for(rst.get("fw", 400) >= 600, rst.get("ff", 0), bool(rst.get("it")))
    return M.fr_style(fonts, kind, rst.get("fz", 21 * 64))


def fz_of(st, dflt=None):
    """layout.rs fz_of: a box's font size in 64ths of a px, its CSS size at the screen's scale,
    as a browser sets text (not rounded to a pixel)."""
    return max(64, int(round(st.get("font-size", v.ROOT_PX if dflt is None else dflt) * sc() * 64.0)))


def corner_r(st, w, h):
    """A box's corner radius in panel px, for a box w by h: its length (scaled as every length
    is), or its percentage of the box's shorter side (half: a circle of a square)."""
    if st.get("rp"):
        return (max(min(w, h), 0) * st["rp"] + 50) // 100
    return int(round(st["r"] * sc())) if st.get("r") else 0


def deco_of(b):
    """An inline element's own box among its words (layout.rs Deco::of): its edges before its
    first word and after its last, its background, border and padding above and below, its
    face; None for a plain span."""
    if b.el is None or not b.inline or b.atomic:
        return None
    st = b.st

    def ln(z):  # lengths in px only (a percentage of the line has nothing to be of here)
        return 0 if (isinstance(z, tuple) or z in ("auto", None)) else int(round(float(z) * sc()))
    bw = [bw_px(z) for z in (st.get("border4") or [0.0, 0.0, 0.0, 0.0])]
    m4 = st.get("margin4") or [0.0, 0.0, 0.0, 0.0]
    p4 = st.get("padding4") or [0.0, 0.0, 0.0, 0.0]
    ml, mr, pl, pr, pt, pb = ln(m4[3]), ln(m4[1]), ln(p4[3]), ln(p4[1]), ln(p4[0]), ln(p4[2])
    bg = st.get("bg") if (st.get("bg") and st["bg"][3] > 0) else None
    bd = st.get("bd") if (st.get("bd") and st["bd"][3] > 0 and any(w > 0 for w in bw)) else None
    if bg is None and bd is None and not (ml or mr or pl or pr):
        return None
    if bd is not None and bd[3] < 1.0:
        bd = v._over(bd, st.get("bg_eff", (0, 0, 0, 1.0)))
    d = {"id": id(b), "pre": ml + bw[3] + pl, "post": pr + bw[1] + mr, "ml": ml, "mr": mr,
         "bw": bw if bd is not None else [0, 0, 0, 0], "r": int(round(st["r"] * sc())) if st.get("r") else 0,
         "pt": pt, "pb": pb, "fz": fz_of(st)}
    if bg is not None:
        d["bg"] = "#%02x%02x%02x" % (bg[0], bg[1], bg[2])
    if bd is not None:
        d["bd"] = "#%02x%02x%02x" % (bd[0], bd[1], bd[2])
    if st.get("font-weight", 400) >= 600:
        d["fw"] = 700
    if st.get("ff"):
        d["ff"] = st["ff"]
    if st.get("italic"):
        d["it"] = 1
    return d


def deco_edges(runs):
    """The inline element edges each run carries, in 64ths of a px (layout.rs deco_edges)."""
    out = [[0, 0] for _ in runs]
    first, last = {}, {}
    for i, r in enumerate(runs):
        d = r.get("dx")
        if d is not None and not r.get("br"):
            first.setdefault(d["id"], i)
            last[d["id"]] = i
    for i, r in enumerate(runs):
        d = r.get("dx")
        if d is not None:
            if first.get(d["id"]) == i:
                out[i][0] = d["pre"] * 64
            if last.get(d["id"]) == i:
                out[i][1] = d["post"] * 64
    return out


def runs_of(b, out, see=1.0, deco=None):
    """Inline content as rich-text runs: text with its element's size, weight and colour.
    see: how much of the words shows (1 all of it): what the faded inline boxes around them
    (opacity below 1) leave. deco: the nearest inline element round them with a box of its own."""
    if out_of_flow(b):
        return
    deco = deco_of(b) or deco
    if b.el is not None and b.inline and not b.atomic and b.st.get("fade"):
        see = see * (255 - b.st["fade"]) / 255.0
    if b.text is not None:
        st = b.st
        r = {"x": b.text, "st": {"fz": fz_of(st)}}
        if st.get("font-weight", 400) >= 600:
            r["st"]["fw"] = 700
        run_a = 255  # how solid its colour is (layout.rs Run.fa)
        if st.get("color"):
            # a see-through colour (rgba, or under a faded inline box): its words drawn
            # see-through over whatever is under them (layout.rs)
            c = st["color"]
            run_a = max(0, min(255, int(round(c[3] * see * 255.0))))
            r["st"]["fg"] = "#%02x%02x%02x" % (c[0], c[1], c[2])
            if run_a == 0:
                # wholly see-through: its words are not drawn, their shadows are (layout.rs)
                r["st"]["fa"] = 0
            elif run_a < 255:
                r["st"]["fa"] = run_a
        # family (1 mono, 2 serif), italic, letter-spacing (64ths of a panel px), the lines drawn
        # with the text (1 underline, 2 line-through, 4 overline) and their colour
        if st.get("ff"):
            r["st"]["ff"] = st["ff"]
        if st.get("italic"):
            r["st"]["it"] = 1
        ls = ls64(st)
        if ls:
            r["st"]["ls"] = ls
        if lh64(st):
            r["st"]["lq"] = lh64(st)
        if st.get("deco"):
            r["st"]["td"] = st["deco"]
            if st.get("deco-c"):
                c = st["deco-c"]
                r["st"]["dc"] = "#%02x%02x%02x" % (c[0], c[1], c[2])
        tt = st.get("text-transform")
        if tt == "uppercase":
            r["x"] = r["x"].upper()
        elif tt == "lowercase":
            r["x"] = r["x"].lower()
        if deco is not None:
            r["dx"] = deco
        if st.get("ws"):
            r["ws"] = st["ws"]
        if st.get("tsh"):
            # its text's shadows in 64ths of a panel px (layout.rs Run.tsh)
            r["tsh"] = [[int(round(t[0] * sc() * 64.0)), int(round(t[1] * sc() * 64.0)), max(0, int(round(t[2] * sc() * 64.0))),
                         ("#%02x%02x%02x" % (t[3][0], t[3][1], t[3][2])) if t[3] is not None else "",
                         max(0, min(255, int(round(t[3][3] * 255.0)))) if t[3] is not None else run_a] for t in st["tsh"]]
        out.append(r)
        return
    if b.el is not None and b.el.tag == "br":
        out.append({"x": "\n", "br": True})
        return
    had = len(out)
    for k in b.kids:
        runs_of(k, out, see, deco)
    if len(out) == had and b.el is not None and b.inline and not b.atomic:
        # an inline element with nothing in it: its face and line height still stand in its
        # line, and its box (when it has one to show) takes its place (layout.rs runs_in)
        st = b.st
        own = deco_of(b)
        boxed = own is not None and (own.get("pre", 0) > 0 or own.get("post", 0) > 0)
        r = {"x": "", "st": {"fz": fz_of(st), "sr": 2 if boxed else 1}}
        if st.get("font-weight", 400) >= 600:
            r["st"]["fw"] = 700
        if st.get("ff"):
            r["st"]["ff"] = st["ff"]
        if st.get("italic"):
            r["st"]["it"] = 1
        if lh64(st):
            r["st"]["lq"] = lh64(st)
        if deco is not None:
            r["dx"] = deco
        out.append(r)


WS = " \t\n\r\x0c"  # the white space that collapses (a non-breaking space does not)


def is_strut(r):
    """An empty inline element's run (layout.rs Run.strut): no words, its face and line height
    standing in its line."""
    return isinstance(r.get("st"), dict) and bool(r["st"].get("sr"))


def is_phantom(r):
    """An empty inline element's run with no box of its own across (layout.rs: strut and not
    boxed): a line of nothing else has no height."""
    return is_strut(r) and r["st"].get("sr") != 2


def normalise(runs):
    """Collapse white space across runs as a browser does; drop empty runs. A run that begins
    with white space keeps one space when the text before it did not end in one (the space
    after an inline element). A line break (br) stays as its own run; the text before it loses
    its trailing space and the text after it its leading one. Non-breaking spaces are kept, each
    as one space."""
    # white space a page keeps (white-space: pre, pre-wrap, pre-line): its line ends are line
    # breaks; pre and pre-wrap keep each space as it is (layout.rs normalise)
    kept = []
    for r in runs:
        if r.get("br") or isinstance(r.get("aw"), int) or (r.get("ws") or 0) < 2:
            kept.append(r)
            continue
        for i, seg in enumerate(r["x"].split("\n")):
            if i > 0:
                kept.append({"x": "\n", "br": True})
            seg = seg.rstrip("\r")
            if r["ws"] == 4:
                t = seg
            else:
                t, col = [], 0
                for ch in seg:
                    if ch == "\t":
                        n = 8 - col % 8
                        t.append("\xa0" * n)
                        col += n
                    elif ch in (" ", "\x0c", "\r"):
                        t.append("\xa0")
                        col += 1
                    else:
                        t.append(ch)
                        col += 1
                t = "".join(t)
            if t:
                kept.append(dict(r, x=t))
    runs = kept
    out, at_space = [], True

    def last_words():
        """Where the last run that is not an empty element is (None: there is none)."""
        for i in range(len(out) - 1, -1, -1):
            if not is_strut(out[i]):
                return i
        return None
    for r in runs:
        if is_strut(r):
            # an empty inline element: its place among the words, no white space of its own
            out.append(r)
            continue
        if r.get("br"):
            # the words before it (past any empty element) lose their trailing space
            i = last_words()
            if i is not None and not out[i].get("br") and out[i]["x"].endswith(" "):
                cut = out[i]["x"][:-1]
                if cut:
                    out[i] = dict(out[i], x=cut)
                else:
                    del out[i]
            out.append(r)
            at_space = True
            continue
        raw = r["x"]
        words = [w for w in re.split("[ \t\n\r\x0c]+", raw) if w]
        if words:
            t = " ".join(words)
            if raw[0] in WS and not at_space:
                t = " " + t
            if raw[-1] in WS:
                t += " "
        else:
            t = " " if (raw and not at_space) else ""
        if not t:
            continue
        at_space = t.endswith(" ")
        out.append(dict(r, x=t))
    # the last words (past any empty element at the end) lose their trailing space
    while True:
        i = last_words()
        if i is None or out[i].get("br") or out[i]["x"] != " ":
            break
        del out[i]
    i = last_words()
    if i is not None and not out[i].get("br"):
        out[i] = dict(out[i], x=out[i]["x"].rstrip(" ") or out[i]["x"])
    # only empty elements with no box across: no line at all (layout.rs)
    if all(is_phantom(r) for r in out):
        out = []
    # a non-breaking space a page writes is one space (white space kept by pre and pre-wrap
    # stays as it is: it neither breaks nor collapses)
    return [r if r.get("br") or r.get("ws") in (2, 3) or "\xa0" not in r["x"] else dict(r, x=r["x"].replace("\xa0", " ")) for r in out]


def run_lines(runs):
    """Normalised runs as the lines their line breaks (br) make. A break at the very end makes
    no empty last line, as in a browser."""
    lines, cur = [], []
    for r in runs:
        if r.get("br"):
            lines.append(cur)
            cur = []
        else:
            cur.append(r)
    # the last line, with only empty elements on it (none with a box across), is no line (one a
    # break ends stands on them) (layout.rs)
    if all(is_phantom(r) for r in cur):
        cur = []
    lines.append(cur)
    if len(lines) > 1 and not lines[-1]:
        lines.pop()
    return lines


def inline_pieces(pending):
    """A run of inline content as its pieces in order (layout.rs inline_pieces): an inline
    element holding an atomic box opens up, so each atomic box takes its own place among the
    words; its words keep how faded it is. Each piece: (box, how much of its words shows)."""
    def has_atom(bx):
        return any((k.atomic or (k.text is None and has_atom(k))) and not out_of_flow(k) for k in bx.kids)

    def flat(bx, see, deco, out):
        if not bx.atomic and bx.text is None and has_atom(bx):
            if bx.el is not None and bx.inline and bx.st.get("fade"):
                see = see * (255 - bx.st["fade"]) / 255.0
            deco = deco_of(bx) or deco
            for k in bx.kids:
                flat(k, see, deco, out)
        else:
            out.append((bx, see, deco))
    out = []
    for ib in pending:
        flat(ib, 1.0, None, out)
    return out


class Layout(object):
    def __init__(self, fonts, themes, theme="cyber", static_dirs=()):
        self.hits = []  # (x, y, w, h, tag, name) of drawn controls, for taps
        self.images = ImageStore(static_dirs)
        self.f = fonts
        self.t = themes[0] if not isinstance(themes, dict) else themes
        self.boxes = 0
        self.static_pos = {}  # an out-of-flow box (by id) -> where it would have sat in the flow
        # an out-of-flow box's exact height, handed to its block(): set when its top and bottom
        # (or a percentage height) fix it
        self.fix_h = None
        # a one-line flex row's box height, handed to its flex() for the pass that draws
        self.cross_hint = None
        # handed to the next block(): a flex row item's outer width; what a percentage height is of
        self.flex_w = None
        self.pct_h = None
        # handed to the next content(): its box's own inner height when that is known
        self.kid_h = None
        # how deep inside out-of-flow boxes the layout is (0 = the page's own flow)
        self.oof = 0
        self.in_clip = 0
        # exact places down the page (64ths of a px): handed to the next block() or content(), its
        # exact top past y; from the last block(), its exact outer height and margins; from the last
        # content(), its exact height and bottom margin; from the last flex() or grid() (layout.rs)
        self.yf = 0
        self.ex = (0, 0, 0)
        self.cex = (0, 0)
        self.fex = None
        # from the last flex row: its first item a scroller settles on (where, how wide, which
        # edge) and how far its items reach (layout.rs)
        self.row_ext = None
        # the screen's height (panel px): what "a screen-sized box" is weighed against
        self.view_h = M.H
        # handed to the next block(): it is a block in a block's flow (its margins can meet its
        # children's); handed to the next content(): its first child's top margin is the box's
        # own (met); from the last content(): the bottom margin of its last block child
        self.flow_kid = False
        self.absorb = False
        self.last_mb = 0
        # handed to the next block(): a list item's number in its list
        self.li_num = 0
        # a row setting its boxes on one baseline is measuring a box: the first line laid out
        # in it says where its baseline is (px down the page) in base
        self.base_on = False
        self.base = None
        # how deep in the measuring of a box by its content; and whether a line's boxes are measured
        # at their least (layout.rs inside, least)
        self.inside = 0
        self.least = False
        # an inline block is being measured: each line laid out in it says where its baseline
        # is (the last one stays, in last)
        self.last_on = False
        self.last = None
        # base and last exactly (64ths of a px down the page) when a line of text set them
        # (layout.rs base64, last64)
        self.base64 = None
        self.last64 = None
        self.fade_off = False
        # the box's drop shadow is being drawn: the box itself is drawn as it is (layout.rs)
        self.ds_off = False
        # handed to the next block(): it is the pass that draws a transformed box flat on its
        # layer; the border box the last block() laid out; the eye a box with perspective gives
        # its children (layout.rs)
        self.tf_off = False
        self.bbox = (0, 0, 0, 0)
        self.persp = None
        # handed to a select being drawn: its right border's inner edge and middle (layout.rs)
        self.sel_box = None
        # the 3D rendering context being drawn (Ctx3d), and whether a box's parent is a
        # preserve-3d box of it (layout.rs block)
        self.c3 = None
        self.p3d_in = False
        self.p3d_up = False

    def color(self, c, under):
        if c is None:
            return None
        if c[3] < 1:
            c = v._over(c, under)
        return (c[0] << 16) | (c[1] << 8) | c[2]

    def block(self, cx, b, x, y, cbw, under, min_box_h=0):
        """layout.rs block: whether its parent is a preserve-3d box of the 3D context being drawn
        is asked by the box itself, set by it for its own children, given back to its siblings."""
        up = self.p3d_in
        self.p3d_up = up
        try:
            return self.block_in(cx, b, x, y, cbw, under, min_box_h)
        finally:
            self.p3d_in = up

    def block_in(self, cx, b, x, y, cbw, under, min_box_h=0):
        """Lay out (and when cx.draw, paint) a block box at x, y in a containing width; returns
        (height including its own margins, margin top, margin bottom) for collapsing."""
        in3d, self.p3d_up = self.p3d_up, False
        st = b.st
        fixed, self.fix_h = self.fix_h, None
        # a flex row's item: the outer width the row gave it (cbw is then the row's own width,
        # which the item's percentages are of); the height a percentage height is of
        flex_w, self.flex_w = self.flex_w, None
        pct_h, self.pct_h = self.pct_h, None
        flow, self.flow_kid = self.flow_kid, False
        li_num, self.li_num = self.li_num, 0
        no_fade, self.fade_off = self.fade_off, False
        no_ds, self.ds_off = self.ds_off, False
        # its exact top: this far (64ths of a px) past y (layout.rs)
        yf, self.yf = self.yf, 0
        if st.get("fade") and b.el is not None and cx.draw and not no_fade and not st.get("invisible"):
            # partly faded (opacity below 1): measured, drawn as it would be, then mixed into
            # what was there before by its opacity, over the rows it covers and a little past
            # them (layout.rs)
            cx.draw = False
            watch, self.base_on = self.base_on, False
            self.fix_h, self.flex_w, self.pct_h, self.flow_kid, self.li_num = fixed, flex_w, pct_h, flow, li_num
            self.yf = yf
            try:
                m = self.block(cx, b, x, y, cbw, under, min_box_h)
            finally:
                self.base_on = watch
                cx.draw = True
            pad = int(round(16.0 * sc()))
            sw = M.W
            rows = len(cx.cv.px) // max(sw, 1)
            top = min(max(y - cx.scroll - pad, 0), rows)
            bot = min(max(y - cx.scroll + m[0] + pad, 0), rows)
            lo, hi = top * sw, bot * sw
            keep = cx.cv.px[lo:hi] if hi > lo else []
            self.fix_h, self.flex_w, self.pct_h, self.flow_kid, self.li_num = fixed, flex_w, pct_h, flow, li_num
            self.fade_off = True
            self.ds_off = no_ds
            self.yf = yf
            out = self.block(cx, b, x, y, cbw, under, min_box_h)
            a = 255 - st["fade"]
            px_ = cx.cv.px
            for k, old in enumerate(keep):
                new = px_[lo + k]
                if new != old:
                    px_[lo + k] = M.mix(old, new, a)
            return out
        if st.get("invisible") and cx.draw:
            # there, but showing nothing (faded or scaled to nothing): it keeps its place
            cx.draw = False
            self.fix_h, self.flex_w, self.pct_h, self.flow_kid, self.li_num = fixed, flex_w, pct_h, flow, li_num
            self.yf = yf
            try:
                return self.block(cx, b, x, y, cbw, under, min_box_h)
            finally:
                cx.draw = True
        tf_off, self.tf_off = self.tf_off, False
        # preserve-3d keeps its children's depth unless the box groups what is in it (layout.rs)
        p3d = bool(st.get("p3d")) and not st.get("ovx") and not st.get("ovy") and not st.get("fade") and not st.get("dshadow")
        if (st.get("tf") or p3d) and b.el is not None and cx.draw and not tf_off:
            # more than a move: measured, drawn flat on a layer of its own, then laid onto the
            # page through its matrix (layout.rs)
            persp = self.persp

            def again(me):
                me.fix_h, me.flex_w, me.pct_h, me.flow_kid, me.li_num = fixed, flex_w, pct_h, flow, li_num
                me.yf = yf
                me.fade_off = no_fade
                me.ds_off = no_ds
            cx.draw = False
            watch, self.base_on = self.base_on, False
            again(self)
            try:
                out = self.block(cx, b, x, y, cbw, under, min_box_h)
            finally:
                self.base_on = watch
                cx.draw = True
            if not self.turned(cx, b, x, y, cbw, under, min_box_h, self.bbox, persp, in3d, p3d, again):
                again(self)
                self.tf_off = True
                self.block(cx, b, x, y, cbw, under, min_box_h)
            return out
        # a drop shadow (filter: drop-shadow): the box drawn over black and over white across the
        # rows it covers, its cover blurred, moved and tinted under it, then the box drawn over its
        # shadow (layout.rs)
        if st.get("dshadow") and b.el is not None and cx.draw and not no_ds:
            def again_ds(me):
                me.fix_h, me.flex_w, me.pct_h, me.flow_kid, me.li_num = fixed, flex_w, pct_h, flow, li_num
                me.yf = yf
                me.fade_off = no_fade
                me.tf_off = True
                me.ds_off = True
            cx.draw = False
            watch, self.base_on = self.base_on, False
            again_ds(self)
            try:
                m = self.block(cx, b, x, y, cbw, under, min_box_h)
            finally:
                self.base_on = watch
                cx.draw = True
            self.drop_shadow(cx, b, x, y, cbw, under, min_box_h, m[0], st["dshadow"], again_ds)
            again_ds(self)
            return self.block(cx, b, x, y, cbw, under, min_box_h)
        # its children are planes of the 3D context being drawn when it is a preserve-3d box of it
        self.p3d_in = p3d and self.c3 is not None
        em = st.get("font-size", v.ROOT_PX)
        if st.get("position") == "relative":
            # nudged from where it sits; nothing else moves
            if "pos-left" in st:
                x += px(st["pos-left"], em, cbw)
            elif "pos-right" in st:
                x -= px(st["pos-right"], em, cbw)
            if "pos-top" in st and not isinstance(st["pos-top"], tuple):
                y += px(st["pos-top"], em, cbw)
            elif "pos-bottom" in st and not isinstance(st["pos-bottom"], tuple):
                y -= px(st["pos-bottom"], em, cbw)
        m = margins_of(b)
        p = list(st.get("padding4") or [0, 0, 0, 0])
        if b.el is not None and b.el.tag in UA_PAD_LEFT and not st.get("padding-set"):
            p[3] = UA_PAD_LEFT[b.el.tag]
        bw = st.get("border4") or [0, 0, 0, 0]
        mr, ml = px(m[1], em, cbw), px(m[3], em, cbw)
        pr, pl = px(p[1], em, cbw), px(p[3], em, cbw)
        bt, br, bb, bl = [bw_px(z) for z in bw]
        # a block in a block's flow with nothing between its edge and its first (last) child:
        # their margins meet, the larger standing for both (a browser's margin collapsing)
        kid_mt = None
        if flow and top_open(b):
            k1 = first_flow_block(b)
            if k1 is not None:
                kid_mt = eff_mt64(k1)
        # down the page its lengths are exact (64ths of a px) from its exact top (yf past y), each
        # of its edges where its exact place rounds to (layout.rs)
        mt64 = px64(m[0], cbw) if kid_mt is None else max(px64(m[0], cbw), kid_mt)
        pt64, pb64 = px64(p[0], cbw), px64(p[2], cbw)
        e_top = yf + mt64
        mt = r64(e_top)
        e_in = e_top + bt * 64 + pt64
        pt = r64(e_in) - mt - bt
        rem_in = e_in - r64(e_in) * 64

        def snap(v_):
            return r64(e_in + v_) - r64(e_in)
        open_bottom = (flow and not own_context(b) and bb == 0 and zero_len(p[2]) and st.get("height") in (None, "auto")
                       and "min-height" not in st and st.get("aspect") is None and fixed is None and min_box_h == 0)
        # width: auto fills the containing block; a set width is content-box unless border-box
        edges = pl + pr + bl + br
        pic_auto = False
        if flex_w is not None:
            cw = flex_w - ml - mr - edges
        elif "width" in st and st["width"] != "auto":
            w = px(st["width"], em, cbw)
            cw = w - edges if st.get("border-box") else w
        elif st.get("fit") and not (b.el is not None and b.el.tag in ("img", "svg", "canvas")):
            # as wide as what is in it, at its least, at its widest, or at its widest in the room
            inner_, outer_ = edges_of(b, cbw)
            most = self.intrinsic0_of(b, cbw, False, True) - inner_ - outer_
            least = 0 if st["fit"] == 2 else self.min_content_of(b, cbw, False, True) - inner_ - outer_
            cw = least if st["fit"] == 1 else (most if st["fit"] == 2 else min(most, max(cbw - ml - mr - edges, least)))
        else:
            # a picture: as wide as its own size makes it (picture_w), else what it is given
            pw = self.picture_w(b, px(p[0], em, cbw) + px(p[2], em, cbw) + bt + bb) if (b.el is not None and b.el.tag in ("img", "svg", "canvas")) else None
            if pw is not None:
                pic_auto = True
                cw = pw
            else:
                cw = cbw - ml - mr - edges
        if "max-width" in st:
            mx = px(st["max-width"], em, cbw) - (edges if st.get("border-box") else 0)
            cw = min(cw, mx)
        if "min-width" in st:
            mn = px(st["min-width"], em, cbw) - (edges if st.get("border-box") else 0)
            cw = max(cw, mn)
        cw = max(0, cw)
        table = disp_of(b) == "table"
        if table and flex_w is None:
            # a table: as wide as its columns want when its width is auto (never wider than it
            # is given), never narrower than its columns' least
            gmin, gmax = self.table_minmax(b, cbw)
            if st.get("width") in (None, "auto"):
                cw = min(cw, max(gmax, gmin))
            cw = max(cw, gmin)
        outer = cw + edges
        if flex_w is None and ("width" in st or st.get("fit") or "max-width" in st or table or pic_auto):
            if m[1] == "auto" and m[3] == "auto":
                ml = max(0, (cbw - outer) // 2)
            elif m[3] == "auto":
                ml = max(0, cbw - outer - mr)
        bx = x + ml
        if st.get("grads"):
            # a box with gradient layers: its own colour under them (layout.rs)
            bg = self.color(st["bgc"], under) if st.get("bgc") else None
        else:
            bg = self.color(st.get("bg"), under) if st.get("bg") else None
        inner_under = v._over(st["bg"], under) if st.get("bg") else under
        # content
        cy = y + mt + bt + pt
        # the box's own inner height where it is known before its content is: a set height, a
        # percentage of a known height, one held between a top and a bottom (exact)
        edges64 = pt64 + pb64 + (bt + bb) * 64
        own64 = None
        hh = None
        if "height" in st and st["height"] != "auto":
            if not isinstance(st["height"], tuple):
                hh = int(float(st["height"]) * sc() * 64.0)
            elif pct_h is not None and st["height"][0] == "%":
                hh = int(pct_h * st["height"][1] / 100.0 * 64.0)
            if hh is not None:
                own64 = max(0, hh - edges64 if st.get("border-box") else hh)
        if fixed is not None:
            own64 = max(0, fixed * 64 - edges64)
        # aspect-ratio and no height of its own: its height from its width (of the box its
        # box-sizing names, divided down to a 64th), unless it says auto and is a picture with a
        # shape of its own (a loaded image, an svg with a viewBox or both sizes; not a canvas);
        # a picture or a box that scrolls is that tall, any other at least that tall (layout.rs)
        ar_min64 = None
        if st.get("aspect") is not None and hh is None and fixed is None and min_box_h == 0:
            ratio, auto_ = st["aspect"]
            tag = b.el.tag if b.el is not None else ""
            replaced = tag in ("img", "svg", "canvas")
            if tag == "svg":
                natural = SVG.Svg(b.el, v._walk).has_ratio()
            else:
                natural = tag == "img" and self.images.size(b.el.a.get("src") or "") is not None
            if not (auto_ and natural):
                wb = (outer if st.get("border-box") else cw) * 64
                hb = int(wb / ratio)
                c64 = max(0, hb - edges64 if st.get("border-box") else hb)
                if replaced or st.get("ovy"):
                    own64 = c64
                else:
                    ar_min64 = c64
        own_h = snap(own64) if own64 is not None else None
        self.kid_h = own_h
        self.absorb = kid_mt is not None
        clips_set = 1 if (st.get("ovy") and (own_h is not None or fixed is not None)) else 0
        self.in_clip += clips_set
        self.yf = rem_in
        self.row_ext = None
        # the baselines its content sets as it is measured (moved down with it below, when the
        # box centres its content) (layout.rs)
        had_base = self.base is not None
        last0, self.last = self.last, None
        last0_64, self.last64 = self.last64, None
        self.content(cx, b, bx + bl + pl, cy, cw, inner_under, measure=True)
        set_last = self.last is not None
        if not set_last:
            self.last = last0
            self.last64 = last0_64
        cont64, tail64 = self.cex
        # a row that scrolls sideways and settles on its items: where it starts (layout.rs)
        ext, self.row_ext = self.row_ext, None
        snap0 = 0
        if ext is not None and st.get("snap-x") and st.get("display") == "flex" and not st.get("flex-direction", "row").startswith("column"):
            snap0 = snap_start(st["snap-x"], ext, pl, pr, cw)
        self.in_clip -= clips_set
        self.kid_h = None
        self.last_mb = 0
        # the last child's bottom margin meets this box's: it goes below the box
        h64 = cont64
        if open_bottom:
            h64 -= tail64
            mb64 = max(px64(m[2], cbw), tail64)
        else:
            mb64 = px64(m[2], cbw)
        nat64 = h64
        if own64 is not None and fixed is None:
            h64 = own64
        if ar_min64 is not None:
            h64 = max(h64, ar_min64)
        # max-height holds a box of content; a picture or a control keeps the size it is drawn at
        # (its box and what is drawn stay one size)
        drawn_whole = b.el is not None and b.el.tag in ("img", "svg", "input", "select", "textarea")
        if "max-height" in st and st["max-height"] != "auto" and not isinstance(st["max-height"], tuple) and not drawn_whole:
            h64 = min(h64, max(0, int(float(st["max-height"]) * sc() * 64.0) - (edges64 if st.get("border-box") else 0)))
        if "min-height" in st and not isinstance(st["min-height"], tuple) and st["min-height"] != "auto":
            h64 = max(h64, int(float(st["min-height"]) * sc() * 64.0) - (edges64 if st.get("border-box") else 0))
        h64 = max(0, h64, min_box_h * 64 - edges64)
        if fixed is not None:
            # held between its top and bottom: exactly that tall
            h64 = max(0, fixed * 64 - edges64)
        elif st.get("ovy") in ("auto", "scroll") and nat64 > h64 and self.oof == 0 and self.in_clip == 0 and snap(h64) * 2 >= self.view_h:
            # a screen-sized box in the page's own flow that would scroll inside itself: it
            # takes its content's height and the page scrolls instead; not one that only clips,
            # nor one inside a box that clips at a set height (layout.rs)
            h64 = nat64
        natural = snap(nat64)
        h = snap(h64)
        # its bottom edges where their exact places fall
        e_cb = e_in + h64
        e_bot = e_cb + pb64 + bb * 64
        pb = r64(e_bot) - bb - r64(e_cb)
        e_out = e_bot + mb64
        mb = r64(e_out) - r64(e_bot)
        exact = (e_out - yf, mt64, mb64)
        over_y = natural - h
        # a box taller than its content: where the content starts in it, and for a one-line flex
        # row the height its line takes
        voff, row_cross = 0, None
        if (st.get("display") or "") == "flex" and not st.get("flex-direction", "row").startswith("column"):
            # a row whose height is its own (set, stretched, held by max-height, or more than its
            # content): one line takes it all; wrapped lines share it by align-content (layout.rs)
            if h != natural or own_h is not None or min_box_h > 0:
                row_cross = h
        elif h > natural:
            voff = spare_top(b, h - natural)
            # its words where they are drawn, and its baseline with them (layout.rs)
            if not had_base and self.base is not None:
                self.base += voff
            if not had_base and self.base64 is not None:
                self.base64 += voff * 64
            if set_last and self.last is not None:
                self.last += voff
            if set_last and self.last64 is not None:
                self.last64 += voff * 64
        # a box held to a screen-sized height with no overflow rule, its content running past
        # it: clipped and scrolled inside itself, so what is below can be reached
        reach = fixed is not None and not st.get("ovy") and over_y > 16 and h * 3 >= self.view_h
        clip_y = over_y > 0 and (bool(st.get("ovy")) or reach)
        clip_x = bool(st.get("ovx"))
        bh = h + pt + pb + bt + bb
        self.bbox = (bx, y + mt, outer, bh)
        if cx.draw:
            # the eye this box gives its children when it has perspective (layout.rs)
            persp_in = self.persp
            self.persp = None
            if st.get("persp") is not None:
                s_ = sc()
                if st.get("pso"):
                    ex_, ey_ = XF.len_of(st["pso"][0], float(outer), s_), XF.len_of(st["pso"][1], float(bh), s_)
                else:
                    ex_, ey_ = outer / 2.0, bh / 2.0
                self.persp = (bx + ex_, (y + mt) + ey_, st["persp"] * s_)
            sy = y + mt - cx.scroll
            if st.get("position") == "sticky" and "pos-top" in st:
                # a sticky header stays at its offset from the top once scrolled past
                sy = max(sy, px(st["pos-top"], em, cbw))
            r = corner_r(st, outer, bh)
            # each side's colour (top, right, bottom, left): its own where the page says it,
            # else the border's; a side with no width has none (layout.rs)
            widths = (bt, br, bb, bl)
            bd4 = st.get("bd4") or [None, None, None, None]
            cols = [None, None, None, None]
            for i in range(4):
                if widths[i] > 0:
                    c = bd4[i] if bd4[i] is not None else st.get("bd")
                    cols[i] = self.color(c, under) if c is not None else None
            # one colour all round: drawn as a frame (rounded corners and all)
            drawn = [c for c in cols if c is not None]
            bd = drawn[0] if (drawn and all(c == drawn[0] for c in drawn) and all(widths[i] == 0 or cols[i] is not None for i in range(4))) else None
            # a see-through background is mixed into what is already drawn under the box, as a
            # browser lays it over them (layout.rs)
            seethru = st.get("bga") if not st.get("grads") else None
            # its colour in its content box (its bottom layer's background-clip: content-box):
            # drawn there after its frame, nothing of it in its padding (layout.rs)
            geos_ = st.get("bg-geo") or []
            clip_content = bool(geos_) and geos_[-1]["clip"] == 2
            bg_in, seethru_in = (bg, seethru) if clip_content else (None, None)
            if clip_content:
                bg, seethru = None, None
            # its shadows (box-shadow), outside it: the first on top, so drawn last; what is
            # inside the box is put back (layout.rs)
            if st.get("shadows") and outer > 0 and bh > 0:
                keep = cx.cv.region_keep(bx, sy, outer, bh)
                for sx_, sy_, sb_, ss_, scol in reversed(st["shadows"]):
                    ox, oy, blur, spread = int(round(sx_ * sc())), int(round(sy_ * sc())), int(round(sb_ * sc())), int(round(ss_ * sc()))
                    c = (max(0, min(255, scol[0])) << 16) | (max(0, min(255, scol[1])) << 8) | max(0, min(255, scol[2]))
                    a = max(0, min(255, int(round(scol[3] * 255.0))))
                    rr = max(0, r + spread) if r > 0 else 0
                    cx.cv.shadow(bx + ox - spread, sy + oy - spread, outer + 2 * spread, bh + 2 * spread, rr, c, a, blur, (bx, sy, outer, bh, r))
                cx.cv.inside_back(bx, sy, outer, bh, r, keep)
            bst = st.get("bst") or [0, 0, 0, 0]
            dashed = any(bst[i] != 0 and widths[i] > 0 for i in range(4))
            def side(k, x_, y_, w_, h_, c):
                if bst[k] == 0:
                    cx.cv.fill(x_, y_, w_, h_, c)
                else:
                    cx.cv.dashes(x_, y_, w_, h_, k in (0, 2), bst[k] == 2, c)

            def rgb(c):
                return (max(0, min(255, c[0])) << 16) | (max(0, min(255, c[1])) << 8) | max(0, min(255, c[2]))
            if seethru is not None:
                # inside its frame, its corners rounded as the frame's inner edge
                inner = (bx + bl, sy + bt, outer - bl - br, bh - bt - bb, max(0, r - bt))
                cx.cv.round_rect_a(inner[0], inner[1], inner[2], inner[3], inner[4], rgb(seethru), max(0, min(255, int(round(seethru[3] * 255.0)))))
                # its frame: one colour all round, a ring with its corners rounded; else each side
                raw = next((bd4[i] if bd4[i] is not None else st.get("bd") for i in range(4) if widths[i] > 0 and (bd4[i] is not None or st.get("bd") is not None)), None)
                if bd is not None and raw is not None and bt > 0 and not dashed:
                    cx.cv.ring_a(bx, sy, outer, bh, r, inner, rgb(raw), max(0, min(255, int(round(raw[3] * 255.0)))))
                else:
                    if cols[0] is not None:
                        side(0, bx, sy, outer, bt, cols[0])
                    if cols[2] is not None:
                        side(2, bx, sy + bh - bb, outer, bb, cols[2])
                    if cols[3] is not None:
                        side(3, bx, sy, bl, bh, cols[3])
                    if cols[1] is not None:
                        side(1, bx + outer - br, sy, br, bh, cols[1])
            elif bd is not None and bt > 0 and not dashed:
                cx.cv.round_rect(bx, sy, outer, bh, r, bd)
                if bg is not None:
                    cx.cv.round_rect(bx + bl, sy + bt, outer - bl - br, bh - bt - bb, max(0, r - bt), bg)
                else:
                    cx.cv.round_rect(bx + bl, sy + bt, outer - bl - br, bh - bt - bb, max(0, r - bt), self.color(under if (st.get("grads") or clip_content) else inner_under, (0, 0, 0, 1.0)))
            else:
                # a line on some sides only, or sides of different colours (a rule under a row,
                # an accent bar down one side), or dashed or dotted: the background, then each
                # side over it, top and bottom across, left and right down
                if bg is not None:
                    cx.cv.round_rect(bx, sy, outer, bh, r, bg)
                if cols[0] is not None:
                    side(0, bx, sy, outer, bt, cols[0])
                if cols[2] is not None:
                    side(2, bx, sy + bh - bb, outer, bb, cols[2])
                if cols[3] is not None:
                    side(3, bx, sy, bl, bh, cols[3])
                if cols[1] is not None:
                    side(1, bx + outer - br, sy, br, bh, cols[1])
            if clip_content:
                pr0_ = max(0, r - max(bt, bl))
                inside = (bx + bl + pl, sy + bt + pt, max(0, outer - bl - br - pl - pr), max(0, bh - bt - bb - pt - r64(pb64)), max(0, pr0_ - max(pt, pl)))
                if bg_in is not None:
                    cx.cv.round_rect(inside[0], inside[1], inside[2], inside[3], inside[4], bg_in)
                elif seethru_in is not None:
                    cx.cv.round_rect_a(inside[0], inside[1], inside[2], inside[3], inside[4], rgb(seethru_in), max(0, min(255, int(round(seethru_in[3] * 255.0)))))
            # its gradients (linear, radial, repeating), the bottom layer first, each sized, placed
            # and repeated as the page says, in its padding box (its content box where it says so)
            if st.get("grads"):
                pad_ = (bx + bl, sy + bt, max(0, outer - bl - br), max(0, bh - bt - bb))
                pr0 = max(0, r - max(bt, bl))
                pbot = r64(pb64)
                boxes_ = {"border": (bx, sy, outer, bh, r), "pad": pad_ + (pr0,), "view": (0, -cx.scroll, M.W, self.view_h, 0),
                          "content": (pad_[0] + pl, pad_[1] + pt, max(0, pad_[2] - pl - pr), max(0, pad_[3] - pt - pbot), max(0, pr0 - max(pt, pl)))}
                paint_grads(cx, st, boxes_)
            # its inner shadows (box-shadow inset), over its background inside its padding box:
            # the first on top, so drawn last (layout.rs)
            if st.get("ishadows"):
                px0, py0, pw, ph = bx + bl, sy + bt, max(0, outer - bl - br), max(0, bh - bt - bb)
                pr = max(0, r - max(bt, bl))
                for sx_, sy_, sb_, ss_, scol in reversed(st["ishadows"]):
                    ox, oy, blur, spread = int(round(sx_ * sc())), int(round(sy_ * sc())), int(round(sb_ * sc())), int(round(ss_ * sc()))
                    c = (max(0, min(255, scol[0])) << 16) | (max(0, min(255, scol[1])) << 8) | max(0, min(255, scol[2]))
                    a = max(0, min(255, int(round(scol[3] * 255.0))))
                    hole = (px0 + ox + spread, py0 + oy + spread, pw - 2 * spread, ph - 2 * spread, max(0, pr - spread))
                    cx.cv.inset_shadow(px0, py0, pw, ph, pr, hole, c, a, blur)
            radio = native_mark_of(b)
            if radio is not None:
                native_mark(cx.cv, bx, sy, outer, bh, radio, "checked" in b.el.a, "disabled" in b.el.a, st.get("accent"), bool(st.get("dark")))
            shift = sy - (y + mt - cx.scroll)
            # the out-of-flow boxes this one is the containing block of (its padding box): those
            # with a negative z-index under its content, the rest over it
            mine = self.own_abs(b) if st.get("position") in POSITIONED else []
            early = self.abs_under_flow(b) if mine else set()

            def goes_under(a):
                return a.st.get("z", 0) < 0 or id(a) in early

            # (down the page too where its overflow is not visible, though what flows in it fits)
            abs_clip_y = clip_y or bool(st.get("ovy"))

            def abs_clip():
                # a box that clips clips the out-of-flow boxes it is the containing block of
                # as well (layout.rs)
                c0 = cx.cv.clip
                if clip_x or abs_clip_y:
                    x0_, x1_ = (bx + bl, bx + outer - br) if clip_x else (c0[0], c0[2])
                    y0_, y1_ = (sy + bt, sy + bh - bb) if abs_clip_y else (c0[1], c0[3])
                    cx.cv.clip = (max(c0[0], x0_), max(c0[1], y0_), min(c0[2], x1_), min(c0[3], y1_))
                return c0
            if any(goes_under(a) for a in mine):
                c0 = abs_clip()
                for a in mine:
                    if goes_under(a):
                        self.place_abs(cx, a, bx + bl, y + mt + bt + shift, outer - bl - br, bh - bt - bb, inner_under)
                cx.cv.clip = c0
            # round corners clip what is inside them as well: a box that cuts off what runs past
            # it (a pill of segments, a round badge), and a picture's own box (layout.rs)
            rin = max(r - max(bt, bl), 0)
            round_in = rin > 0 and ((bool(st.get("ovx")) and bool(st.get("ovy"))) or (b.el is not None and b.el.tag in ("img", "canvas", "video")))
            corners = cx.cv.corners_keep(bx + bl, sy + bt, outer - bl - br, bh - bt - bb, rin) if round_in else []
            self.sel_box = (bx + outer - br, sy + _div0(bh, 2)) if (b.el is not None and b.el.tag == "select") else None
            if clip_x or clip_y:
                # overflow: what runs past the box's own edges (inside its border) is not drawn
                saved = cx.cv.clip
                x0, x1 = (bx + bl, bx + outer - br) if clip_x else (saved[0], saved[2])
                y0, y1 = (sy + bt, sy + bh - bb) if clip_y else (saved[1], saved[3])
                cx.cv.clip = (max(saved[0], x0), max(saved[1], y0), min(saved[2], x1), min(saved[3], y1))
                self.cross_hint = row_cross
                self.kid_h = h if (own_h is not None or min_box_h > 0) else None
                self.absorb = kid_mt is not None
                self.in_clip += clips_set
                self.yf = rem_in
                # a box that scrolls sideways starts where it settles (unscrolled here)
                off = snap0 if st.get("ovx") in ("auto", "scroll") else 0
                self.content(cx, b, bx + bl + pl - off, cy + shift + voff, cw, inner_under, measure=False)
                self.in_clip -= clips_set
                self.cross_hint = self.kid_h = None
                cx.cv.clip = saved
            else:
                self.cross_hint = row_cross
                self.kid_h = h if (own_h is not None or min_box_h > 0) else None
                self.absorb = kid_mt is not None
                self.in_clip += clips_set
                self.yf = rem_in
                self.content(cx, b, bx + bl + pl, cy + shift + voff, cw, inner_under, measure=False)
                self.in_clip -= clips_set
                self.cross_hint = self.kid_h = None
            if round_in:
                cx.cv.corners_back(bx + bl, sy + bt, outer - bl - br, bh - bt - bb, rin, corners)
            # a textarea's resize grip in its corner, over what is in it (layout.rs)
            if b.el is not None and b.el.tag == "textarea" and not st.get("resize-none"):
                draw_grip(cx.cv, bx + outer - br, sy + bh - bb)
            if b.el is not None and b.el.tag == "li" and st.get("display") in (None, "list-item"):
                # its marker, outside: ending where its content starts, on its first line
                kind = st.get("lst") or "disc"
                mk = list_marker(kind, li_num)
                if mk is not None:
                    f = M.fr_style(self.f, M.kind_for(st.get("font-weight", 400) >= 600, st.get("ff", 0), bool(st.get("italic"))), fz_of(st))
                    lq = lh64(st)
                    asc = f.asc
                    # on its line's baseline: the line height's leading above it as the text's
                    half = M.lead64(lq, asc, f.desc)[0] // 64 - asc if lq > 0 else 0
                    top = cy + shift + voff - cx.scroll + half
                    left = bx + bl + pl
                    col = self.color(st["color"], under) if st.get("color") else cx.fg
                    if kind in ("disc", "circle", "square") or kind not in LIST_WORDS:
                        # a symbol, drawn as a browser draws it: a dot, a ring or a square a third
                        # of the ascent across, a little above the middle of the line, its box (the
                        # symbol and 7 px) ending where the item's content starts
                        d = (asc * 2 // 3 + 1) // 2
                        sx = left - (d + int(round(7.0 * sc()))) + int(round(sc()))
                        sy0 = top + 3 * (asc - asc * 2 // 3) // 2
                        if kind == "square":
                            cx.cv.fill(sx, sy0, d, d, col)
                        elif kind == "circle":
                            cx.cv.round_rect(sx, sy0, d, d, d, col)
                            cx.cv.round_rect(sx + 1, sy0 + 1, d - 2, d - 2, d, self.color(under, (0, 0, 0, 1.0)))
                        else:
                            cx.cv.round_rect(sx, sy0, d, d, d, col)
                    else:
                        mw = M.ceil64(M.text_w64(mk, f, 0))
                        cx.cv.text(mk, left - mw, top, f, col)
            if BOXES is not None:
                BOXES.append(box_line(b, bx, y + mt, outer, bh))
            if any(not goes_under(a) for a in mine):
                c0 = abs_clip()
                for a in mine:
                    if not goes_under(a):
                        self.place_abs(cx, a, bx + bl, y + mt + bt + shift, outer - bl - br, bh - bt - bb, inner_under)
                cx.cv.clip = c0
            self.persp = persp_in
        self.ex = exact
        return mt + bh + mb, mt, mb

    def drop_shadow(self, cx, b, x, y, cbw, under, min_box_h, h, ds, again):
        """layout.rs drop_shadow: the box drawn over black and over white across the rows it covers
        and a little past them; how much of each pixel it covers, blurred by a Gaussian of the
        blur (its deviation), moved and laid on the page in the shadow's colour."""
        global BOXES
        s_ = sc()
        # its blur is the Gaussian's deviation itself (a box shadow's is twice it)
        sigma = ds[2] * s_
        reach = M.blur_reach(sigma)
        dx, dy = int(round(ds[0] * s_)), int(round(ds[1] * s_))
        pad = max(int(round(16.0 * s_)), reach + abs(dy) + 2)
        sw = M.W
        rows = len(cx.cv.px) // max(sw, 1)
        top = min(max(y - cx.scroll - pad, 0), rows)
        bot = min(max(y - cx.scroll + h + pad, 0), rows)
        lo, hi = top * sw, bot * sw
        if hi <= lo:
            return
        keep = cx.cv.px[lo:hi]
        mk = (len(self.hits), len(cx.hits), len(BOXES) if BOXES is not None else 0)
        dark = None
        for pass_ in range(2):
            cx.cv.px[lo:hi] = [0 if pass_ == 0 else 0xFFFFFF] * (hi - lo)
            again(self)
            self.block(cx, b, x, y, cbw, under, min_box_h)
            del self.hits[mk[0]:]
            del cx.hits[mk[1]:]
            if BOXES is not None:
                del BOXES[mk[2]:]
            if pass_ == 0:
                dark = cx.cv.px[lo:hi]
        # how much of each pixel the box covers (what over black and over white leave)
        w = sw
        n = hi - lo
        light = cx.cv.px[lo:hi]
        cov = [0] * n
        u0 = v0 = None
        u1 = v1 = 0
        for i in range(n):
            d, l_ = dark[i], light[i]
            if d == l_:
                gap = 0
            else:
                gap = min(255, ((l_ >> 16) & 255) - ((d >> 16) & 255), ((l_ >> 8) & 255) - ((d >> 8) & 255), (l_ & 255) - (d & 255))
            a = max(0, min(255, 255 - gap))
            if a > 0:
                cov[i] = a
                u, v_ = i % w, i // w
                u0 = u if u0 is None else min(u0, u)
                u1 = max(u1, u)
                v0 = v_ if v0 is None else min(v0, v_)
                v1 = max(v1, v_)
        cx.cv.px[lo:hi] = keep
        if u0 is None:
            return
        r = reach
        mw, mh = u1 - u0 + 1 + 2 * r, v1 - v0 + 1 + 2 * r
        m = [0] * (mw * mh)
        for v_ in range(v0, v1 + 1):
            row = (v_ - v0 + r) * mw - u0 + r
            for u in range(u0, u1 + 1):
                m[row + u] = cov[v_ * w + u]
        if mw * mh <= 4000000:
            M.mask_blur(m, mw, mh, sigma)
        col = ds[3]
        c = (max(0, min(255, col[0])) << 16) | (max(0, min(255, col[1])) << 8) | max(0, min(255, col[2]))
        ca = max(0, min(255, int(round(col[3] * 255.0))))
        ox, oy = u0 - reach + dx, top + v0 - reach + dy
        for my in range(mh):
            base = my * mw
            for mx in range(mw):
                vv = m[base + mx]
                if vv == 0:
                    continue
                al = (vv * ca + 127) // 255
                if al:
                    cx.cv.blend(ox + mx, oy + my, c, al)

    def turned(self, cx, b, x, y, cbw, under, min_box_h, bbox, persp, in3d, p3d, again):
        """layout.rs turned: a transformed box drawn flat on a layer twice (over black, then over
        white), then each pixel of the page it lands on taken from the layer through the inverse
        of its matrix; a preserve-3d box begins (or carries on) a 3D context its turned children
        are drawn into with a depth at each pixel; a box larger than the screen in parts; False
        when its transform cannot be made a matrix."""
        global BOXES
        st = b.st
        s_ = sc()
        # a plane of the 3D context being drawn waits for its parent's second drawing
        lifted = in3d and self.c3 is not None
        if lifted and self.c3.quiet:
            return True
        bx, by, bw, bh = bbox
        w, h = float(bw), float(bh)
        mt = XF.matrix_of(st.get("tf") or [], w, h, s_)
        if mt is None:
            return False
        if st.get("tfo"):
            ox, oy, oz = XF.len_of(st["tfo"][0], w, s_), XF.len_of(st["tfo"][1], h, s_), st["tfo"][2] * s_
        else:
            ox, oy, oz = w / 2.0, h / 2.0, 0.0
        sw = M.W
        n = len(cx.cv.px)
        rows = min(n // max(sw, 1), M.H)
        base = XF.translate(-ox, -oy, -oz)
        base = XF.mul(mt, base)
        base = XF.mul(XF.translate(ox, oy, oz), base)
        base = XF.mul(XF.translate(float(bx), float(by), 0.0), base)
        if not lifted and persp is not None:
            ex, ey, d = persp
            base = XF.mul(XF.translate(-ex, -ey, 0.0), base)
            base = XF.mul(XF.perspective(d), base)
            base = XF.mul(XF.translate(ex, ey, 0.0), base)
        base = XF.mul(XF.translate(0.0, -float(cx.scroll), 0.0), base)
        if lifted:
            base = XF.mul(self.c3.g, base)
        hb = XF.plane(base)
        # its own layer shows where it is in front of the eye (a corner or its middle), not edge
        # on, and with backface-visibility: hidden only with its front to the eye
        front = any(XF.map3(hb, cu, cv_)[2] > 0.0 for cu, cv_ in ((0.0, 0.0), (w, 0.0), (0.0, h), (w, h), (w / 2.0, h / 2.0)))
        own = XF.invert3(hb) is not None and front and not (st.get("bfh") and XF.det3(hb) < 0.0)
        starts = p3d and not lifted
        if not own and not p3d:
            return True
        # the layer: the screen's size, the box in its middle at least 24 px in from its edges;
        # a box larger than that, in parts the layer's size from 24 px before its corner
        pad = int(round(24.0 * s_))
        whole = bw + 2 * pad <= sw and bh + 2 * pad <= rows
        if whole:
            padx, pady = max(_div0(sw - bw, 2), pad), max(_div0(rows - bh, 2), pad)
            nx, ny = 1, 1
        else:
            padx, pady = pad, pad
            nx, ny = _div0(bw + 2 * pad + sw - 1, sw), _div0(bh + 2 * pad + rows - 1, rows)
        clip0 = cx.cv.clip
        scroll0 = cx.scroll
        marks = (len(self.hits), len(cx.hits), len(BOXES) if BOXES is not None else 0)
        # a box that begins a 3D context keeps the screen and a depth at each pixel while it is
        # drawn (a context it is drawn in waits: the new one is flat in it)
        outer = None
        if starts:
            outer, self.c3 = self.c3, None
            page, cx.cv.px = cx.cv.px, []
            self.c3 = Ctx3d(page, n, XF.mul(base, XF.translate(-float(padx), -float(pady), 0.0)), scroll0, clip0)
        # a preserve-3d plane of a context: its children through its own layer's matrix
        g0 = None
        if p3d and lifted:
            g0 = self.c3.g
            self.c3.g = XF.mul(base, XF.translate(-float(padx), -float(pady), 0.0))
        clip = self.c3.clip if (lifted or starts) and self.c3 is not None else clip0
        top = self.c3.scroll0 if lifted and self.c3 is not None else scroll0
        first = None
        for tj in range(ny):
            for ti in range(nx):
                # this part: the box's corner where on the layer
                cu, cv_ = padx - ti * sw, pady - tj * rows
                h4 = XF.mul(base, XF.translate(-float(cu), -float(cv_), 0.0))
                hp = XF.plane(h4)
                lx = x - bx + cu
                lift = by - cv_
                firstpart = ti == 0 and tj == 0
                mk = (len(self.hits), len(cx.hits), len(BOXES) if BOXES is not None else 0)
                cx.scroll = lift
                cx.cv.set_clip(0, 0, sw, rows)
                saved = cx.cv.px
                cx.cv.px = [0] * n
                if p3d and self.c3 is not None:
                    self.c3.quiet = True
                again(self)
                self.tf_off = True
                self.block(cx, b, lx, y, cbw, under, min_box_h)
                # the first drawing leaves nothing behind but its pixels
                del self.hits[mk[0]:]
                del cx.hits[mk[1]:]
                if BOXES is not None:
                    del BOXES[mk[2]:]
                dark = cx.cv.px
                cx.cv.px = [0xFFFFFF] * n
                # the second drawing of its first part: its planes are drawn now, onto the
                # context's screen, and what it leaves is kept; the other parts only its pixels
                if p3d and self.c3 is not None:
                    self.c3.quiet = not firstpart
                again(self)
                self.tf_off = True
                self.block(cx, b, lx, y, cbw, under, min_box_h)
                if not firstpart:
                    del self.hits[mk[0]:]
                    del cx.hits[mk[1]:]
                    if BOXES is not None:
                        del BOXES[mk[2]:]
                else:
                    first = (hp, lift)
                light = cx.cv.px
                cx.cv.px = saved
                cx.scroll = scroll0
                cx.cv.clip = clip0
                if own:
                    lay_layer(cx, self.c3 if (lifted or starts) else None, dark, light, h4, sw, rows, clip, p3d)
        if p3d and self.c3 is not None:
            self.c3.quiet = False
        # the context it began, ended: the screen back, the one it is drawn in again
        mine = None
        if starts:
            mine, self.c3 = self.c3, None
        if mine is not None:
            done = list(mine.done)
        elif lifted and self.c3 is not None:
            done = list(self.c3.done)
        else:
            done = []
        if mine is not None:
            cx.cv.px = mine.page
            mine.page = None
            self.c3 = outer
        if g0 is not None and self.c3 is not None:
            self.c3.g = g0
        # what it leaves to be tapped and its boxes, where the layer's rectangles land (none where
        # its own layer does not show); what its planes left already lands where they are
        if first is None:
            return True
        hp, lift = first

        def skip(a, k):
            return any(r[a][0] <= k < r[a][1] for r in done)

        def land(x0, y0, rw, rh):
            if not own:
                return 0, 0, 0, 0
            lo = [math.inf, math.inf]
            hi = [-math.inf, -math.inf]
            for u, v_ in ((x0, y0), (x0 + rw, y0), (x0, y0 + rh), (x0 + rw, y0 + rh)):
                px_, py_, _pw = XF.map3(hp, float(u), float(v_))
                lo = [min(lo[0], px_), min(lo[1], py_)]
                hi = [max(hi[0], px_), max(hi[1], py_)]
            l_, t_ = int(math.floor(lo[0] + 0.5)), int(math.floor(lo[1] + 0.5))
            return l_, t_, int(math.floor(hi[0] + 0.5)) - l_, int(math.floor(hi[1] + 0.5)) - t_
        for k in range(marks[0], len(self.hits)):
            if skip(0, k):
                continue
            e = self.hits[k]
            l_, t_, rw, rh = land(e[0], e[1] - lift, e[2], e[3])
            self.hits[k] = (l_, t_ + top, rw, rh) + tuple(e[4:])
        for k in range(marks[1], len(cx.hits)):
            if skip(1, k):
                continue
            e = cx.hits[k]
            l_, t_, rw, rh = land(e[0], e[1], e[2], e[3])
            cx.hits[k] = (l_, t_, rw, rh) + tuple(e[4:])
        if BOXES is not None:
            for k in range(marks[2], len(BOXES)):
                if skip(2, k):
                    continue
                line = BOXES[k]
                cut = line.find(" n=")
                head, tail = (line[:cut], line[cut:]) if cut >= 0 else (line, "")
                parts = head.rsplit(" ", 4)
                if len(parts) != 5:
                    continue
                l_, t_, rw, rh = land(_num0(parts[1]), _num0(parts[2]) - lift, _num0(parts[3]), _num0(parts[4]))
                BOXES[k] = "%s %d %d %d %d%s" % (parts[0], l_, t_ + top, rw, rh, tail)
        # a plane of a context: all it leaves now lands where it is
        if lifted and self.c3 is not None:
            self.c3.done.append(((marks[0], len(self.hits)), (marks[1], len(cx.hits)),
                                 (marks[2], len(BOXES) if BOXES is not None else 0)))
        return True

    def abs_under_flow(self, b):
        """Of the absolutely positioned boxes b is the containing block of, those a browser
        paints under a positioned box of b's own flow (position: relative or sticky, same
        containing block): one with a lower z-index than that box, or the same z-index and
        written before it. Positioned boxes are painted by z-index, then in the order written;
        the box in the flow is painted with b's content here, so such a layer is painted before
        the content (a scene's backdrop layers, then the box with the page in it)."""
        absl, rel, at = [], [], [0]

        def walk(n):
            for k in n.kids:
                if k.text is not None:
                    continue
                pos = k.st.get("position")
                if pos == "absolute":
                    absl.append((at[0], k))
                    at[0] += 1
                elif pos in ("relative", "sticky"):
                    rel.append((at[0], k.st.get("z", 0)))
                    at[0] += 1
                elif pos not in POSITIONED:
                    walk(k)
        walk(b)
        under = set()
        for i, a in absl:
            za = a.st.get("z", 0)
            if any(za < zr or (za == zr and i < j) for j, zr in rel):
                under.add(id(a))
        return under

    def own_abs(self, b):
        """The absolutely positioned boxes b is the containing block of: those under it with no
        other positioned box in between; lowest z-index first, then as written."""
        out = []

        def walk(n):
            for k in n.kids:
                if k.text is not None:
                    continue
                pos = k.st.get("position")
                if pos == "absolute":
                    out.append(k)
                elif pos not in POSITIONED:
                    walk(k)
        walk(b)
        return sorted(out, key=lambda a: a.st.get("z", 0))

    def all_fixed(self, b):
        """Every box pinned to the screen (position: fixed) under b; lowest z-index first."""
        out = []

        def walk(n):
            for k in n.kids:
                if k.text is not None:
                    continue
                if k.st.get("position") == "fixed":
                    out.append(k)
                else:
                    walk(k)
        walk(b)
        return sorted(out, key=lambda a: a.st.get("z", 0))

    def place_abs(self, cx, a, cbx, cby, cbw, cbh, under):
        """Lay out an out-of-flow box against its containing block (x, y, width, height): its
        width from left and right or shrunk to its content, set by the sides it gives (else
        where it would have sat), stretched between top and bottom, moved by its translate."""
        st = a.st
        em = st.get("font-size", v.ROOT_PX)
        left = px(st["pos-left"], em, cbw) if "pos-left" in st else None
        right = px(st["pos-right"], em, cbw) if "pos-right" in st else None
        top = px(st["pos-top"], em, cbh) if "pos-top" in st else None
        bottom = px(st["pos-bottom"], em, cbh) if "pos-bottom" in st else None
        inner, outer = edges_of(a, cbw)
        # held by both sides with auto margins: centred (how a browser centres a dialog): as wide
        # as its content across, as tall as its content down
        m4 = margins_of(a)
        sized = "width" in st and st["width"] != "auto"
        center_x = left is not None and right is not None and m4[1] == "auto" and m4[3] == "auto" and not sized
        center_y = top is not None and bottom is not None and m4[0] == "auto" and m4[2] == "auto" and "height" not in st
        if sized:
            avail = cbw
            w0 = px(st["width"], em, cbw)
            # its width held between its least and most (layout.rs place_abs)
            bw = w0 if st.get("border-box") else w0 + inner
            if st.get("max-width") not in (None, "auto"):
                m = px(st["max-width"], em, cbw)
                bw = min(bw, m if st.get("border-box") else m + inner)
            if st.get("min-width") not in (None, "auto"):
                m = px(st["min-width"], em, cbw)
                bw = max(bw, m if st.get("border-box") else m + inner)
            aw = bw + outer
        elif left is not None and right is not None:
            avail = max(0, cbw - left - right)
            if center_x:
                avail = self.fit_in(a, avail, cbw)
                if "max-width" in st:
                    mw = px(st["max-width"], em, cbw)
                    avail = max(0, min(avail, (mw if st.get("border-box") else mw + inner) + outer))
            aw = avail
        else:
            # shrunk to fit: as wide as its content at its widest, within the room it has, but
            # never narrower than its content can go (layout.rs)
            room = cbw - (left or 0) - (right or 0)
            avail = self.fit_in(a, room, cbw)
            aw = avail
        sx, sy = self.static_pos.get(id(a), (cbx, cby))
        ax = cbx + left if left is not None else (cbx + cbw - right - aw if right is not None else sx)
        if center_x:
            ax = cbx + left + max(0, cbw - left - right - aw) // 2
        mh = 0
        fix = None
        if top is not None and bottom is not None and "height" not in st and not center_y:
            mh = max(0, cbh - top - bottom - vmargins(a, avail))
            # held between its top and bottom, but never under its own least height nor over
            # its most (layout.rs place_abs)
            p4 = st.get("padding4", [0, 0, 0, 0])
            b4 = st.get("border4", [0, 0, 0, 0])
            vedges = px(p4[0], em, avail) + px(p4[2], em, avail) + bw_px(b4[0]) + bw_px(b4[2])
            if "max-height" in st and st["max-height"] != "auto" and not isinstance(st["max-height"], tuple):
                mh = min(mh, px(st["max-height"], em, avail) + (0 if st.get("border-box") else vedges))
            if "min-height" in st and not isinstance(st["min-height"], tuple):
                mh = max(mh, px(st["min-height"], em, avail) + (0 if st.get("border-box") else vedges))
            fix = mh
        elif isinstance(st.get("height"), tuple):
            # a height with a percentage in it is of the containing block's height
            mh = max(0, px(st["height"], em, cbh))
            fix = mh
        draw0 = cx.draw
        cx.draw = False
        self.oof += 1
        self.fix_h = fix
        # out of the flow: nothing in it is on its container's first line
        watch, self.base_on = self.base_on, False
        ah = self.block(cx, a, 0, 0, avail, under, min_box_h=mh)[0]
        cx.draw = draw0
        ay = cby + top if top is not None else (cby + cbh - bottom - ah if bottom is not None else sy)
        if center_y:
            ay = cby + top + max(0, cbh - top - bottom - ah) // 2
        if "tx" in st:
            ax += px(st["tx"], em, aw)
        if "ty" in st:
            ay += px(st["ty"], em, ah)
        self.fix_h = fix
        self.block(cx, a, ax, ay, avail, under, min_box_h=mh)
        self.base_on = watch
        self.fix_h = None
        self.oof -= 1

    def atom_metrics(self, cx, it, sz, w, under):
        """An atomic inline box measured at its width: (its outer height px, the same exactly and
        its baseline under its margin-box top, both in 64ths of a px) as Chromium takes it
        (layout.rs atom_metrics)."""
        draw0 = cx.draw
        cx.draw = False
        watch = (self.base_on, self.base, self.last_on, self.last)
        watch64 = (self.base64, self.last64)
        self.base_on, self.base, self.last_on, self.last = True, None, True, None
        self.base64, self.last64 = None, None
        self.flex_w = sz
        h, _mt, _mb = self.block(cx, it, 0, 0, w, under)
        h64, _mt64, mb64 = self.ex
        first, last = self.base, self.last
        first64, last64 = self.base64, self.last64
        self.base_on, self.base, self.last_on, self.last = watch
        self.base64, self.last64 = watch64
        cx.draw = draw0
        tag = it.el.tag if it.el is not None else ""
        typ = (it.el.a.get("type") or "").lower() if it.el is not None else ""
        picture = tag in ("img", "svg", "canvas", "video", "audio", "iframe", "object", "embed")
        mark = tag == "input" and typ in ("checkbox", "radio", "range", "color", "image")
        disp = disp_of(it)
        first_line = tag in ("input", "select") or disp.endswith("flex") or disp.endswith("grid") or disp.endswith("table")
        clips = bool(it.st.get("ovx")) or bool(it.st.get("ovy")) or tag == "textarea"
        def line(p, e):
            # a line's baseline exactly when a line of text set it, and nothing moved it since
            if p is None:
                return h64
            return e if e is not None and M.round64(e) == p else p * 64
        if picture:
            bl = h64
        elif mark:
            bl = h64 - max(0, mb64)
        elif first_line:
            bl = line(first, first64)
        elif clips:
            bl = h64
        else:
            bl = line(last, last64)
        return h, h64, max(0, min(bl, max(h64, 0)))

    @staticmethod
    def atom_va(it):
        """A box's vertical-align among words: (M.VA_*, how far a length raises it, px)."""
        va = (it.st.get("valign") or "baseline").strip().lower()
        named = {"middle": M.VA_MIDDLE, "top": M.VA_TOP, "bottom": M.VA_BOTTOM, "text-top": M.VA_TEXT_TOP, "text-bottom": M.VA_TEXT_BOTTOM}
        if va in named:
            return named[va], 0
        up = 0.0
        try:
            if va.endswith("em"):
                up = float(va[:-2]) * it.st.get("font-size", v.ROOT_PX)
            elif va.endswith("px"):
                up = float(va[:-2])
        except ValueError:
            up = 0.0
        if up != up or up in (float("inf"), float("-inf")):
            up = 0.0
        return M.VA_BASELINE, int(round(up * sc()))

    def flow_runs(self, b, pieces, w):
        """The runs of a run of inline content with its atomic boxes among the words, each one a
        run of its own (M.OBJ) as wide as it wants (at most the line), white space collapsed
        across them all; and the boxes with their widths (layout.rs flow_runs)."""
        runs, boxes = [], []
        for p, see, deco in pieces:
            if p.atomic:
                # as wide as its content at its widest within the line, never under its least; its
                # least where that is what is asked (layout.rs)
                if self.least:
                    sz = max(0, self.min_content(p, w))
                elif self.inside > 0:
                    sz = max(0, self.intrinsic(p, w))
                else:
                    sz = self.fit_in(p, w, w)
                va, _up = self.atom_va(p)
                r = {"x": M.OBJ, "st": {"fz": fz_of(b.st)}, "ai": len(boxes), "aw": sz, "ah": 0, "ab": 0, "va": va}
                if lh64(b.st):
                    r["st"]["lq"] = lh64(b.st)
                if deco is not None:
                    r["dx"] = deco
                runs.append(r)
                boxes.append((p, sz))
            else:
                runs_of(p, runs, see, deco)
        return normalise(runs), boxes

    def inline_flow(self, cx, b, pieces, x, y, w, under, rem=0):
        """Inline content with atomic boxes in it, as a browser flows it (layout.rs inline_flow):
        the boxes among the words on the same lines, each on the line's baseline (or where its
        vertical-align puts it), the line never less than one line of the block's own text.
        Returns its exact height (64ths of a px); rem: how far past y its exact top is."""
        runs, boxes = self.flow_runs(b, pieces, w)
        if not runs:
            return 0
        hs = [0] * len(boxes)
        for r in runs:
            if isinstance(r.get("aw"), int):
                it, sz = boxes[r["ai"]]
                h, ah64, ab64 = self.atom_metrics(cx, it, sz, w, under)
                _va, up = self.atom_va(it)
                r["ah"], r["ab"] = ah64, ab64 + up * 64
                hs[r["ai"]] = h
        nst = face_st(b)
        acc = rem
        for ln in run_lines(runs):
            if not ln:
                # an empty line (two breaks in a row): one line of the block's own text high
                ln = [{"x": " ", "st": {"fz": fz_of(b.st)}}]
                if lh64(b.st):
                    ln[0]["st"]["lq"] = lh64(b.st)
            node = {"t": "text", "x": "".join(r["x"] for r in ln), "r": ln, "st": nst}
            wl = max(w, run_width(self.f, ln) + 4) if b.st.get("nowrap") else w
            at = r64(acc)
            top = y + at
            saved = (cx.fg, cx.bg)
            if b.st.get("color"):
                cx.fg = self.color(b.st["color"], under)
            cx.bg = self.color(under, (0, 0, 0, 1.0))
            M.RICH_REM[0] = acc - at * 64
            M.rich_text(cx, node, ln, x, top, wl)
            acc += M.RICH_H64[0]
            cx.fg, cx.bg = saved
            placed = list(M.ATOMS_AT)
            del M.ATOMS_AT[:]
            if self.base_on and self.base is None:
                # the first line of the box a row is measuring: where its baseline is
                self.base = top + M.FIRST_LA[0]
                self.base64 = top * 64 + M.FIRST_B64[0]
            if self.last_on:
                self.last = top + M.LAST_LA[0]
                self.last64 = top * 64 + M.LAST_B64[0]
            if cx.draw:
                for k, ax, ay, af in placed:
                    if k >= len(boxes):
                        continue
                    it, sz = boxes[k]
                    # drawn where the line put it, from its exact top (its edges where they fall);
                    # what is inside says nothing of this line's baseline (layout.rs)
                    watch = (self.base_on, self.last_on)
                    self.base_on, self.last_on = False, False
                    self.yf = af
                    # (its percentages are of the line's block, not of itself)
                    self.flex_w = sz
                    self.block(cx, it, ax, ay, w, under)
                    self.base_on, self.last_on = watch
                    if it.el is not None:
                        self.hits.append((ax, ay, sz, hs[k], it.el.tag, it.el.a.get("name") or it.el.a.get("id") or ""))
        return acc - rem

    def inline_max(self, b, pending, cbw):
        """One line of inline content, as wide as it wants: its words and boxes side by side, as
        inline_flow lays them on one line."""
        return M.ceil64(self.inline_max64(b, pending, cbw))

    def inline_max64(self, b, pending, cbw):
        """inline_max exactly (64ths of a px) (layout.rs)."""
        was, self.least = self.least, False
        runs, _boxes = self.flow_runs(b, inline_pieces(pending), cbw)
        self.least = was
        return run_width64(self.f, runs)

    def fit_in(self, b, room, cbw):
        """layout.rs fit_in: how wide a box shrunk to fit its content is with room for it."""
        want = self.intrinsic(b, cbw)
        if want > room and self.size_of(b.st.get("width")) is None and b.st.get("fit") not in (1, 2):
            want = min(want, max(room, self.min_content(b, cbw)))
        return max(0, want)

    def size_of(self, x):
        """layout.rs size_of: a length of a box's own while a width is asked for: None when it is
        auto, or a percentage of a width that is itself being worked out from what is in it."""
        return None if x is None or x == "auto" or (self.inside > 0 and isinstance(x, tuple)) else x

    def outer64(self, b, x, cbw):
        """layout.rs outer64: the outer width (64ths) of a box whose width is x."""
        inner, outer = edges64_of(b, cbw)
        w = px64(x, cbw)
        return (max(w, inner) if b.st.get("border-box") else max(w, 0) + inner) + outer

    def hold_most64(self, b, got, cbw):
        m = self.size_of(b.st.get("max-width"))
        return min(got, self.outer64(b, m, cbw)) if m is not None and b.text is None else got

    def least_said64(self, b, cbw):
        m = self.size_of(b.st.get("min-width"))
        return self.outer64(b, m, cbw) if m is not None and b.text is None else None

    def hold64(self, b, got, cbw):
        """layout.rs hold64: an outer width held to a box's max-width, then its min-width."""
        got = self.hold_most64(b, got, cbw)
        least = self.least_said64(b, cbw)
        return got if least is None else max(got, least)

    def hold(self, b, got, cbw):
        """hold64 in whole px."""
        if b.text is not None or ("max-width" not in b.st and "min-width" not in b.st):
            return got
        inner, outer = edges_of(b, cbw)
        em = b.st.get("font-size", v.ROOT_PX)

        def of(x):
            w = px(x, em, cbw)
            return (max(w, inner) if b.st.get("border-box") else max(w, 0) + inner) + outer
        m = self.size_of(b.st.get("max-width"))
        if m is not None:
            got = min(got, of(m))
        m = self.size_of(b.st.get("min-width"))
        return got if m is None else max(got, of(m))

    def intrinsic64(self, it, cbw):
        """layout.rs intrinsic64: a flex item's max-content outer width exactly (64ths of a px),
        its whole px, and whether the first is exact: a box of text has its padding, borders and
        margins as a browser keeps them and its words' own width; any other box is as item_max()
        has it (whole px). Not held to its min-width and max-width."""
        st = it.st
        disp = st.get("display") or ""
        tag = it.el.tag if it.el is not None else None
        plain = (it.text is None and tag not in ("input", "select", "textarea", "img", "canvas", "svg", "video", "audio", "iframe", "table")
                 and not disp.endswith("flex") and not disp.endswith("grid") and not disp.startswith("table")
                 and all(k.inline or k.text is not None or out_of_flow(k) for k in it.kids))
        if st.get("fit") == 1 or (st.get("fit") == 3 and self.inside == 0):
            # as wide as it can be at its least; or at its widest in the room of its row
            least = self.words_least64(it, cbw)
            exact = least is not None
            if not exact:
                least = self.min_content_of(it, cbw, False, True) * 64
            if st["fit"] == 1:
                return least, M.ceil64(least), exact
            most = self.intrinsic0_of(it, cbw, False, True) * 64
            if most > max(cbw * 64, least):
                return max(cbw * 64, least), 0, False
        if not plain:
            vv = self.item_max(it, cbw)
            return vv * 64, vv, False
        em = st.get("font-size", v.ROOT_PX)
        inner, outer = edges64_of(it, cbw)
        inner_px, outer_px = edges_of(it, cbw)
        wl = self.size_of(st.get("width"))
        if wl is not None:
            vp = max(0, px(wl, em, cbw))
            got = self.outer64(it, wl, cbw)
            whole = (max(vp, inner_px) if st.get("border-box") else vp + inner_px) + outer_px
        else:
            pending = [k for k in it.kids if not out_of_flow(k)]
            self.inside += 1
            t = self.inline_max64(it, pending, cbw) if pending else 0
            self.inside -= 1
            got = t + inner + outer
            whole = M.ceil64(t) + inner_px + outer_px
        return got, whole, True

    def intrinsic(self, b, cbw):
        """A box's max-content outer width (panel px), held between its min-width and max-width."""
        got = self.intrinsic0(b, cbw)
        return got if (b.inline and not b.atomic) else self.hold(b, got, cbw)

    def intrinsic0(self, b, cbw):
        return self.intrinsic0_of(b, cbw, True)

    def item_max(self, it, cbw):
        """A flex item's max-content width measured from the container's own children: the box as a
        block, whatever its own display says."""
        return self.intrinsic0_of(it, cbw, True, True)

    def intrinsic0_of(self, b, cbw, own, item=False):
        """A box's max-content outer width (panel px): one line of its text, the widest of
        its blocks, the sum of a flex row's items; by its content alone when own is False.
        item: the box is a flex item, a block whatever its own display says."""
        if b.text is not None or (b.inline and not b.atomic and not item):
            runs = []
            # placed out of the flow, an inline element is a box of its own: its words and its
            # edges (layout.rs)
            apart = out_of_flow(b) and b.text is None
            if apart:
                for k in b.kids:
                    runs_of(k, runs)
            else:
                runs_of(b, runs)
            # an inline element with a box of its own: its runs carry its edges already
            inner, outer = edges_of(b, cbw) if (b.text is None and (apart or deco_of(b) is None)) else (0, 0)
            return run_width(self.f, normalise(runs)) + inner + outer
        st = b.st
        inner, outer = edges_of(b, cbw)
        em = st.get("font-size", v.ROOT_PX)
        if own and self.size_of(st.get("width")) is not None:
            w = max(0, px(st["width"], em, cbw))
            return (max(w, inner) if st.get("border-box") else w + inner) + outer
        if own and st.get("fit") == 1:
            return self.min_content_of(b, cbw, False, item)
        if disp_of(b) == "table":
            mn, mx = self.table_minmax(b, cbw)
            return max(mx, mn) + inner + outer
        if b.el is not None and b.el.tag in ("input", "select", "textarea", "img", "canvas", "audio"):
            return self.control_w(b, cbw) + inner + outer
        if b.el is not None and b.el.tag == "svg":
            # its own width (picture_w); a shape alone, as wide as its natural size (layout.rs)
            r = self.picture_w(b, vedges_of(b, cbw))
            if r is None:
                r = int(round(SVG.Svg(b.el, v._walk).natural()[0] * sc()))
            return r + inner + outer
        if (st.get("display") or "").endswith("flex"):
            # a flex box at its widest: a row is its items side by side with its gaps between
            # them, a column its widest item; the items are the ones flex() lays out (each
            # element child, inline or not; loose text together; white space nothing)
            # (a row's sum exact, as flex() lays its items out, rounded up at the end) (layout.rs)
            column = st.get("flex-direction", "row").startswith("column")
            widths = []
            self.inside += 1
            for g in flex_groups(b):
                if len(g) == 1 and g[0].text is None:
                    got = self.intrinsic64(g[0], cbw)[0]
                    widths.append(self.hold64(g[0], got if column else self.by_basis64(g[0], got, cbw), cbw))
                else:
                    widths.append(self.inline_max64(b, g, cbw))
            self.inside -= 1
            if column:
                content = max(M.ceil64(w_) for w_ in widths) if widths else 0
            else:
                gap64 = int(st.get("gap", 0) * sc() * 64.0)
                content = M.ceil64(sum(widths) + gap64 * max(0, len(widths) - 1))
            got = content + inner + outer
            if not column and st.get("flex-wrap", "nowrap").startswith("wrap") and any(k.text is None and "basis" in k.st for k in b.kids):
                # a basis can make a wrapping row's sum less than its widest item is by itself
                return max(got, self.min_content_of(b, cbw, False, item))
            return got
        # a grid whose columns are all lengths: those and the gaps between them (layout.rs)
        if (st.get("display") or "").endswith("grid"):
            ws = grid_fixed_cols(st["grid"]) if st.get("grid") else None
            if ws is not None:
                gap_c = int(round(st.get("gap", 0) * sc()))
                return sum(ws) + gap_c * max(len(ws) - 1, 0) + inner + outer
        widths, pending = [], []
        self.inside += 1
        for k in b.kids + [None]:
            if k is not None and out_of_flow(k):
                continue
            if k is not None and k.inline:
                pending.append(k)
                continue
            if pending:
                widths.append(self.inline_max(b, pending, cbw))
                pending = []
            if k is not None:
                widths.append(self.intrinsic(k, cbw))
        self.inside -= 1
        return (max(widths) if widths else 0) + inner + outer

    def track_floor(self, it, cbw):
        """layout.rs track_floor: the least a grid's column can be for an item (outer panel px): its
        min-width when given; nothing for a box that clips or scrolls sideways; else its
        min-content width."""
        got = self.least_said64(it, cbw)
        if got is not None:
            return r64(got)
        if it.st.get("ovx"):
            return 0
        return self.min_content(it, cbw)

    def flex_floor64(self, it, cbw):
        """layout.rs flex_floor64: what a flex item may not shrink below (outer, 64ths of a px): its
        min-width when given; its padding and borders for a box that clips or scrolls sideways;
        else what is in it at its least, or its own width when that is less, never more than its
        max-width."""
        got = self.least_said64(it, cbw)
        if got is not None:
            return got
        inner, outer = edges64_of(it, cbw)
        if it.st.get("ovx"):
            return inner + outer
        got = self.words_least64(it, cbw)
        if got is None:
            got = self.min_content_of(it, cbw, False, True) * 64
        wl = self.size_of(it.st.get("width"))
        if wl is not None:
            got = min(got, self.outer64(it, wl, cbw))
        return self.hold_most64(it, got, cbw)

    def by_basis64(self, it, got, cbw):
        """layout.rs by_basis64: a flex item's part in how wide its row wants to be, by its
        flex-basis when it says one."""
        bs = self.size_of(it.st.get("basis"))
        if bs is None:
            return got
        base = self.outer64(it, bs, cbw)
        if it.st.get("shrink", 1.0) <= 0:
            got = max(got, base)
        if it.st.get("grow", 0) <= 0 and got > base:
            return max(base, self.flex_floor64(it, cbw))
        return got

    def item_least64(self, it, cbw, row):
        """layout.rs item_least64: a flex item's share of the least its row can be (outer, 64ths)."""
        wl = it.st.get("width")
        if wl not in (None, "auto") and not isinstance(wl, tuple):
            got = self.outer64(it, wl, cbw)
        elif it.st.get("fit") == 2:
            got = self.intrinsic64(it, cbw)[0]
        else:
            got = self.words_least64(it, cbw)
            if got is None:
                got = self.min_content_of(it, cbw, True, True) * 64
        return self.hold64(it, self.by_basis64(it, got, cbw) if row else got, cbw)

    def words_least64(self, it, cbw):
        """layout.rs words_least64: the least width of what is in a flex item that is a box of words,
        exactly (outer, 64ths of a px); None for any other box."""
        disp = it.st.get("display") or ""
        tag = it.el.tag if it.el is not None else None
        plain = (it.text is None
                 and tag not in ("input", "select", "textarea", "img", "canvas", "svg", "video", "audio", "iframe", "table")
                 and not disp.endswith("flex") and not disp.endswith("grid") and not disp.startswith("table")
                 and any(not out_of_flow(k) for k in it.kids)
                 and all(k.inline or k.text is not None or out_of_flow(k) for k in it.kids))
        if not plain:
            return None
        inner, outer = edges64_of(it, cbw)
        return self.line_least64(it, [k for k in it.kids if not out_of_flow(k)], cbw) + inner + outer

    def line_least64(self, b, pending, cbw):
        """layout.rs line_least64: the least width of a line's words and boxes (64ths of a px)."""
        nowrap = bool(b.st.get("nowrap"))
        self.inside += 1
        was, self.least = self.least, not nowrap
        runs, _boxes = self.flow_runs(b, inline_pieces(pending), cbw)
        self.least = was
        self.inside -= 1
        return run_width64(self.f, runs) if nowrap else run_min_width64(self.f, runs)

    def min_content(self, b, cbw):
        got = self.min_content_of(b, cbw, True)
        return got if (b.inline and not b.atomic) else self.hold(b, got, cbw)

    def min_content_of(self, b, cbw, own, item=False):
        """A box's min-content outer width (panel px): its longest word or widest unbreakable
        piece; a sized box its width (a percentage is not a size here); a control its own
        width unless it is fluid; a row that cannot wrap the sum of its items' floors. By its
        content alone when own is False (a table cell: its column settles its width). item:
        the box is a flex item, a block whatever its own display says."""
        if b.text is not None or (b.inline and not b.atomic and not item):
            runs = []
            # placed out of the flow, an inline element is a box of its own: its words and its
            # edges (layout.rs)
            apart = out_of_flow(b) and b.text is None
            if apart:
                for k in b.kids:
                    runs_of(k, runs)
            else:
                runs_of(b, runs)
            # an inline element with a box of its own: its runs carry its edges already
            inner, outer = edges_of(b, cbw) if (b.text is None and (apart or deco_of(b) is None)) else (0, 0)
            if b.st.get("nowrap"):
                return run_width(self.f, normalise(runs)) + inner + outer
            return run_min_width(self.f, normalise(runs)) + inner + outer
        st = b.st
        inner, outer = edges_of(b, cbw)
        em = st.get("font-size", v.ROOT_PX)
        if own and "width" in st and st["width"] != "auto" and not isinstance(st["width"], tuple):
            w = px(st["width"], em, cbw)
            return (w if st.get("border-box") else w + inner) + outer
        if own and st.get("fit") == 2:
            return self.intrinsic0_of(b, cbw, False, item)
        if disp_of(b) == "table":
            return self.table_minmax(b, cbw)[0] + inner + outer
        if b.el is not None and b.el.tag in ("input", "select", "textarea", "img", "canvas", "audio"):
            fluid = isinstance(st.get("width"), tuple) or isinstance(st.get("max-width"), tuple)
            return (0 if fluid else self.control_w(b, cbw)) + inner + outer
        if b.el is not None and b.el.tag == "svg":
            return inner + outer
        flex_box = (st.get("display") or "").endswith("flex")
        row_flex = flex_box and not st.get("flex-direction", "row").startswith("column")
        wraps = st.get("flex-wrap", "nowrap").startswith("wrap")
        if flex_box:
            # a flex box's least width is its items': each element child an item of its own,
            # inline or not (a segmented control's buttons, a header's figures), loose text
            # together, the white space between items nothing: the items flex() lays out.
            # A row that cannot wrap: the sum of what each can shrink to, and its gaps; one
            # that wraps, or a column: the widest item's least width.
            # Exact (64ths of a px), rounded up once, as flex() lays the row out (layout.rs)
            widths = []
            for g in flex_groups(b):
                if len(g) == 1 and g[0].text is None:
                    self.inside += 1
                    widths.append(self.item_least64(g[0], cbw, row_flex and not wraps))
                    self.inside -= 1
                else:
                    runs = []
                    for t in g:
                        runs_of(t, runs)
                    runs = normalise(runs)
                    widths.append(run_width64(self.f, runs) if st.get("nowrap") else run_min_width64(self.f, runs))
            if row_flex and not wraps:
                gap64 = int(st.get("gap", 0) * sc() * 64.0)
                content = M.ceil64(sum(widths) + gap64 * max(0, len(widths) - 1))
            else:
                content = M.ceil64(max(widths)) if widths else 0
            return content + inner + outer
        # a grid whose columns are all lengths: those and the gaps between them (layout.rs)
        if (st.get("display") or "").endswith("grid"):
            ws = grid_fixed_cols(st["grid"]) if st.get("grid") else None
            if ws is not None:
                gap_c = int(round(st.get("gap", 0) * sc()))
                return sum(ws) + gap_c * max(len(ws) - 1, 0) + inner + outer
        widths, pending = [], []
        for k in b.kids + [None]:
            if k is not None and out_of_flow(k):
                continue
            if k is not None and k.inline:
                pending.append(k)
                continue
            if pending:
                # words and boxes: the widest word or box (a line breaks around a box)
                widths.append(M.ceil64(self.line_least64(b, pending, cbw)))
                pending = []
            if k is not None:
                self.inside += 1
                widths.append(self.min_content(k, cbw))
                self.inside -= 1
        return (max(widths) if widths else 0) + inner + outer

    def picture_w(self, b, vedge):
        """layout.rs picture_w: a picture's content width when its CSS width is auto (a set
        height times its shape; else its own width; else, a shape alone, None)."""
        el, st = b.el, b.st
        z = sc()
        if el.tag == "svg":
            w, _h, ratio = SVG.Svg(el, v._walk).own_size()
            own_w = 300.0 if (w is None and ratio is None) else w
        elif el.tag == "img":
            nat = self.images.size(el.a.get("src"))
            if nat is not None:
                nw_, nh_ = float(nat[0]), float(nat[1])
                own_w, ratio = nw_, (nw_ / nh_ if nw_ > 0.0 and nh_ > 0.0 else None)
            else:
                own_w, ratio = 24.0, None
        elif el.tag == "canvas":
            cw_, ch_ = canvas_size(el)
            own_w, ratio = cw_, (cw_ / ch_ if cw_ > 0.0 and ch_ > 0.0 else None)
        else:
            return None
        hv = _css_px(st.get("height"))
        if ratio is not None and hv is not None:
            ch = hv * z - (float(vedge) if st.get("border-box") else 0.0)
            return int(round(max(ch, 0.0) * ratio))
        return int(round(own_w * z)) if own_w is not None else None

    def control_w(self, b, cbw):
        """A control's default content width (panel px): a text field about 20 characters,
        a select its longest option, a text area 20 columns; a picture its own (picture_w)."""
        el, st = b.el, b.st
        em = st.get("font-size", UA_CONTROL_PX)
        if el.tag in ("img", "canvas"):
            r = self.picture_w(b, vedges_of(b, cbw))
            return r if r is not None else 0
        if el.tag == "audio":
            # a browser's audio controls: 300 px across
            return int(round(300.0 * sc()))
        if el.tag == "svg":
            nw, _nh = SVG.Svg(el, v._walk).natural()
            return int(round(nw * sc()))
        if el.tag == "select":
            # measured in the face it is drawn in (a select may set its own family)
            f = M.fr_style(self.f, M.kind_for(st.get("font-weight", 400) >= 600, st.get("ff", 0), bool(st.get("italic"))), int(round(em * sc() * 64.0)))
            opts = [v._text(o) for o in v._walk(el) if o.tag == "option"] or [""]
            start, end, _top = select_room()
            return max(M.text_w(o, f) for o in opts) + start + end
        if el.tag == "textarea":
            # its columns of the font's figure width, and the room a browser keeps beside them
            try:
                cols = int((el.a.get("cols") or "").strip())
            except ValueError:
                cols = 0
            cols = cols if cols > 0 else 20
            f = M.fr_style(self.f, M.kind_for(st.get("font-weight", 400) >= 600, st.get("ff", 0), bool(st.get("italic"))), int(round(em * sc() * 64.0)))
            return cols * M.text_w("0", f) + int(round(4.5 * sc()))
        if (el.a.get("type") or "").lower() in ("submit", "button", "reset"):
            # a button input: as wide as its label, as a button is
            f = M.fr_style(self.f, M.kind_for(st.get("font-weight", 400) >= 600, st.get("ff", 0), bool(st.get("italic"))), int(round(em * sc() * 64.0)))
            return M.ceil64(M.text_w64(control_text(el)[0], f, ls64(st)))
        return field_w(self.f, b, em)

    def canvas_box(self, b, w, kid_h=None):
        """A canvas: a box of its own shape (its width and height attributes, 300 by 150 when not
        given) at the width given, as tall as that shape makes it unless its height is set (or
        its aspect-ratio gives its box one: kid_h). Nothing is drawn here: the engine's game
        frame shows what the page draws on it. Returns the content height."""
        st = b.st
        if "height" in st and st["height"] != "auto" and not isinstance(st["height"], tuple):
            return px(st["height"], st.get("font-size", v.ROOT_PX), w)
        if st.get("aspect") is not None and kid_h is not None and kid_h > 0:
            return kid_h
        aw, ah = canvas_size(b.el)
        return max(1, int(round(w * ah / aw)))

    def audio_box(self, cx, b, x, y, w, kid_h, rem):
        """layout.rs audio_box: an audio element with its controls, 300 by 54 px unless the page
        sizes it, its controls drawn as a browser draws them (draw_audio) where its box is
        exactly (rem: 64ths of a px past y). Returns the content height, to the pixel and exactly
        (64ths of a px)."""
        st = b.st
        s = sc()
        hv = st.get("height")
        if kid_h is not None and kid_h > 0:
            h, hf = kid_h, float(kid_h)
        elif isinstance(hv, (int, float)) and not isinstance(hv, bool):
            h, hf = int(round(hv * s)), hv * s
        else:
            h, hf = int(round(54.0 * s)), 54.0 * s
        mx = st.get("max-height")
        if isinstance(mx, (int, float)) and not isinstance(mx, bool) and round(mx * s) < h:
            h, hf = max(1, int(round(mx * s))), mx * s
        mn = st.get("min-height")
        if isinstance(mn, (int, float)) and not isinstance(mn, bool) and round(mn * s) > h:
            h, hf = int(round(mn * s)), mn * s
        if cx.draw and w > 0 and h > 0:
            draw_audio(cx.cv, self.f, x, y - cx.scroll, w, h, hf, rem / 64.0)
        return h, int(hf * 64.0)

    def image(self, cx, b, x, y, w, under, kid_h=None):
        """An image scaled into its box (the width given, the height from the picture's shape
        unless set); a dim box where the picture is missing. Returns the content height."""
        el, st = b.el, b.st
        nat = self.images.size(el.a.get("src"))
        em = st.get("font-size", v.ROOT_PX)
        if kid_h is not None and kid_h > 0:
            # the height its box was given (a percentage of a box of known height, a row that
            # stretches it): the picture fills it (layout.rs)
            h = kid_h
        elif "height" in st and st["height"] != "auto" and not isinstance(st["height"], tuple):
            h = px(st["height"], em, w)
        elif el.a.get("height") and not el.a.get("width") == None and nat is None:
            h = int(round(float(NUM(el.a["height"])) * sc()))
        elif nat and nat[0] > 0:
            h = max(1, int(round(w * nat[1] / float(nat[0]))))
        elif el.a.get("height"):
            try:
                h = int(round(float(NUM(el.a["height"])) * sc()))
            except ValueError:
                h = int(round(24 * sc()))
        else:
            h = int(round(24 * sc()))
        if cx.draw:
            if nat:
                self.images.draw(cx.cv, el.a.get("src"), x, y - cx.scroll, w, h)
            else:
                cx.cv.round_rect(x, y - cx.scroll, w, h, 4, M.mix(self.color(under, (0, 0, 0, 1.0)), 0x888888, 60))
        return h

    def svg(self, cx, b, x, y, w, under, kid_h=None):
        """An inline svg drawn into its box with the text colour as currentColor."""
        el, st = b.el, b.st
        em = st.get("font-size", v.ROOT_PX)
        sv = SVG.Svg(el, v._walk)
        nw, nh = sv.natural()
        if kid_h is not None and kid_h > 0:
            # the height its box was given: the drawing fills it (layout.rs pictured)
            h = kid_h
        elif "height" in st and st["height"] != "auto" and not isinstance(st["height"], tuple):
            h = px(st["height"], em, w)
        elif nw > 0:
            h = max(1, int(round(w * nh / float(nw))))
        else:
            h = int(round(nh * sc()))
        if cx.draw:
            # what the drawing is scaled to: its exact size on the screen where its box is that
            # rounded (a length in px, or its own width and height), as Chrome scales it; else its
            # box (layout.rs pictured)
            z = sc()
            cw, ch = _css_px(st.get("width")), _css_px(st.get("height"))
            ew = cw * z if cw is not None else nw * z
            if int(round(ew)) != w:
                ew = float(w)
            if ch is not None:
                eh = ch * z
            elif nw > 0.0:
                eh = ew * nh / nw
            else:
                eh = nh * z
            if int(round(eh)) != h:
                eh = float(h)
            sv.exact = (ew, eh)
            sv.z = z
            c = st.get("color") or (0, 0, 0, 1.0)
            cur = self.color(c, under)
            sv.draw(cx.cv, x, y - cx.scroll, w, h, ((cur >> 16) & 255, (cur >> 8) & 255, cur & 255))
        return h

    def control(self, cx, b, x, y, w, under):
        """A field, select or text area's own content: its text on one line (wrapped in a
        text area), the placeholder dimmed. Returns the content height."""
        st = b.st
        typ = (b.el.a.get("type") or "text").lower()
        if b.el.tag == "input" and typ in ("checkbox", "radio"):
            return 0  # (drawn with its box: native_mark)
        text, ph = control_text(b.el)
        size = fz_of(st, UA_CONTROL_PX)
        f = M.fr_style(self.f, M.kind_for(st.get("font-weight", 400) >= 600, st.get("ff", 0), bool(st.get("italic"))), size)
        lh = f.line_h if hasattr(f, "line_h") else int(size * 1.25)
        # a select's words stand in its own room (select_room): its top and bottom besides
        sel_start, sel_end, sel_top = select_room() if b.el.tag == "select" else (0, 0, 0)
        # a field's baseline is its text's (a row or a line setting boxes on one baseline asks)
        if self.base_on and self.base is None:
            self.base = y + sel_top + f.asc
        if self.last_on:
            self.last = y + sel_top + f.asc
        rows = 1
        if b.el.tag == "textarea":
            try:
                rows = max(1, int(b.el.a.get("rows", "2")))
            except ValueError:
                rows = 2
        if cx.draw and text:
            c = st.get("color") or (0, 0, 0, 1.0)
            fg = self.color(c, under)
            if ph:
                fg = M.mix(self.color(under, (0, 0, 0, 1.0)), fg, 140)  # a placeholder, dimmed
            rst = {"fz": size}
            if st.get("font-weight", 400) >= 600:
                rst["fw"] = 700  # drawn in the face it is measured in
            if st.get("ff"):
                rst["ff"] = st["ff"]
            if st.get("italic"):
                rst["it"] = 1
            if ls64(st):
                rst["ls"] = ls64(st)
            node = {"t": "text", "x": text, "r": [{"x": text, "st": rst}]}
            saved = (cx.fg, cx.bg)
            cx.fg, cx.bg = fg, self.color(under, (0, 0, 0, 1.0))
            if b.el.tag == "textarea":
                M.rich_text(cx, node, node["r"], x, y, w)
            elif b.el.tag == "select":
                # the chosen option, cut off where the arrow's room begins, and Chromium's arrow:
                # a chevron in the text's colour (layout.rs control)
                pick = text.rstrip("\u25be").rstrip()
                s_ = sc()
                abw, asz = int(15.0 * s_), int(8.0 * s_)
                lead, y = sel_start, y + sel_top
                room = max(0, w - lead - sel_end)
                wl = max(room, M.ceil64(M.text_w64(pick, f, ls64(st))) + 4)
                c0 = cx.cv.clip
                cx.cv.clip = (max(c0[0], x + lead), c0[1], min(c0[2], x + lead + room), c0[3])
                M.rich_text(cx, node, [{"x": pick, "st": rst}], x + lead, y, wl)
                cx.cv.clip = c0
                sb, self.sel_box = self.sel_box, None
                rin, mid = sb if sb is not None else (x + w, y - cx.scroll + _div0(lh, 2))
                ax = rin - _div0(abw + asz + 1, 2)
                if asz > 0 and ax >= x and mid - _div0(asz, 2) >= y - cx.scroll - lh and mid + _div0(asz, 2) <= y - cx.scroll + 2 * lh:
                    a, t = float(asz), 1.0
                    k = t / math.sqrt(2.0)
                    top = float(mid - _div0(asz, 4))
                    x0, bot = float(ax), top + a / 2.0
                    v = [(x0 + k, top - k), (x0 - k, top + k), (x0 + a / 2.0, bot + 2.0 * k), (x0 + a + k, top + k), (x0 + a - k, top - k), (x0 + a / 2.0, bot - 2.0 * k)]
                    ch = lambda q: max(0, min(255, int(q)))
                    SVG.Svg._fill(cx.cv, [v], (ch(c[0]), ch(c[1]), ch(c[2])), c[3], ax - 2, mid - asz, asz + 4, 2 * asz)
            else:
                # on one line, cut off at its edge, as a browser does (no "...")
                wl = max(w, M.ceil64(M.text_w64(text, f, ls64(st))) + 4)
                c0 = cx.cv.clip
                cx.cv.clip = (max(c0[0], x), c0[1], min(c0[2], x + w), c0[3])
                M.rich_text(cx, node, [{"x": text, "st": rst}], x, y, wl)
                cx.cv.clip = c0
            cx.fg, cx.bg = saved
        return lh * rows + 2 * sel_top

    def flex(self, cx, b, x, y, w, under, rem=0):
        """A flex container's items: a row (wrapping when asked) sized by basis, grow and
        shrink, placed by justify-content and align-items; or a column. Returns its height."""
        st = b.st
        column = st.get("flex-direction", "row").startswith("column")
        wrap = st.get("flex-wrap", "nowrap").startswith("wrap")
        gap_r = int(round(st.get("row-gap", st.get("gap", 0)) * sc()))
        # lines and a column's boxes go down the page exactly (64ths of a px) (layout.rs)
        gap_r64 = int(st.get("row-gap", st.get("gap", 0)) * sc() * 64.0)
        # the box's own inner height when it is taller than its line (block() says so for the
        # pass that draws): a one-line row is then that tall, so its items stretch or centre in it;
        # wrapped lines share it by align-content
        cross, self.cross_hint = self.cross_hint, None
        items, pending = [], []
        for k in b.kids + [None]:
            if k is not None and out_of_flow(k):
                self.static_pos[id(k)] = (x, y)
                continue
            if k is not None and k.text is not None:
                # only raw text groups into anonymous items; each element child is an item of
                # its own, laid out as a block (CSS blockifies flex items)
                if not k.text.strip():
                    continue
                pending.append(k)
                continue
            if k is not None and k.inline:
                k.inline = False
            if pending:
                anon = Box(None, b.st)
                anon.kids = pending
                anon.st = anon_style(b.st)
                items.append(anon)
                pending = []
            if k is not None:
                items.append(k)
        if not items:
            return 0
        # laid out in their order (lowest first; the page's order among equals; loose text 0) (layout.rs)
        items.sort(key=lambda it: it.st.get("order", 0) if it.el is not None else 0)
        align = st.get("align-items", "stretch")
        justify = st.get("justify-content", "flex-start")
        if column:
            acc = rem
            for i, it in enumerate(items):
                a = it.st.get("align-self", align)
                iw = w if a in ("stretch", "normal") else self.fit_in(it, w, w)
                ix = x + ((w - iw) // 2 if a == "center" else (w - iw if a in ("flex-end", "end", "right") else 0))
                at = r64(acc)
                self.yf = acc - at * 64
                self.block_item(cx, it, ix, y + at, (w, iw), under)
                acc += self.ex[0] + (gap_r64 if i < len(items) - 1 else 0)
            self.fex = acc - rem
            return r64(acc)
        # a row: along it everything is exact (64ths of a px) and each box is where its exact
        # edges round to, as a browser lays a row out (layout.rs flex). Each item's flex base
        # size: its basis, else its content at its widest; and its whole px, what its content
        # needs
        gap_c64 = int(st.get("gap", 0) * sc() * 64.0)
        w64 = w * 64
        fbases, wholes, approx = [], [], []
        for it in items:
            ist = it.st
            em = ist.get("font-size", v.ROOT_PX)
            if "basis" in ist:
                inner, outer = edges64_of(it, w)
                bv = px64(ist["basis"], w)
                # a border-box item's basis already counts its padding and border
                fbases.append((max(bv, inner) if ist.get("border-box") else bv + inner) + outer)
                wholes.append(0)
                approx.append(False)
            else:
                vv, whole, exact = self.intrinsic64(it, w)
                fbases.append(vv)
                wholes.append(whole)
                approx.append(not exact)
        # each item's size before its line is shared out: its basis, never less than its least
        # width; an item at its widest content is never under its least (layout.rs flex)
        floors, mosts = [], []
        for i, it in enumerate(items):
            f = self.flex_floor64(it, w)
            floors.append(min(f, fbases[i]) if ("basis" not in it.st and self.least_said64(it, w) is None) else f)
            mosts.append(self.hold_most64(it, I64_MAX, w))
        hyp = [max(min(fbases[i], mosts[i]), floors[i]) for i in range(len(items))]
        # a line is full when its exact sum could not fit (half a px to spare, and half a px
        # more for each box whose size is whole px) (layout.rs)
        lines, cur, used, loose = [], [], 0, 0
        for i, it in enumerate(items):
            need = hyp[i] + (gap_c64 if cur else 0)
            if wrap and cur and used + need > w64 + 32 * (loose + int(approx[i]) + 1):
                lines.append(cur)
                cur, used, loose = [], 0, 0
                need = hyp[i]
            cur.append(i)
            used += need
            loose += int(approx[i])
        lines.append(cur)
        # each line measured first (where its boxes go along it and how wide, their heights, its
        # own height), then the lines placed (layout.rs)
        done = []
        for line in lines:
            n = len(line)
            gaps = gap_c64 * (n - 1)
            hs = [hyp[i] for i in line]
            # shared out as layout.rs has it (CSS Flexbox 9.7): room to spare grows the items by their
            # share, none shrinks them by weight; one that would end outside what it may be is held
            # there and the rest share again
            growing = sum(hs) + gaps <= w64
            factor = [items[i].st.get("grow", 0) if growing else items[i].st.get("shrink", 1.0) for i in line]
            held = [factor[k] <= 0 or (fbases[i] > hs[k] if growing else fbases[i] < hs[k]) for k, i in enumerate(line)]
            sizes = [hs[k] if held[k] else fbases[i] for k, i in enumerate(line)]
            first = w64 - gaps - sum(sizes)
            own = [float(max(0, fbases[i] - sum(edges64_of(items[i], w)))) for i in line]
            lo = [floors[i] if growing else min(floors[i], hyp[i]) for i in line]
            if growing:
                lo = [min(hyp[i], max(floors[i], min(fbases[i], mosts[i]))) for i in line]
            hi = [max(mosts[i], lo[k]) for k, i in enumerate(line)]
            while True:
                weights = [0.0 if held[k] else (factor[k] if growing else factor[k] * own[k]) for k in range(n)]
                tw = sum(weights)
                if tw <= 0:
                    break
                tf = sum(factor[k] for k in range(n) if not held[k])
                room = w64 - gaps - sum(sizes)
                if tf < 1.0:
                    # factors that come to less than one take that much of the room
                    part = int(first * tf)
                    if abs(part) < abs(room):
                        room = part
                add = [int(room * wt / tw) for wt in weights]
                if growing and not held[n - 1]:
                    add[n - 1] += room - sum(add)
                target = [sizes[k] + add[k] for k in range(n)]
                low = [k for k in range(n) if not held[k] and target[k] < lo[k]]
                high = [k for k in range(n) if not held[k] and target[k] > hi[k]]
                if not low and not high:
                    sizes = [max(0, t_) for t_ in target]
                    break
                over = sum(lo[k] - target[k] for k in low) - sum(target[k] - hi[k] for k in high)
                if over >= 0:
                    for k in low:
                        sizes[k], held[k] = lo[k], True
                if over <= 0:
                    for k in high:
                        sizes[k], held[k] = hi[k], True
                if over == 0:
                    for k in range(n):
                        if not held[k]:
                            sizes[k] = target[k]
                    break
            # boxes that cannot shrink enough run past the line: negative room (layout.rs)
            free = w64 - sum(sizes) - gaps
            if growing:
                free = max(0, free)
            # with no room left a line centred, or at the end, stays so; spread out, it starts at
            # the start (space-between) or is centred (layout.rs)
            lead, between = 0, gap_c64
            if justify in ("center",):
                lead = _div0(free, 2)
            elif justify in ("flex-end", "end", "right"):
                lead = free
            elif justify == "space-between" and n > 1 and free > 0:
                between = gap_c64 + free // (n - 1)
            elif justify in ("space-around", "space-evenly") and free <= 0:
                lead = _div0(free, 2)
            elif justify == "space-around":
                lead = free // (2 * n)
                between = gap_c64 + free // n
            elif justify == "space-evenly":
                lead = free // (n + 1)
                between = gap_c64 + free // (n + 1)
            # auto margins take the line's free space before justify-content does: margin-left:
            # auto pushes a box, and what follows it, to the far end
            before, after, autos = [0] * n, [0] * n, []
            for k, i in enumerate(line):
                m4 = items[i].st.get("margin4") or [0, 0, 0, 0]
                if m4[3] == "auto":
                    autos.append((0, k))
                if m4[1] == "auto":
                    autos.append((1, k))
            if autos and free > 0:
                lead, between = 0, gap_c64
                for side, k in autos:
                    if side == 0:
                        before[k] += free // len(autos)
                    else:
                        after[k] += free // len(autos)
            # each box where its exact edges round to; one at its widest content or wider is
            # never narrower than that content needs in whole px (layout.rs)
            xs, ws = [], []
            at = lead
            for k, i in enumerate(line):
                at += before[k]
                x0 = r64(at)
                wk = r64(at + sizes[k]) - x0
                if sizes[k] >= fbases[i]:
                    wk = max(wk, wholes[i])
                xs.append(x0)
                ws.append(wk)
                at += sizes[k] + after[k] + (between if k + 1 < n else 0)
            reach = r64(at)
            # heights first (measured), then placed
            draw0 = cx.draw
            cx.draw = False
            heights = []
            heights64 = []
            # each box measured at the top of nowhere, the first line laid out in it saying
            # where its baseline is: boxes set on a baseline share the lowest of theirs
            # (layout.rs flex)
            watch = (self.base_on, self.base)
            watch64 = self.base64
            self.base64 = None
            self.base_on = True
            bases = []
            for k, i in enumerate(line):
                self.flex_w = ws[k]
                self.base = None
                kh, _kt, kmb = self.block(cx, items[i], 0, 0, w, under)
                heights.append(kh)
                heights64.append(self.ex[0])
                # a box with no line of its own stands on its foot
                bases.append(self.base if self.base is not None else kh - kmb)
            if cross is not None and len(lines) == 1:
                # a percentage height is of the row's own height: measured again against it
                for k, i in enumerate(line):
                    if isinstance(items[i].st.get("height"), tuple):
                        self.flex_w, self.pct_h = ws[k], cross
                        self.base = None
                        kh, _kt, kmb = self.block(cx, items[i], 0, 0, w, under)
                        heights[k] = kh
                        heights64[k] = self.ex[0]
                        bases[k] = self.base if self.base is not None else kh - kmb
            self.base_on, self.base = watch
            self.base64 = watch64
            aligns = [items[i].st.get("align-self", align) for i in line]
            on_base = [a in ("baseline", "first baseline") for a in aligns]
            low = max([bases[k] for k in range(len(line)) if on_base[k]], default=None)
            line_h = max(heights) if heights else 0
            # the line's exact height: its tallest box's, unless boxes on a baseline or the row's own
            # height make it taller (layout.rs)
            line_h64 = max(heights64) if heights64 else 0
            if low is not None:
                # a box moved down to the shared baseline may reach under the tallest box
                for k in range(len(line)):
                    if on_base[k]:
                        line_h = max(line_h, low - bases[k] + heights[k])
            if line_h > (max(heights) if heights else 0):
                line_h64 = line_h * 64
            if cross is not None and len(lines) == 1 and not wrap:
                # a one-line row's line is as tall as the row, whatever its boxes (layout.rs)
                line_h, line_h64 = cross, cross * 64
            cx.draw = draw0
            done.append([xs, ws, reach, heights, bases, aligns, on_base, low, line_h, line_h64])
        # a wrapping row taller than its lines (its height set, or stretched by the box around
        # it): what is left goes to its lines by align-content; normal (stretch) makes each line
        # taller by an even share (layout.rs)
        lead64 = between64 = 0
        if cross is not None and wrap:
            n = len(lines)
            free = cross * 64 - sum(d[9] for d in done) - gap_r64 * (n - 1)
            ac = st.get("align-content", "normal")
            if ac in ("flex-start", "start", "baseline", "first baseline", "last baseline"):
                pass
            elif ac in ("flex-end", "end"):
                lead64 = free
            elif ac == "center":
                lead64 = _div0(free, 2)
            elif ac == "space-between":
                if free > 0 and n > 1:
                    between64 = free // (n - 1)
            elif ac in ("space-around", "space-evenly"):
                # with no room left, centred
                parts = (n + 1, n + 1) if ac == "space-evenly" else (2 * n, n)
                if free > 0:
                    lead64, between64 = free // parts[0], free // parts[1]
                else:
                    lead64 = _div0(free, 2)
            elif free > 0:
                for d in done:
                    d[9] += free // n
                    d[8] = max(d[8], r64(d[9]))
        # each line where its exact top rounds to
        acc = rem + lead64
        for li, line in enumerate(lines):
            xs, ws, reach, heights, bases, aligns, on_base, low, line_h, line_h64 = done[li]
            at = r64(acc)
            line_hs = r64(acc + line_h64) - at
            if li == 0 and self.base_on and self.base is None:
                # this row is itself inside a box being measured for a baseline: its first
                # line's is its baseline-set boxes' shared one, else its first box's
                if low is not None:
                    self.base = y + at + low
                else:
                    a0 = aligns[0]
                    d0 = _div0(line_h - heights[0], 2) if a0 == "center" else (line_h - heights[0] if a0 in ("flex-end", "end") else 0)
                    self.base = y + at + d0 + bases[0]
            for k, i in enumerate(line):
                ix = x + xs[k]
                it = items[i]
                a = aligns[k]
                if a in ("center",):
                    # (an item taller than its line: centred over it, cut toward nothing as
                    # layout.rs divides)
                    dy = _div0(line_h - heights[k], 2)
                elif a in ("flex-end", "end"):
                    dy = line_h - heights[k]
                elif on_base[k]:
                    dy = (low if low is not None else bases[k]) - bases[k]
                else:
                    dy = 0
                stretch = max(line_hs, line_h) if a in ("stretch", "normal") and "height" not in it.st else 0
                if cx.draw:
                    self.flex_w = ws[k]
                    self.pct_h = cross if len(lines) == 1 else None
                    self.yf = acc - at * 64
                    self.block(cx, it, ix, y + at + dy, w, under, min_box_h=max(0, stretch - vmargins(it, w)) if stretch else 0)
            acc += line_h64 + (gap_r64 + between64 if li < len(lines) - 1 else 0)
        # for a scroller that settles on its items (scroll-snap): its first such item along the
        # row (where, how wide, which edge) and how far the row's items reach (layout.rs)
        first, reach = None, 0
        for li, line in enumerate(lines):
            xs, ws = done[li][0], done[li][1]
            for k, i in enumerate(line):
                al = items[i].st.get("snap-al", 0)
                if first is None and al:
                    first = (xs[k], ws[k], al)
            reach = max(reach, done[li][2])
        self.row_ext = (first[0], first[1], first[2], reach) if first is not None else None
        self.fex = acc - rem
        return r64(acc)

    def track_len(self, t, w):
        """One grid track bound in panel px: a length or a percentage; auto and content sizes 0."""
        t = (t or "").strip()
        if t.endswith("%"):
            try:
                return int(w * float(t[:-1]) / 100.0)
            except ValueError:
                return 0
        l = v._length(t, v.ROOT_PX, 0)
        return int(round(l * sc())) if l is not None else 0

    def grid_columns(self, tpl, w, gap, n_items, floors=None):
        """Column widths (panel px) for a grid-template-columns value at width w. Each track is a
        base size and a flex weight: fixed tracks keep their size, fr tracks share what is left,
        and a minmax(min, Nfr) track never goes below its min (one whose min is more than its
        share keeps the min, and the rest share again)."""
        tpl = (tpl or "").strip().lower()
        m = re.match(r"repeat\(\s*(auto-fit|auto-fill)\s*,\s*minmax\(\s*([^,]+),\s*([^)]+)\)\s*\)$", tpl)
        if m:
            mn = px(v._length(m.group(2), v.ROOT_PX, 0) or 0, v.ROOT_PX, w)
            n = max(1, (w + gap) // max(1, mn + gap))
            if m.group(1) == "auto-fit":
                n = max(1, min(n, n_items))
            room = float(max(0, w - gap * (n - 1)))
            return [int(round(room * (k + 1) / n)) - int(round(room * k / n)) for k in range(n)]
        m = re.match(r"repeat\(\s*(\d+)\s*,\s*(.+)\)$", tpl)
        if m:
            tpl = " ".join([m.group(2).strip()] * int(m.group(1)))
        parts = re.findall(r"minmax\([^)]*\)|[^\s]+", tpl)
        tracks = []  # (base px, fr weight; 0 = a fixed track)
        auto_min = []  # the track's minimum is its content's (1fr, minmax(auto, 1fr), auto), not a length
        for part in parts:
            if part.endswith("fr"):
                tracks.append((0, float(part[:-2] or 1)))
                auto_min.append(True)
            elif part.startswith("minmax("):
                lo, _, hi = part[7:-1].partition(",")
                base = self.track_len(lo, w)
                hi = hi.strip() or "1fr"
                if hi.endswith("fr"):
                    tracks.append((base, float(hi[:-2] or 1)))
                    auto_min.append(lo.strip() in ("auto", "min-content", "max-content"))
                else:
                    tracks.append((max(base, self.track_len(hi, w)), 0.0))
                    auto_min.append(False)
            elif part.endswith("%"):
                tracks.append((int(w * float(part[:-1]) / 100.0), 0.0))
                auto_min.append(False)
            else:
                l = v._length(part, v.ROOT_PX, 0)
                tracks.append((0, 1.0) if l is None else (int(round(l * sc())), 0.0))
                auto_min.append(l is None)
        if not tracks:
            return [w]
        if floors:
            # a flexible column is never narrower than the box that sits in it alone can go (a
            # browser's rule for 1fr): a lone box in one of twelve columns keeps its words whole
            for i in range(min(len(tracks), len(floors))):
                if auto_min[i] and tracks[i][1] > 0 and floors[i] > tracks[i][0]:
                    tracks[i] = (floors[i], tracks[i][1])
        free = w - gap * (len(tracks) - 1) - sum(t[0] for t in tracks if t[1] == 0)
        flex = [i for i, t in enumerate(tracks) if t[1] > 0]
        frozen = []
        while True:
            live = [i for i in flex if i not in frozen]
            space = max(0, free - sum(tracks[i][0] for i in frozen))
            tf = sum(tracks[i][1] for i in live) or 1.0
            over = [i for i in live if tracks[i][0] > int(space * tracks[i][1] / tf)]
            if not over:
                break
            frozen.extend(over)
        out = [t[0] for t in tracks]
        # the flexible tracks share the space exactly (layout.rs grid_columns): each ends where its
        # share so far ends, rounded
        at = 0.0
        for i in live:
            frm = int(round(at))
            at += space * tracks[i][1] / tf
            out[i] = int(round(at)) - frm
        return out

    def grid_col_of(self, st, n):
        """Where an item sits on n columns: (first column or None for the next free one, span),
        from grid-column (span N, a / b, a / span N, span N / b, 1 / -1) or its start and end."""
        spec = st.get("grid-column") or ""
        if spec:
            a, _, b = spec.partition("/")
            s, e = a.strip(), b.strip()
        else:
            s, e = st.get("grid-column-start") or "", st.get("grid-column-end") or ""
        s, e = s or "auto", e or "auto"

        def line(t):
            try:
                k = int(t)
            except ValueError:
                return None
            if k == 0:
                return None
            return min(max(k - 1, 0), n) if k > 0 else max(0, n + 1 + k)

        def spn(t):
            m = re.match(r"span\s+(\d+)$", t)
            return int(m.group(1)) if m else None

        if spn(s) is not None:
            le = line(e)
            return (max(0, le - spn(s)), spn(s)) if le is not None else (None, spn(s))
        ls = line(s)
        if ls is not None:
            if spn(e) is not None:
                return (ls, spn(e))
            le = line(e)
            if le is not None and le != ls:
                return (min(ls, le), abs(le - ls))
            return (ls, 1)
        if spn(e) is not None:
            return (None, spn(e))
        le = line(e)
        if le is not None:
            return (max(0, le - 1), 1)
        return (None, 1)

    def grid_place(self, items, n):
        """Each item's (row, first column, span) on n columns, placed row by row as a browser
        does (sparse): an item with a first column starts a new row if that column is behind."""
        out, row, col = [], 0, 0
        for it in items:
            start, span = self.grid_col_of(it.st, n)
            span = max(1, min(span, n))
            if start is not None:
                start = max(0, min(start, n - 1))
                span = min(span, n - start)
                if start < col:
                    row += 1
                col = start
            elif col + span > n:
                row += 1
                col = 0
            out.append((row, col, span))
            col += span
            if col >= n:
                row += 1
                col = 0
        return out

    def block_item(self, cx, b, x, y, wide, under, min_box_h=0):
        """layout.rs block_item: an item in a cell or column wide[0] across, wide[1] of its own."""
        if wide[1] != wide[0]:
            self.flex_w = wide[1]
        return self.block(cx, b, x, y, wide[0], under, min_box_h=min_box_h)

    def grid_across(self, grid, it, w):
        """layout.rs grid_across: how a grid item sits across its cell (w wide): (from the
        cell's left, its width); start, center or end: as wide as its content at its widest
        within the cell; stretch (normal) takes the cell."""
        own = it.st.get("justify-self") if it.el is not None else None
        if own == "auto":
            own = None
        k = grid_side(own if own is not None else grid.st.get("justify-items"))
        if k == 0:
            return 0, w
        iw = self.fit_in(it, w, w)
        return (_div0(w - iw, 2) if k == 1 else (w - iw if k == 3 else 0)), iw

    def grid_down(self, grid, it, rh64, ih64):
        """layout.rs grid_down: how far down its row (rh64 tall, 64ths) a grid item of its own
        height sits: None when it is stretched to the row, else from the row's top."""
        own = it.st.get("align-self") if it.el is not None else None
        if own == "auto":
            own = None
        k = grid_side(own if own is not None else grid.st.get("align-items"))
        if k == 0:
            return None
        if k == 1:
            return _div0(rh64 - ih64, 2)
        if k == 3:
            return rh64 - ih64
        return 0

    def grid_rows(self, cx, b, items, cols, lefts, gap_c, gap_r64, x, y, under, kid_h, rem):
        """layout.rs grid_rows: a grid whose rows are written out or whose items are put on rows:
        those with a row of their own first, the rest in order in the first free cells; each row
        its track's length, or its items' (one row high) within what its track allows; an item
        spanning rows as tall as they are with their gaps. Returns the height."""
        st = b.st
        n = max(len(cols), 1)
        tracks = grid_row_tracks(st.get("grid-rows") or "", kid_h)
        place = [(0, 0, 1, 1)] * len(items)
        taken = set()

        def free(r, c, cs, rs):
            return all(c + k < n and (r + q, c + k) not in taken for q in range(rs) for k in range(cs))
        for i, it in enumerate(items):
            ro = grid_row_of(it.st)
            if ro is None:
                continue
            r0, rs = ro
            c_at, span = self.grid_col_of(it.st, n)
            span = max(min(span, n), 1)
            if c_at is not None:
                c0 = max(min(c_at, n - 1), 0)
            else:
                c0 = next((c for c in range(n) if free(r0, c, span, rs)), 0)
            span = max(min(span, n - c0), 1)
            for q in range(rs):
                for k in range(span):
                    taken.add((r0 + q, c0 + k))
            place[i] = (r0, c0, span, rs)
        cur_r, cur_c = 0, 0
        for i, it in enumerate(items):
            if grid_row_of(it.st) is not None:
                continue
            c_at, span = self.grid_col_of(it.st, n)
            span = max(min(span, n), 1)
            r = cur_r
            c = max(min(c_at, n - 1), 0) if c_at is not None else cur_c
            if c_at is not None and c < cur_c:
                r += 1
            # one that does not fit in what is left of the row goes on to the next (grid_place)
            if c_at is None and c + span > n:
                c = 0
                r += 1
            while True:
                sp = max(min(span, n - c), 1)
                if free(r, c, sp, 1) or r > 10000:
                    break
                if c_at is not None:
                    r += 1
                else:
                    c += 1
                    if c + span > n:
                        c = 0
                        r += 1
            span = max(min(span, n - c), 1)
            for k in range(span):
                taken.add((r, c + k))
            place[i] = (r, c, span, 1)
            cur_r = r
            cur_c = c + span
            if cur_c >= n:
                cur_r += 1
                cur_c = 0
        rows = max(max((p[0] + p[3] for p in place), default=0), len(tracks))

        def width_of(p):
            c0 = p[1]
            c1 = min(c0 + p[2], len(cols))
            return sum(cols[c0:c1]) + gap_c * (p[2] - 1)
        # each row: its items one row high at their tallest, within what its track allows
        rh = [0] * rows
        fits = []
        draw0 = cx.draw
        cx.draw = False
        for k, it in enumerate(items):
            p = place[k]
            dx, iw = self.grid_across(b, it, width_of(p))
            self.block_item(cx, it, 0, 0, (width_of(p), iw), under)
            fits.append((dx, iw, self.ex[0]))
            if p[3] == 1:
                rh[p[0]] = max(rh[p[0]], self.ex[0])
        cx.draw = draw0
        for r in range(rows):
            lo, hi = tracks[r] if r < len(tracks) else (0, I64_MAX)
            rh[r] = min(max(rh[r], lo), hi)
        # a grid of a set height: its rows sized by what is in them share out what is left
        if kid_h is not None:
            used = sum(rh) + gap_r64 * max(rows - 1, 0)
            inner = kid_h * 64
            grow = [r for r in range(rows) if (tracks[r][1] == I64_MAX if r < len(tracks) else True)]
            if inner > used and grow:
                for r, a in zip(grow, share(inner - used, [0] * len(grow))):
                    rh[r] += a
        # each row's exact top, and the grid's height
        tops = []
        acc = rem
        for r in range(rows):
            tops.append(acc)
            acc += rh[r] + (gap_r64 if r + 1 < rows else 0)
        if cx.draw:
            for k, it in enumerate(items):
                p = place[k]
                r0 = p[0]
                r1 = max(min(p[0] + p[3], rows), r0 + 1) - 1
                at = r64(tops[r0])
                hgt = r64(tops[r1] + rh[r1]) - at
                w_ = width_of(p)
                dx, iw, ih64 = fits[k]
                dy64 = self.grid_down(b, it, tops[r1] + rh[r1] - tops[r0], ih64)
                if dy64 is None:
                    self.yf = tops[r0] - at * 64
                    self.block_item(cx, it, x + lefts[p[1]] + dx, y + at, (w_, iw), under, max(0, hgt - vmargins(it, w_)))
                else:
                    top = r64(tops[r0] + dy64)
                    self.yf = tops[r0] + dy64 - top * 64
                    self.block_item(cx, it, x + lefts[p[1]] + dx, y + top, (w_, iw), under)
        self.fex = acc - rem
        return r64(acc)

    def grid(self, cx, b, x, y, w, under, kid_h=None, rem=0):
        """A grid's items placed on its columns (spans and lines as written, the rest in order),
        each row as tall as its tallest item; a grid of a set height (kid_h) shares out what its
        rows leave of it among them. Returns height."""
        st = b.st
        for k in b.kids:
            if out_of_flow(k):
                self.static_pos[id(k)] = (x, y)
        # its items: each element child; loose text, a run of it together, in an anonymous box of
        # its own (what it inherits, nothing of the grid's own box), as a browser wraps it
        items, run = [], []
        for k in b.kids + [None]:
            if k is not None and out_of_flow(k):
                continue
            if k is not None and k.text is not None:
                if k.text.strip():
                    run.append(k)
                continue
            if run:
                anon = Box(None, b.st)
                anon.kids = run
                anon.st = anon_style(b.st)
                items.append(anon)
                run = []
            if k is not None:
                items.append(k)
        for k in items:
            k.inline = False
        if not items:
            return 0
        # placed in their order (lowest first; the page's order among equals) (layout.rs)
        items.sort(key=lambda it: it.st.get("order", 0) if it.el is not None else 0)
        gap_c = int(round(st.get("gap", 0) * sc()))
        # rows go down the page exactly (64ths of a px) (layout.rs)
        gap_r64 = int(st.get("row-gap", st.get("gap", 0)) * sc() * 64.0)
        cols = self.grid_columns(st.get("grid"), w, gap_c, len(items)) if st.get("grid") else [w]
        n = len(cols)
        place = self.grid_place(items, n)
        if st.get("grid") and n > 1:
            # what each column's lone boxes need at the least (their min-width, else their longest
            # word or widest fixed piece), then the columns again with those as floors
            floors = [0] * n
            for it, pl in zip(items, place):
                if pl[2] == 1:
                    floors[pl[1]] = max(floors[pl[1]], self.track_floor(it, w))
            if any(floors):
                cols = self.grid_columns(st.get("grid"), w, gap_c, len(items), floors)
        lefts = []
        acc = 0
        for c in range(n):
            lefts.append(acc)
            acc += cols[c] + gap_c
        # rows written out (grid-template-rows) or items put on rows of their own (grid-row)
        if st.get("grid-rows") is not None or any(grid_row_of(it.st) is not None for it in items):
            return self.grid_rows(cx, b, items, cols, lefts, gap_c, gap_r64, x, y, under, kid_h, rem)
        rows = max(p[0] for p in place) + 1
        plan = []  # each row's items, their widths, the row's height, how each sits (layout.rs)
        for r in range(rows):
            row = [(it, p) for it, p in zip(items, place) if p[0] == r]
            if not row:
                continue
            widths = [sum(cols[p[1]:p[1] + p[2]]) + gap_c * (p[2] - 1) for _it, p in row]
            draw0 = cx.draw
            cx.draw = False
            rh64 = 0
            fits = []
            for k, (it, _p) in enumerate(row):
                dx, iw = self.grid_across(b, it, widths[k])
                self.block_item(cx, it, 0, 0, (widths[k], iw), under)
                rh64 = max(rh64, self.ex[0])
                fits.append((dx, iw, self.ex[0]))
            cx.draw = draw0
            plan.append([row, widths, rh64, fits])
        # a grid of a set height: its rows share out what they leave of it (auto rows stretched)
        if kid_h is not None and plan:
            used = sum(p_[2] for p_ in plan) + gap_r64 * max(0, len(plan) - 1)
            inner = kid_h * 64
            if inner > used:
                for p_, a in zip(plan, share(inner - used, [0] * len(plan))):
                    p_[2] += a
        # each row where its exact top rounds to
        acc = rem
        for i, (row, widths, rh64, fits) in enumerate(plan):
            at = r64(acc)
            rh = r64(acc + rh64) - at
            if cx.draw:
                for k, (it, p) in enumerate(row):
                    dx, iw, ih64 = fits[k]
                    dy64 = self.grid_down(b, it, rh64, ih64)
                    if dy64 is None:
                        self.yf = acc - at * 64
                        self.block_item(cx, it, x + lefts[p[1]] + dx, y + at, (widths[k], iw), under, max(0, rh - vmargins(it, widths[k])))
                    else:
                        top = r64(acc + dy64)
                        self.yf = acc + dy64 - top * 64
                        self.block_item(cx, it, x + lefts[p[1]] + dx, y + top, (widths[k], iw), under)
            acc += rh64 + (gap_r64 if i < len(plan) - 1 else 0)
        self.fex = acc - rem
        return r64(acc)

    def table_cols(self, cells, ncols, b, w):
        """A table's columns (panel px): least and wanted widths, fixed (a cell set the width),
        the percentage a cell asked for with its padding and borders (layout.rs table_cols)."""
        n = ncols
        sh = 0 if b.st.get("collapse") else int(round((b.st.get("spacing") or (0, 0))[0] * sc()))
        cmin, cmax, fixed, fix_w, pct = [0] * n, [0] * n, [False] * n, [0] * n, [(0.0, 0)] * n
        for i in sorted(range(len(cells)), key=lambda q: cells[q].cs):
            c = cells[i]
            st = c.b.st
            em = st.get("font-size", v.ROOT_PX)
            inner, _o = edges_of(c.b, w)
            lo = self.min_content_of(c.b, w, False)
            hi = max(self.intrinsic0_of(c.b, w, False), lo)
            wv = st.get("width")
            spec = None
            if wv is not None and wv != "auto" and not isinstance(wv, tuple):
                sw = px(wv, em, w)
                sw = sw if st.get("border-box") else sw + inner
                lo = hi = max(lo, sw)
                spec = sw
            if c.cs == 1:
                cmin[c.col] = max(cmin[c.col], lo)
                cmax[c.col] = max(cmax[c.col], hi)
                if spec is not None:
                    fixed[c.col] = True
                    fix_w[c.col] = max(fix_w[c.col], spec)
                if isinstance(wv, tuple) and wv[0] == "%" and wv[1] > pct[c.col][0]:
                    pct[c.col] = (wv[1], 0 if st.get("border-box") else inner)
                continue
            span = list(range(c.col, min(c.col + c.cs, n)))
            gaps = sh * (len(span) - 1)
            have = sum(cmin[k] for k in span) + gaps
            if lo > have:
                for j, add in enumerate(share(lo - have, [cmax[k] for k in span])):
                    cmin[span[j]] += add
            have = sum(cmax[k] for k in span) + gaps
            if hi > have:
                for j, add in enumerate(share(hi - have, [cmax[k] for k in span])):
                    cmax[span[j]] += add
        for k in range(n):
            if fixed[k]:
                cmax[k] = max(fix_w[k], cmin[k])
            cmax[k] = max(cmax[k], cmin[k])
        return cmin, cmax, fixed, pct

    @staticmethod
    def table_gaps(b, n):
        if b.st.get("collapse") or n == 0:
            return 0
        return int(round((b.st.get("spacing") or (0, 0))[0] * sc())) * (n + 1)

    @staticmethod
    def table_fixed(b):
        return bool(b.st.get("table-fixed")) and b.st.get("width") not in (None, "auto")

    def table_minmax(self, b, w):
        """A table's least and wanted content width (panel px), its captions included."""
        _rows, cells, ncols, caps = table_grid(b)
        gaps = self.table_gaps(b, ncols)
        if self.table_fixed(b):
            mn = mx = gaps
        else:
            cmin, cmax, _f, _p = self.table_cols(cells, ncols, b, w)
            mn, mx = sum(cmin) + gaps, sum(cmax) + gaps
        for c in caps:
            mn = max(mn, self.min_content(c, w))
        return mn, max(mx, mn)

    def table_widths(self, cells, ncols, b, w, avail):
        """A table's column widths at content width w (layout.rs table_widths)."""
        n = ncols
        if n == 0:
            return []
        if self.table_fixed(b):
            ws = [None] * n
            for c in cells:
                if c.row != 0:
                    continue
                st = c.b.st
                inner, _o = edges_of(c.b, w)
                wv = st.get("width")
                one = None
                if wv is not None and wv != "auto" and not isinstance(wv, tuple):
                    sw = px(wv, st.get("font-size", v.ROOT_PX), w)
                    one = sw if st.get("border-box") else sw + inner
                elif isinstance(wv, tuple) and wv[0] == "%":
                    one = int(round(w * wv[1] / 100.0)) + (0 if st.get("border-box") else inner)
                if one is not None:
                    for j, part in enumerate(share(one, [1] * c.cs)):
                        if c.col + j < n:
                            ws[c.col + j] = part
            sett = sum(x or 0 for x in ws)
            free = [k for k in range(n) if ws[k] is None]
            out = [x or 0 for x in ws]
            if free:
                for j, part in enumerate(share(max(0, avail - sett), [1] * len(free))):
                    out[free[j]] = part
            elif avail > sett:
                base = list(out)
                for k, add in enumerate(share(avail - sett, base)):
                    out[k] += add
            return out
        cmin, cmax, fixed, pct = self.table_cols(cells, ncols, b, w)
        sized = list(fixed)
        for k in range(n):
            if pct[k][0] > 0 and not fixed[k]:
                want = int(round(w * pct[k][0] / 100.0)) + pct[k][1]
                cmax[k] = max(want, cmin[k])
                sized[k] = True
        for k in range(n):
            cmin[k] = min(cmin[k], cmax[k])
        smin, smax = sum(cmin), sum(cmax)
        if avail >= smax:
            out = list(cmax)
            free = [k for k in range(n) if not sized[k]]
            pick = free if free else list(range(n))
            for j, add in enumerate(share(avail - smax, [cmax[k] for k in pick])):
                out[pick[j]] += add
            return out
        if avail > smin:
            out = list(cmin)
            for k, add in enumerate(share(avail - smin, [cmax[k] - cmin[k] for k in range(n)])):
                out[k] += add
            return out
        return cmin

    def table(self, cx, b, x, y, w, under):
        """A table at content width w: its captions, then its grid of cells, each a block as
        wide as its columns and as tall as its rows, the row group's and row's backgrounds
        behind it; collapsed borders drawn once where two meet (layout.rs table)."""
        rows, cells, n, caps = table_grid(b)
        collapse = bool(b.st.get("collapse"))
        if collapse:
            sh = sv = 0
        else:
            spg = b.st.get("spacing") or (0, 0)
            sh, sv = int(round(spg[0] * sc())), int(round(spg[1] * sc()))
        nr = len(rows)
        h = 0
        below = bool(b.st.get("caption-bottom"))
        if not below:
            for c in caps:
                ch, _t, _b = self.block(cx, c, x, y + h, w, under)
                h += ch
        tb = cell_borders(b)
        ovc = [0] * max(1, n)
        ovr = [0] * max(1, nr)
        ov_l = ov_r = ov_t = ov_b = 0
        if collapse and n > 0:
            at = [[None] * n for _ in range(nr)]
            for i, c in enumerate(cells):
                for r in range(c.row, min(c.row + c.rs, nr)):
                    for k in range(c.col, min(c.col + c.cs, n)):
                        at[r][k] = i
            for r in range(nr):
                for k in range(n):
                    i = at[r][k]
                    if i is None:
                        continue
                    bi = cell_borders(cells[i].b)
                    if k + 1 < n:
                        j = at[r][k + 1]
                        if j is not None and j != i:
                            ovc[k] = max(ovc[k], min(bi[1], cell_borders(cells[j].b)[3]))
                    if r + 1 < nr:
                        j = at[r + 1][k]
                        if j is not None and j != i:
                            ovr[r] = max(ovr[r], min(bi[2], cell_borders(cells[j].b)[0]))
                    if k == 0:
                        ov_l = max(ov_l, min(tb[3], bi[3]))
                    if k + 1 == n:
                        ov_r = max(ov_r, min(tb[1], bi[1]))
                    if r == 0:
                        ov_t = max(ov_t, min(tb[0], bi[0]))
                    if r + 1 == nr:
                        ov_b = max(ov_b, min(tb[2], bi[2]))
        inner_ov = sum(ovc[:n - 1]) if n > 1 else 0
        avail = w - self.table_gaps(b, n) + ((ov_l + ov_r + inner_ov) if collapse else 0)
        widths = self.table_widths(cells, n, b, w, avail)
        colx = [0] * (n + 1)
        colx[0] = -ov_l if collapse else sh
        for k in range(n):
            colx[k + 1] = colx[k] + widths[k] + (-ovc[k] if collapse else sh)

        def span_w(c):
            last = min(c.col + c.cs, n) - 1
            return colx[last] + widths[last] - colx[c.col]
        rh = [0] * nr
        for r, (row, _g) in enumerate(rows):
            if row is not None:
                hv = row.st.get("height")
                if hv is not None and hv != "auto" and not isinstance(hv, tuple):
                    rh[r] = int(round(float(hv) * sc()))
        draw0 = cx.draw
        cx.draw = False
        cell_h = [0] * len(cells)
        for i, c in enumerate(cells):
            self.flex_w = span_w(c)
            watch, self.base_on = self.base_on, False
            ch, _t, _b = self.block(cx, c.b, 0, 0, span_w(c), under)
            self.base_on = watch
            cell_h[i] = ch
            if c.rs == 1:
                rh[c.row] = max(rh[c.row], ch)
        cx.draw = draw0
        for i, c in enumerate(cells):
            if c.rs > 1:
                last = min(c.row + c.rs, nr) - 1
                have = sum(rh[r] for r in range(c.row, last + 1)) + sum((-ovr[r] if collapse else sv) for r in range(c.row, last))
                if cell_h[i] > have:
                    rh[last] += cell_h[i] - have
        ry = [0] * (nr + 1)
        ry[0] = -ov_t if collapse else sv
        for r in range(nr):
            ry[r + 1] = ry[r] + rh[r] + (-ovr[r] if collapse else sv)
        gy = y + h
        grid_h = 0 if nr == 0 else (ry[nr] - ov_b if collapse else ry[nr])
        if cx.draw:
            for c in cells:
                row, group = rows[c.row]
                cxp, cyp = x + colx[c.col], gy + ry[c.row]
                last = min(c.row + c.rs, nr) - 1
                ch = ry[last] + rh[last] - ry[c.row]
                cw = span_w(c)
                cu = under
                for part in (group, row):
                    if part is not None and part.st.get("bg"):
                        bgc = part.st["bg"]
                        cx.cv.fill(cxp, cyp - cx.scroll, cw, ch, self.color(bgc, cu))
                        cu = v._over(bgc, cu)
                self.fix_h = ch
                self.flex_w = cw
                self.block(cx, c.b, cxp, cyp, cw, cu)
            left = x + colx[0]
            right = x + colx[n - 1] + widths[n - 1] if n > 0 else left
            seen = []
            for r, (row, group) in enumerate(rows):
                if row is not None:
                    self.row_box(row, left, gy + ry[r], right - left, rh[r])
                if group is not None:
                    if any(g is group for g in seen):
                        continue
                    seen.append(group)
                    last = r
                    q = r
                    while q < nr and rows[q][1] is group:
                        last = q
                        q += 1
                    self.row_box(group, left, gy + ry[r], right - left, ry[last] + rh[last] - ry[r])
        h += max(0, grid_h)
        if below:
            for c in caps:
                ch, _t, _b = self.block(cx, c, x, y + h, w, under)
                h += ch
        return h

    @staticmethod
    def row_box(b, x, y, w, h):
        if BOXES is not None:
            BOXES.append(box_line(b, x, y, w, h))

    def content(self, cx, b, x, y, w, under, measure):
        """The children of a block: block boxes stacked (adjacent margins collapsed), runs of
        inline content as wrapped text between them. Returns the content height."""
        draw0 = cx.draw
        kid_h, self.kid_h = self.kid_h, None
        absorb, self.absorb = self.absorb, False
        # the content's exact top: this far (64ths of a px) past y (layout.rs)
        rem, self.yf = self.yf, 0
        if measure:
            cx.draw = False
        if b.el is not None and b.el.tag == "audio":
            try:
                r, h64 = self.audio_box(cx, b, x, y, w, kid_h, rem)
                self.cex = (h64, 0)
                return r
            finally:
                cx.draw = draw0
                self.last_mb = 0
        if b.el is not None and b.el.tag in ("input", "select", "textarea", "img", "svg", "canvas"):
            try:
                if b.el.tag == "canvas":
                    r = self.canvas_box(b, w, kid_h)
                elif b.el.tag == "img":
                    r = self.image(cx, b, x, y, w, under, kid_h)
                elif b.el.tag == "svg":
                    r = self.svg(cx, b, x, y, w, under, kid_h)
                else:
                    r = self.control(cx, b, x, y, w, under)
                self.cex = (r * 64, 0)
                return r
            finally:
                cx.draw = draw0
                self.last_mb = 0
        disp = b.st.get("display") or ""
        if disp.endswith("flex") or disp.endswith("grid"):
            try:
                self.fex = None
                r = self.flex(cx, b, x, y, w, under, rem) if disp.endswith("flex") else self.grid(cx, b, x, y, w, under, kid_h, rem)
                self.cex = (self.fex if self.fex is not None else r * 64, 0)
                self.fex = None
                return r
            finally:
                cx.draw = draw0
                self.last_mb = 0
        if disp == "table":
            try:
                r = self.table(cx, b, x, y, w, under)
                self.cex = (r * 64, 0)
                return r
            finally:
                cx.draw = draw0
                self.last_mb = 0
        # where the content has got to down the page, exactly (64ths of a px past y): each child set
        # where its exact top rounds to (layout.rs)
        acc = rem
        # the first block child's top margin met with this box's own: it is already above the
        # box, so the child sits at the top of the content
        prev64 = INF64 if absorb else 0
        pending = []
        # the items of a list are numbered from its start (or an item's own value)
        li_n = 0
        if b.el is not None and b.el.tag == "ol":
            try:
                li_n = int((b.el.a.get("start") or "").strip()) - 1
            except ValueError:
                li_n = 0

        def flush_inline():
            nonlocal acc, prev64
            if not pending:
                return
            pieces = inline_pieces(pending)
            del pending[:]
            if any(p.atomic for p, _see, _deco in pieces):
                # boxes among the words
                at = r64(acc)
                acc += self.inline_flow(cx, b, pieces, x, y + at, w, under, acc - at * 64)
                prev64 = 0
                return
            flush_text(pieces)

        def flush_text(pieces):
            nonlocal acc, prev64
            runs = []
            for ib, see, deco in pieces:
                runs_of(ib, runs, see, deco)
            runs = normalise(runs)
            if not runs:
                return
            ta = b.st.get("text-align")
            base_fg = b.st.get("color")
            saved = (cx.fg, cx.bg)
            if base_fg:
                cx.fg = self.color(base_fg, under)
            cx.bg = self.color(under, (0, 0, 0, 1.0))
            for ln in run_lines(runs):
                if not ln:
                    # an empty line (two breaks in a row): one line of the block's own text high
                    ln = [{"x": " ", "st": {"fz": fz_of(b.st)}}]
                    if lh64(b.st):
                        ln[0]["st"]["lq"] = lh64(b.st)
                node = {"t": "text", "x": "".join(r["x"] for r in ln), "r": ln}
                node["st"] = face_st(b)
                # white-space: nowrap keeps the text on one line, however wide (the box's
                # overflow rule decides what of it shows)
                # a line cut short at a box's edge that clips it ends in an ellipsis
                # (text-overflow: ellipsis)
                if b.st.get("nowrap") and b.st.get("ellipsis") and b.st.get("ovx") and run_width(self.f, ln) > w:
                    ln = ellipsize_runs(self.f, ln, w)
                    node = {"t": "text", "x": "".join(r["x"] for r in ln), "r": ln}
                    node["st"] = face_st(b)
                wl = max(w, run_width(self.f, ln) + 4) if b.st.get("nowrap") else w
                # each paragraph from where the last exactly ends (layout.rs flush_inline)
                at = r64(acc)
                top = y + at
                M.RICH_REM[0] = acc - at * 64
                M.rich_text(cx, node, node["r"], x, top, wl)
                acc += M.RICH_H64[0]
                if self.base_on and self.base is None:
                    # the first line of the box a row is measuring: where its baseline is
                    self.base = top + M.FIRST_LA[0]
                    self.base64 = top * 64 + M.FIRST_B64[0]
                if self.last_on:
                    self.last = top + M.LAST_LA[0]
                    self.last64 = top * 64 + M.LAST_B64[0]
            cx.fg, cx.bg = saved
            prev64 = 0

        for k in b.kids:
            if out_of_flow(k):
                # where it would have sat: its place when it gives no top, left, right or bottom
                self.static_pos[id(k)] = (x, y + r64(acc))
                continue
            if k.inline:
                pending.append(k)
                continue
            flush_inline()
            if k.el is not None and k.el.tag == "li":
                try:
                    li_n = int((k.el.a.get("value") or "").strip())
                except ValueError:
                    li_n += 1
                self.li_num = li_n
            self.pct_h = kid_h
            self.flow_kid = True
            top = acc - min(prev64, eff_mt64(k))
            at = r64(top)
            self.yf = top - at * 64
            kh, kmt2, kmb = self.block(cx, k, x, y + at, w, under)
            k64, kmt64, kmb64 = self.ex
            if prev64 != INF64 and kh - kmt2 - kmb == 0 and collapses_through(k):
                # an empty block: its margins meet the ones before and after it (layout.rs)
                m_ = max(prev64, kmt64, kmb64)
                acc += m_ - prev64
                prev64 = m_
                continue
            acc = top + k64
            prev64 = kmb64
        flush_inline()
        cx.draw = draw0
        tail64 = 0 if prev64 == INF64 else prev64
        self.last_mb = r64(tail64)  # the margin below the content
        self.cex = (acc - rem, tail64)
        return r64(acc)


def NUM(s):
    """The number at the start of an attribute value ("24px" -> "24")."""
    m = re.match(r"\s*([-+]?\d*\.?\d+)", s or "")
    return m.group(1) if m else "0"


class ImageStore(object):
    """The page's images, found through the app's static folders (as the server reads its
    stylesheets), decoded with the engine's own PNG and JPEG decoders."""

    def __init__(self, dirs):
        self.dirs, self.imgs, self.scaled = list(dirs), {}, {}

    def _path(self, src):
        src = v.SAME_ORIGIN_RE.sub("", (src or "").strip()).split("?")[0]
        for prefix, d in self.dirs:
            if src.startswith(prefix.rstrip("/") + "/"):
                p = os.path.join(d, src[len(prefix.rstrip("/")) + 1:].replace("/", os.sep))
                if os.path.isfile(p) and ".." not in src:
                    return p
        return None

    def size(self, src):
        if src not in self.imgs:
            img, p = None, self._path(src)
            if p and os.path.getsize(p) <= 8 * 1024 * 1024:
                data = open(p, "rb").read()
                try:
                    img = M.JM.decode(data) if data[:2] == b"\xff\xd8" else M.PM.decode(data)
                except (M.PM.PngError, M.JM.JpegError):
                    img = None
            self.imgs[src] = img
        img = self.imgs[src]
        return (img[0], img[1]) if img else None

    def draw(self, cv, src, x, y, dw, dh):
        img = self.imgs.get(src)
        if not img or dw <= 0 or dh <= 0:
            return
        key = (src, dw, dh)
        if key not in self.scaled:
            self.scaled[key] = M.EM.box_scale(img[2], img[0], img[1], dw, dh)
        px_ = self.scaled[key]
        for row in range(dh):
            for col in range(dw):
                i = (row * dw + col) * 4
                if px_[i + 3]:
                    cv.blend_pm(x + col, y + row, px_[i], px_[i + 1], px_[i + 2], px_[i + 3])


def run_min_width(fonts, runs):
    """The widest unbreakable piece of styled runs (min-content of inline text): a word, with
    the pieces of neighbouring runs that touch it without a space."""
    return M.ceil64(run_min_width64(fonts, runs))


def run_min_width64(fonts, runs):
    """run_min_width exactly (64ths of a px: letter-spacing is not whole pixels) (layout.rs)."""
    best = cur = 0
    edges = deco_edges(runs)
    for i, r in enumerate(runs):
        # an inline element's edges go with its first and last words
        cur += edges[i][0]
        post = edges[i][1]
        if r.get("br"):
            best = max(best, cur)
            cur = 0
            continue
        if isinstance(r.get("aw"), int):
            # a box: a line may break before and after it
            best = max(best, cur + r["aw"] * 64 + post)
            cur = 0
            continue
        rst = r.get("st") or {}
        f = run_style(fonts, rst)
        ls = rst.get("ls", 0)
        for j, part in enumerate(r["x"].split(" ")):
            if j > 0:
                best = max(best, cur)
                cur = 0
            for k, piece in enumerate(M.hyphen_pieces(part)):
                if k > 0:
                    best = max(best, cur)
                    cur = 0
                cur += M.text_w64(piece, f, ls)
        cur += post
    return max(best, cur)


def ellipsize_runs(fonts, runs, w):
    """Runs cut to fit a width, an ellipsis where they stop (layout.rs ellipsize_runs)."""
    w64 = w * 64
    out, used = [], 0
    for r in runs:
        if r.get("br"):
            continue
        if isinstance(r.get("aw"), int):
            # a box goes whole or not at all
            if used + r["aw"] * 64 > w64:
                return out
            used += r["aw"] * 64
            out.append(r)
            continue
        rst = r.get("st") or {}
        f = run_style(fonts, rst)
        ls = rst.get("ls", 0)
        dots = M.text_w64("\u2026", f, ls)
        kept = ""
        for ch in r["x"]:
            nxt = kept + ch
            if used + M.text_w64(nxt, f, ls) + dots > w64:
                cut = dict(r)
                cut["x"] = kept + "\u2026"
                out.append(cut)
                return out
            kept = nxt
        used += M.text_w64(r["x"], f, ls)
        out.append(r)
    return out


def run_width(fonts, runs):
    """The width styled runs want unwrapped (max-content of inline text): the widest of the
    lines their line breaks make."""
    return M.ceil64(run_width64(fonts, runs))


def run_width64(fonts, runs):
    """run_width exactly (64ths of a px) (layout.rs)."""
    best, total = 0, 0
    edges = deco_edges(runs)
    for i, r in enumerate(runs):
        if r.get("br"):
            best = max(best, total)
            total = 0
            continue
        total += edges[i][0] + edges[i][1]
        if isinstance(r.get("aw"), int):
            total += r["aw"] * 64
            continue
        rst = r.get("st") or {}
        total += M.text_w64(r["x"], run_style(fonts, rst), rst.get("ls", 0))
    return max(best, total)


def edges_of(b, cbw):
    """Horizontal padding, borders and (non-auto) margins of a box, in panel px."""
    st = b.st
    em = st.get("font-size", v.ROOT_PX)
    p = st.get("padding4") or [0, 0, 0, 0]
    bw = st.get("border4") or [0, 0, 0, 0]
    m = st.get("margin4") or [0, 0, 0, 0]
    inner = px(p[1], em, cbw) + px(p[3], em, cbw) + bw_px(bw[1]) + bw_px(bw[3])
    outer = sum(px(z, em, cbw) for z in (m[1], m[3]) if z != "auto")
    return inner, outer


def edges64_of(b, cbw):
    """layout.rs edges64_of: horizontal padding + borders, and margins, exactly (64ths of a
    panel px)."""
    st = b.st
    p = st.get("padding4") or [0, 0, 0, 0]
    bw = st.get("border4") or [0, 0, 0, 0]
    m = st.get("margin4") or [0, 0, 0, 0]
    inner = px64(p[1], cbw) + px64(p[3], cbw) + (bw_px(bw[1]) + bw_px(bw[3])) * 64
    outer = sum(px64(z, cbw) for z in (m[1], m[3]) if z != "auto")
    return inner, outer


def vedges_of(b, cbw):
    """layout.rs vedges_of: a box's padding and borders down (panel px)."""
    st = b.st
    em = st.get("font-size", v.ROOT_PX)
    p = st.get("padding4") or [0, 0, 0, 0]
    bw = st.get("border4") or [0, 0, 0, 0]
    return px(p[0], em, cbw) + px(p[2], em, cbw) + bw_px(bw[0]) + bw_px(bw[2])


def margins_of(b):
    """A box's margins: the page's when it set them, else the browser's own for its tag."""
    st = b.st
    if st.get("margin-set") or b.el is None:
        return st.get("margin4") or [0, 0, 0, 0]
    return ua_margin(b.el.tag, st.get("font-size", v.ROOT_PX)) or st.get("margin4") or [0, 0, 0, 0]


def vmargins(b, cbw):
    """A box's top and bottom margins together, in panel px."""
    st = b.st
    em = st.get("font-size", v.ROOT_PX)
    m = margins_of(b)
    return px(m[0], em, cbw) + px(m[2], em, cbw)


def px64(x, cb):
    """layout.rs px64: a box length in 64ths of a panel px, cut toward zero (a browser's layout
    units)."""
    if isinstance(x, tuple):
        kind = x[0]
        if kind == "%":
            return int(cb * x[1] / 100.0 * 64.0)
        if kind == "lin":
            return int((x[1] * sc() + cb * x[2] / 100.0) * 64.0)
        return px(x, 0, cb) * 64
    if x == "auto" or x is None:
        return 0
    return int(float(x) * sc() * 64.0)


def r64(v_):
    """layout.rs r64: 64ths of a px to the whole pixel they fall in (half up)."""
    return M.round64(v_)


def snap_start(kind, ext, pl, pr, cw):
    """layout.rs snap_start: where a row that scrolls sideways and settles on its items starts,
    unscrolled: on its first item that settles (start, centre or end), within how far it scrolls,
    and for proximity only within a third of its width."""
    fx, fw, al, reach = ext
    pw = cw + pl + pr
    most = reach - cw
    if most <= 0:
        return 0
    at = pl + fx if al == 1 else (pl + fx + _div0(fw, 2) - _div0(pw, 2) if al == 2 else pl + fx + fw - pw)
    at = max(0, min(most, at))
    return 0 if kind == 1 and at * 3 > pw else at


def _div0(a, b):
    """Rust's integer division: cut toward zero (Python's // goes down)."""
    return -((-a) // b) if a < 0 else a // b


def kmt64_of(b):
    """layout.rs kmt64_of: a block's own top margin in 64ths of a px when it is a length."""
    m = margins_of(b)
    if not m or m[0] == "auto" or isinstance(m[0], tuple):
        return 0
    return int(float(m[0]) * sc() * 64.0)


def own_context(b):
    """Whether a box lays out its content as a world of its own (a formatting context: a flex,
    grid or table box, an inline block, a box that clips or scrolls, one out of the flow, a
    control or a picture): its margins never meet its children's (layout.rs own_context)."""
    d = disp_of(b)

    def clips(o):
        return bool(o) and o != "clip"
    return bool(b.atomic or b.el is None or d not in ("", "block", "list-item") or clips(b.st.get("ovx"))
                or clips(b.st.get("ovy")) or out_of_flow(b))


def has_atom_inside(bx):
    return any((k.atomic or (k.text is None and has_atom_inside(k))) and not out_of_flow(k) for k in bx.kids)


def first_flow_block(b):
    """The first box in a block's flow when it is a block box (its top margin can meet the
    block's); None when text or an inline box comes first (white space alone is nothing)."""
    for k in b.kids:
        if out_of_flow(k):
            continue
        if k.inline:
            if k.atomic or has_atom_inside(k):
                return None
            runs = []
            runs_of(k, runs)
            if not normalise(runs):
                continue
            return None
        return k
    return None


def zero_len(x):
    return (not isinstance(x, tuple) and x == 0) or (isinstance(x, tuple) and x[0] == "%" and x[1] == 0)


def top_open(b):
    """Whether a block's top margin meets its first child's: nothing between them."""
    bw = b.st.get("border4") or [0, 0, 0, 0]
    p = b.st.get("padding4") or [0, 0, 0, 0]
    return not own_context(b) and bw_px(bw[0]) == 0 and zero_len(p[0])


def eff_mt64(b):
    """A block's top margin as the flow it sits in sees it (64ths of a px): met by its first
    child's when nothing stands between them, the larger one standing for both (layout.rs)."""
    mt = kmt64_of(b)
    if top_open(b):
        k = first_flow_block(b)
        if k is not None:
            return max(mt, eff_mt64(k))
    return mt


class Ctx3d:
    """layout.rs Ctx3d: a 3D rendering context being drawn (a preserve-3d box's planes): the
    screen it is drawn onto, how near the eye what is drawn at each pixel is (larger: nearer),
    the matrix of the layer whose children are being drawn, the scroll and clip when it began,
    whether a layer's first (dark) drawing is going on, and what its planes left already landed
    (index ranges of hits, cx hits and boxes)."""

    def __init__(self, page, n, g, scroll0, clip):
        self.page = page
        self.depth = [-math.inf] * n
        self.g = g
        self.scroll0 = scroll0
        self.clip = clip
        self.quiet = True
        self.done = []


_F32 = struct.Struct("f")
_F32_05 = _F32.unpack(_F32.pack(0.05))[0]


def _f32(x):
    """Rust's `as f32`: the nearest single-precision value (too large: infinite)."""
    try:
        return _F32.unpack(_F32.pack(x))[0]
    except OverflowError:
        return math.copysign(math.inf, x)


def _num0(t):
    """Rust's parse::<i32>().unwrap_or(0)."""
    try:
        return int(t)
    except ValueError:
        return 0


def lay_layer(cx, c3, dark, light, h4, sw, rows, clip, p3d):
    """layout.rs lay_layer: a layer drawn twice (dark: over black, light: over white) laid
    through a plane's matrix h4 onto the screen, or onto a 3D context's screen where it is nearer
    the eye than what is drawn there (p3d: a preserve-3d box's own layer, behind its planes where
    they meet): bilinear, and where the layer is drawn smaller than it is, k by k points of it
    over each pixel."""
    hp = XF.plane(h4)
    inv = XF.invert3(hp)
    if inv is None:
        return
    # where on the layer anything was drawn
    u0, v0, u1, v1 = 1 << 31, 1 << 31, -1, -1
    blank_d, blank_l = [0] * sw, [0xFFFFFF] * sw
    for v_ in range(rows):
        lo_, hi_ = v_ * sw, (v_ + 1) * sw
        dr, lr = dark[lo_:hi_], light[lo_:hi_]
        if dr == blank_d and lr == blank_l:
            continue
        first = next(i for i in range(sw) if dr[i] != 0 or lr[i] != 0xFFFFFF)
        last = next(i for i in range(sw - 1, -1, -1) if dr[i] != 0 or lr[i] != 0xFFFFFF)
        u0, u1 = min(u0, first), max(u1, last)
        v0, v1 = min(v0, v_), max(v1, v_)
    if u1 < 0:
        return
    # the rows and columns that lands on, inside what may be drawn
    lo = [math.inf, math.inf]
    hi = [-math.inf, -math.inf]
    for u, v_ in ((u0, v0), (u1 + 1, v0), (u0, v1 + 1), (u1 + 1, v1 + 1)):
        px_, py_, pw_ = XF.map3(hp, float(u), float(v_))
        if pw_ <= 0.0:
            lo, hi = [0.0, 0.0], [float(sw), float(rows)]
            break
        lo = [min(lo[0], px_), min(lo[1], py_)]
        hi = [max(hi[0], px_), max(hi[1], py_)]
    x0 = max(int(math.floor(lo[0])) - 1, clip[0], 0)
    y0 = max(int(math.floor(lo[1])) - 1, clip[1], 0)
    x1 = min(int(math.ceil(hi[0])) + 1, clip[2], sw)
    y1 = min(int(math.ceil(hi[1])) + 1, clip[3], rows)

    def at(u, v_):
        if u < u0 or v_ < v0 or u > u1 or v_ > v1:
            return (0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
        i = v_ * sw + u
        d, l_ = dark[i], light[i]
        o = [0.0] * 6
        for c, sh in enumerate((16, 8, 0)):
            dc = (d >> sh) & 255
            lc = (l_ >> sh) & 255
            o[c] = float(dc)
            o[3 + c] = float(max(0, min(255, 255 - (lc - dc))))
        return o
    if c3 is not None:
        tgt, dep = c3.page, c3.depth
    else:
        tgt, dep = cx.cv.px, None

    def sample(u, v_):
        # the layer at a point (bilinear), none behind the eye or off what was drawn
        if hp[6] * u + hp[7] * v_ + hp[8] <= 0.0:
            return None
        su, sv = u - 0.5, v_ - 0.5
        if su < float(u0 - 1) or sv < float(v0 - 1) or su >= float(u1 + 1) or sv >= float(v1 + 1):
            return None
        iu, iv = math.floor(su), math.floor(sv)
        fu, fv = su - iu, sv - iv
        iu, iv = int(iu), int(iv)
        q = (at(iu, iv), at(iu + 1, iv), at(iu, iv + 1), at(iu + 1, iv + 1))
        wt = ((1.0 - fu) * (1.0 - fv), fu * (1.0 - fv), (1.0 - fu) * fv, fu * fv)
        acc = [0.0] * 6
        for k in range(4):
            qq = q[k]
            for c in range(6):
                acc[c] += qq[c] * wt[k]
        return acc
    for yy in range(y0, y1):
        for xx in range(x0, x1):
            # one point of the layer at the pixel's centre, as Chromium samples a turned layer
            u, v_, _w = XF.map3(inv, xx + 0.5, yy + 0.5)
            acc = sample(u, v_)
            if acc is None:
                continue
            if acc[3] + acc[4] + acc[5] <= 0.0:
                continue
            i = yy * sw + xx
            if dep is not None:
                # its depth there (larger: nearer the eye); drawn when nearer, and where it covers
                # most of the pixel that depth kept
                z = _f32(h4[2] * u + h4[6] * v_ + h4[14])
                d0 = dep[i]
                if (z <= _f32(d0 + _F32_05)) if p3d else (z < _f32(d0 - _F32_05)):
                    continue
                if acc[3] + acc[4] + acc[5] >= 382.5:
                    dep[i] = z
            d = tgt[i]
            out = 0
            for c, sh in enumerate((16, 8, 0)):
                dc = float((d >> sh) & 255)
                val = math.floor(acc[c] + dc * (255.0 - acc[3 + c]) / 255.0 + 0.5)
                val = max(0.0, min(255.0, val))
                out |= int(val) << sh
            tgt[i] = out


BOXES = None  # when a list: every block box the drawing pass places (tools/layoutcheck.py compares them)


def box_line(b, x, y, w, h):
    el = b.el
    tag = el.tag if el is not None else "anon"
    ident = ""
    if el is not None:
        if el.a.get("id"):
            ident = "#" + el.a["id"]
        elif (el.a.get("class") or "").split():
            ident = "." + el.a["class"].split()[0]
    return "%s%s %d %d %d %d" % (tag, ident, x, y, w, h)


def render(html, fonts, themes, static_dirs=(), height=None):
    """The page laid out at the panel's width; returns (canvas, content height)."""
    t = v._Tree()
    t.feed(html)
    t.close()
    sheets = v.page_sheets(t.root, t.scripts, list(static_dirs))
    styler = v.styler_for(sheets)
    html_el = next((e for e in v._walk(t.root) if e.tag == "html"), t.root)
    root = build(html_el, styler, [0])
    theme = next((x for x in themes if x.get("name", "").lower() == "cyber"), themes[0])
    page_bg_c = None
    for tag in ("html", "body"):
        el = next((e for e in v._walk(t.root) if e.tag == tag), None)
        if el is not None and styler.style(el).get("bg"):
            page_bg_c = styler.style(el)["bg"]
    page_bg = v._over(page_bg_c, (0, 0, 0, 1.0)) if page_bg_c else ((theme["bg"] >> 16) & 255, (theme["bg"] >> 8) & 255, theme["bg"] & 255, 1.0)
    if page_bg_c is None and html_el.tag == "html" and styler.style(html_el).get("dark"):
        page_bg = (18, 18, 18, 1.0)  # the browser's dark canvas (html's color-scheme dark) (layout.rs)
    lay = Layout(fonts, theme, static_dirs=static_dirs)
    lay.view_h = M.H
    # measure, then draw on a canvas as tall as the page
    probe = M.Canvas(0)
    cx = M.Ctx(probe, theme, fonts, {}, False, lay.color(page_bg, (0, 0, 0, 1.0)), theme["text"])
    total, _mt, _mb = lay.block(cx, root, 0, 0, M.W, page_bg) if root else (0, 0, 0)
    saved_h = M.H
    M.H = max(1, min(height or total, 16000))
    try:
        cv = M.Canvas(lay.color(page_bg, (0, 0, 0, 1.0)))
        cx = M.Ctx(cv, theme, fonts, {}, True, lay.color(page_bg, (0, 0, 0, 1.0)), theme["text"])
        if root:
            # boxes with no positioned box above them are placed against the first screen
            # (the page's top, one screen tall); pinned boxes too (on the board they then stay
            # put while the page scrolls). Negative z-index: under the page's content.
            tops = [] if root.st.get("position") in POSITIONED else lay.own_abs(root)
            pinned = lay.all_fixed(root)
            early = lay.abs_under_flow(root) if tops else set()

            def goes_under(a):
                return a.st.get("z", 0) < 0 or id(a) in early
            for a in tops + pinned:
                if goes_under(a):
                    lay.place_abs(cx, a, 0, 0, M.W, saved_h, page_bg)
            lay.block(cx, root, 0, 0, M.W, page_bg)
            for a in tops + pinned:
                if not goes_under(a):
                    lay.place_abs(cx, a, 0, 0, M.W, saved_h, page_bg)
    finally:
        M.H = saved_h
    return cv, total


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    page, out = argv[0], argv[1]
    if len(argv) > 2 and argv[2]:
        v.set_panel(argv[2])
        wh = argv[2].split(";")[0].split("x")
        M.W, M.H = int(wh[0]), int(wh[1])
    dirs = [("/static", argv[3])] if len(argv) > 3 else []
    fonts = M.load_fonts(os.environ.get("HOM3_FONTS", os.path.join(ROOT, "fonts")))
    themes = M.load_themes(os.path.join(ROOT, "client", "src", "theme.rs"))
    cv, total = render(open(page, encoding="utf-8", errors="replace").read(), fonts, themes, dirs)
    saved_h = M.H
    M.H = len(cv.px) // M.W  # the canvas is as tall as the page
    try:
        cv.png(out)
    finally:
        M.H = saved_h
    print("laid out %s -> %s (%d px tall)" % (page, out, total))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
