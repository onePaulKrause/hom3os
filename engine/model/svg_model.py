"""Inline SVG for the layout engine (reference): the shapes a page's icons and logos are made
of, drawn with the engine's own exact-area rasteriser (the one its text uses).
Covers path (M L H V C S Q T A Z, absolute and relative), rect (with rx), circle, ellipse,
line, polyline, polygon, g, transforms (translate, scale, rotate, matrix), viewBox with
meet fitting, fill and stroke (colours, none, currentColor, a gradient's first stop),
fill-opacity, stroke-opacity, opacity, stroke-width, inline style attributes. Not drawn:
text, images, clip paths, masks, markers, use. How a path's edges are rounded and what a
stroke's joins and ends do follow Skia's rules (THIRD_PARTY_NOTICES.md).
"""
import math
import re

import ttf_model as TT

NUM_RE = re.compile(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")
CMD_RE = re.compile(r"[MmLlHhVvCcSsQqTtAaZz]|[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")


def mat_mul(a, b):
    """a * b for 2x3 affine matrices (a applied after b)."""
    return (a[0] * b[0] + a[2] * b[1], a[1] * b[0] + a[3] * b[1],
            a[0] * b[2] + a[2] * b[3], a[1] * b[2] + a[3] * b[3],
            a[0] * b[4] + a[2] * b[5] + a[4], a[1] * b[4] + a[3] * b[5] + a[5])


def apply(m, x, y):
    return (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])


def parse_transform(s):
    m = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
    for name, args in re.findall(r"(matrix|translate|scale|rotate|skewX|skewY)\s*\(([^)]*)\)", s or ""):
        v = [float(x) for x in NUM_RE.findall(args)]
        if name == "translate":
            t = (1.0, 0.0, 0.0, 1.0, v[0] if v else 0.0, v[1] if len(v) > 1 else 0.0)
        elif name == "scale":
            t = (v[0] if v else 1.0, 0.0, 0.0, (v[1] if len(v) > 1 else (v[0] if v else 1.0)), 0.0, 0.0)
        elif name == "rotate":
            a = math.radians(v[0] if v else 0.0)
            t = (math.cos(a), math.sin(a), -math.sin(a), math.cos(a), 0.0, 0.0)
            if len(v) > 2:
                t = mat_mul(mat_mul((1, 0, 0, 1, v[1], v[2]), t), (1, 0, 0, 1, -v[1], -v[2]))
        elif name == "matrix" and len(v) >= 6:
            t = tuple(v[:6])
        elif name == "skewX":
            t = (1.0, 0.0, math.tan(math.radians(v[0] if v else 0)), 1.0, 0.0, 0.0)
        elif name == "skewY":
            t = (1.0, math.tan(math.radians(v[0] if v else 0)), 0.0, 1.0, 0.0, 0.0)
        else:
            continue
        m = mat_mul(m, t)
    return m


def arc_points(x1, y1, rx, ry, phi, large, sweep, x2, y2, scale):
    """An endpoint arc as points (SVG implementation notes F.6.5), in as many pieces as keep each
    within a 50th of a pixel of it at scale device px to the unit (svg.rs arc_points)."""
    if rx == 0 or ry == 0 or (x1 == x2 and y1 == y2):
        return [(x2, y2)]
    rx, ry = abs(rx), abs(ry)
    phi = math.radians(phi)
    cp, sp = math.cos(phi), math.sin(phi)
    dx, dy = (x1 - x2) / 2.0, (y1 - y2) / 2.0
    x1p = cp * dx + sp * dy
    y1p = -sp * dx + cp * dy
    lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry)
    if lam > 1:
        rx *= math.sqrt(lam)
        ry *= math.sqrt(lam)
    num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p
    den = rx * rx * y1p * y1p + ry * ry * x1p * x1p
    co = math.sqrt(max(0.0, num / den)) if den else 0.0
    if large == sweep:
        co = -co
    cxp, cyp = co * rx * y1p / ry, -co * ry * x1p / rx
    cx = cp * cxp - sp * cyp + (x1 + x2) / 2.0
    cy = sp * cxp + cp * cyp + (y1 + y2) / 2.0

    def ang(ux, uy, vx, vy):
        a = math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
        return a
    t1 = ang(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry)
    if not sweep and dt > 0:
        dt -= 2 * math.pi
    elif sweep and dt < 0:
        dt += 2 * math.pi
    steps = arc_steps(max(rx, ry) * scale, dt)
    out = []
    for i in range(1, steps + 1):
        t = t1 + dt * i / steps
        ex, ey = rx * math.cos(t), ry * math.sin(t)
        out.append((cp * ex - sp * ey + cx, sp * ex + cp * ey + cy))
    return out


def curve_steps(e):
    """How many straight pieces a curve is drawn in (svg.rs curve_steps)."""
    if e != e or e <= 0.0:
        return 1
    q = math.sqrt(e / 0.02)
    if q >= 256.0:
        return 256
    return max(int(math.ceil(q)), 1)


def path_polys(d, scale):
    """A path's d attribute as closed/open polylines (lists of points) in user units, its curves in
    pieces within a 50th of a pixel at scale device px to the unit (svg.rs path_polys)."""
    toks = CMD_RE.findall(d or "")
    polys, cur, start = [], [], (0.0, 0.0)
    x = y = 0.0
    last_c = last_q = None
    i, cmd = 0, None

    def nums(n):
        nonlocal i
        vals = []
        while len(vals) < n and i < len(toks) and not toks[i].isalpha():
            vals.append(float(toks[i]))
            i += 1
        return vals if len(vals) == n else None

    def bez3(p0, p1, p2, p3):
        ax, ay = p0[0] - 2.0 * p1[0] + p2[0], p0[1] - 2.0 * p1[1] + p2[1]
        bx, by = p1[0] - 2.0 * p2[0] + p3[0], p1[1] - 2.0 * p2[1] + p3[1]
        dd = max(math.sqrt(ax * ax + ay * ay), math.sqrt(bx * bx + by * by))
        steps = curve_steps(0.75 * dd * scale)
        pts = []
        for k in range(1, steps + 1):
            t = k / steps
            u = 1 - t
            pts.append((u * u * u * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t * t * t * p3[0],
                        u * u * u * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t * t * t * p3[1]))
        return pts

    def bez2(p0, p1, p2):
        ax, ay = p0[0] - 2.0 * p1[0] + p2[0], p0[1] - 2.0 * p1[1] + p2[1]
        steps = curve_steps(0.25 * math.sqrt(ax * ax + ay * ay) * scale)
        pts = []
        for k in range(1, steps + 1):
            t = k / steps
            u = 1 - t
            pts.append((u * u * p0[0] + 2 * u * t * p1[0] + t * t * p2[0], u * u * p0[1] + 2 * u * t * p1[1] + t * t * p2[1]))
        return pts

    while i < len(toks):
        t = toks[i]
        if t.isalpha():
            cmd = t
            i += 1
            if cmd in "Zz":
                if cur:
                    polys.append((cur, True))
                cur = []
                x, y = start
                last_c = last_q = None
                continue
        if cmd is None:
            break
        rel = cmd.islower()
        c = cmd.upper()
        if c == "M":
            v = nums(2)
            if v is None:
                break
            if cur:
                polys.append((cur, False))
            x, y = (x + v[0], y + v[1]) if rel else (v[0], v[1])
            start = (x, y)
            cur = [(x, y)]
            cmd = "l" if rel else "L"
            last_c = last_q = None
        elif c == "L":
            v = nums(2)
            if v is None:
                break
            x, y = (x + v[0], y + v[1]) if rel else (v[0], v[1])
            cur.append((x, y))
            last_c = last_q = None
        elif c == "H":
            v = nums(1)
            if v is None:
                break
            x = x + v[0] if rel else v[0]
            cur.append((x, y))
            last_c = last_q = None
        elif c == "V":
            v = nums(1)
            if v is None:
                break
            y = y + v[0] if rel else v[0]
            cur.append((x, y))
            last_c = last_q = None
        elif c in "CS":
            v = nums(6 if c == "C" else 4)
            if v is None:
                break
            if c == "C":
                p1 = (x + v[0], y + v[1]) if rel else (v[0], v[1])
                p2 = (x + v[2], y + v[3]) if rel else (v[2], v[3])
                p3 = (x + v[4], y + v[5]) if rel else (v[4], v[5])
            else:
                p1 = (2 * x - last_c[0], 2 * y - last_c[1]) if last_c else (x, y)
                p2 = (x + v[0], y + v[1]) if rel else (v[0], v[1])
                p3 = (x + v[2], y + v[3]) if rel else (v[2], v[3])
            cur.extend(bez3((x, y), p1, p2, p3))
            last_c, last_q = p2, None
            x, y = p3
        elif c in "QT":
            v = nums(4 if c == "Q" else 2)
            if v is None:
                break
            if c == "Q":
                p1 = (x + v[0], y + v[1]) if rel else (v[0], v[1])
                p2 = (x + v[2], y + v[3]) if rel else (v[2], v[3])
            else:
                p1 = (2 * x - last_q[0], 2 * y - last_q[1]) if last_q else (x, y)
                p2 = (x + v[0], y + v[1]) if rel else (v[0], v[1])
            cur.extend(bez2((x, y), p1, p2))
            last_q, last_c = p1, None
            x, y = p2
        elif c == "A":
            v = nums(7)
            if v is None:
                break
            ex, ey = (x + v[5], y + v[6]) if rel else (v[5], v[6])
            cur.extend(arc_points(x, y, v[0], v[1], v[2], v[3] != 0, v[4] != 0, ex, ey, scale))
            x, y = ex, ey
            last_c = last_q = None
        else:
            i += 1
    if cur:
        polys.append((cur, False))
    return polys


def rrect_pts(x, y, w, h, r):
    """A rounded rectangle's outline (device px), clockwise from its top right, each corner an
    arc of r (no more than half a side) in a segment for every two thirds of a pixel of radius,
    two at least (svg.rs rrect_pts)."""
    r = max(min(r, w / 2.0, h / 2.0), 0.0)
    if r <= 0.0:
        return [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
    k = max(int(math.ceil(r * 1.5)), 2)
    out = []
    for cx, cy, a0 in ((x + w - r, y + r, -90.0), (x + w - r, y + h - r, 0.0), (x + r, y + h - r, 90.0), (x + r, y + r, 180.0)):
        for i in range(k + 1):
            a = (a0 + 90.0 * float(i) / float(k)) * (math.pi / 180.0)
            out.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return out


def ring_pts(outer, inner):
    """One outline of the ring between two: the outer, a seam to the inner, the inner the other
    way round, and the seam back (their edges cancel) (svg.rs ring_pts)."""
    return list(outer) + [outer[0]] + list(reversed(inner)) + [inner[-1]]


def shape_polys(tag, a, scale):
    """A basic shape as polylines in user units, its curves in pieces as path_polys's at scale."""
    def f(k, d=0.0):
        try:
            return float(NUM_RE.search(a.get(k, "") or "").group(0))
        except (AttributeError, ValueError):
            return d
    if tag == "path":
        return path_polys(a.get("d", ""), scale)
    if tag == "rect":
        x, y, w, h = f("x"), f("y"), f("width"), f("height")
        rx = min(f("rx", f("ry")), w / 2.0) if w else 0
        if rx <= 0:
            return [([(x, y), (x + w, y), (x + w, y + h), (x, y + h)], True)]
        pts = []
        n = arc_steps(rx * scale, math.pi / 2)
        for cx, cy, a0 in ((x + w - rx, y + rx, -90), (x + w - rx, y + h - rx, 0), (x + rx, y + h - rx, 90), (x + rx, y + rx, 180)):
            for k in range(0, n + 1):
                t = math.radians(a0 + 90 * k / float(n))
                pts.append((cx + rx * math.cos(t), cy + rx * math.sin(t)))
        return [(pts, True)]
    if tag in ("circle", "ellipse"):
        cx, cy = f("cx"), f("cy")
        rx = f("r") if tag == "circle" else f("rx")
        ry = f("r") if tag == "circle" else f("ry")
        n = max(arc_steps(max(abs(rx), abs(ry)) * scale, 2.0 * math.pi), 8)
        return [([(cx + rx * math.cos(2 * math.pi * k / n), cy + ry * math.sin(2 * math.pi * k / n)) for k in range(n)], True)]
    if tag == "line":
        return [([(f("x1"), f("y1")), (f("x2"), f("y2"))], False)]
    if tag in ("polyline", "polygon"):
        v = [float(t) for t in NUM_RE.findall(a.get("points", ""))]
        pts = [(v[k], v[k + 1]) for k in range(0, len(v) - 1, 2)]
        return [(pts, tag == "polygon")]
    return []


def parse_color(s, current):
    """An SVG paint: (r, g, b) or None for none; currentColor -> current."""
    s = (s or "").strip()
    if not s or s.lower() == "none":
        return None
    if s.lower() == "currentcolor":
        return current
    m = re.match(r"^#([0-9a-fA-F]{3,8})$", s)
    if m:
        h = m.group(1)
        if len(h) in (3, 4):
            h = "".join(c * 2 for c in h[:3])
        if len(h) >= 6:
            return (int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16))
    m = re.match(r"^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)", s)
    if m:
        return tuple(min(255, int(float(m.group(k)))) for k in (1, 2, 3))
    named = {"black": (0, 0, 0), "white": (255, 255, 255), "red": (255, 0, 0), "green": (0, 128, 0), "blue": (0, 0, 255),
             "gray": (128, 128, 128), "grey": (128, 128, 128), "orange": (255, 165, 0), "yellow": (255, 255, 0),
             "gold": (255, 215, 0), "silver": (192, 192, 192), "transparent": None}
    return named.get(s.lower(), current)


def style_attrs(a):
    """Attributes with the inline style attribute folded in (style wins)."""
    out = dict(a)
    for part in (a.get("style") or "").split(";"):
        if ":" in part:
            k, v = part.split(":", 1)
            out[k.strip().lower()] = v.strip()
    return out



def fit_view(vb, par, x, y, w, h):
    """svg.rs fit_view: the viewBox fitted to the box as preserveAspectRatio says: (scale across,
    scale down, where the view's corner lands)."""
    w, h = float(w), float(h)
    if not (vb[2] > 0 and vb[3] > 0):
        return 1.0, 1.0, float(x), float(y)
    words = [t.lower() for t in par.split()]
    align = words[0] if words else "xmidymid"
    if align == "none":
        sx, sy = w / vb[2], h / vb[3]
        return sx, sy, x - vb[0] * sx, y - vb[1] * sy
    slice_ = len(words) > 1 and words[1] == "slice"
    s = max(w / vb[2], h / vb[3]) if slice_ else min(w / vb[2], h / vb[3])
    fx = 0.0 if align.startswith("xmin") else (1.0 if align.startswith("xmax") else 0.5)
    fy = 0.0 if align.endswith("ymin") else (1.0 if align.endswith("ymax") else 0.5)
    return s, s, x + (w - vb[2] * s) * fx - vb[0] * s, y + (h - vb[3] * s) * fy - vb[1] * s

def _paint_into(st, a):
    """An element's paint over what it inherits (svg.rs apply_paint): stroke-linecap, -linejoin and
    -miterlimit written inherit keep what is inherited."""
    for key in ("fill", "stroke", "stroke-width", "fill-opacity", "stroke-opacity"):
        if a.get(key) is not None:
            st[key] = a[key]
    for key in ("stroke-linecap", "stroke-linejoin", "stroke-miterlimit"):
        v = a.get(key)
        if v is not None and v.strip().lower() != "inherit":
            st[key] = v


def pen_of(st, width):
    """How a stroke is drawn (svg.rs Pen::of): (half its width, its ends 0 butt 1 round 2 square,
    its corners 0 miter 1 round 2 bevel, how far a mitred corner may reach in half widths)."""
    cap = {"round": 1, "square": 2}.get(str(st.get("stroke-linecap", "butt")).strip().lower(), 0)
    join = {"round": 1, "bevel": 2}.get(str(st.get("stroke-linejoin", "miter")).strip().lower(), 0)
    m = NUM_RE.search(str(st.get("stroke-miterlimit", "4")))
    limit = float(m.group(0)) if m else 4.0
    if not limit >= 1.0:  # below 1 is no limit at all: the initial 4
        limit = 4.0
    return (width / 2.0, cap, join, limit)


def _cut(v):
    """v toward 0 to a whole number (Rust's trunc: infinities and NaN as they are)."""
    return float(math.trunc(v)) if math.isfinite(v) else v


def _down(v):
    """v down to a whole number (Rust's floor: infinities and NaN as they are)."""
    return float(math.floor(v)) if math.isfinite(v) else v


def aaa_snap(polys):
    """A shape's points as Skia's analytic scan converter takes them (svg.rs aaa_snap): across to
    a 256th of a pixel (cut toward 0), down to the nearest quarter of one."""
    return [[(_cut(x * 256.0) / 256.0, _down(_cut(y * 256.0) / 256.0 * 4.0 + 0.5) / 4.0) for (x, y) in p] for p in polys]


def put_edge(r, x0, y0, x1, y1, w):
    """An edge into the raster (w px wide), cut where it crosses the raster's left and right
    sides, a part beyond either running down that side (svg.rs put_edge)."""
    if not (math.isfinite(x0) and math.isfinite(y0) and math.isfinite(x1) and math.isfinite(y1)):
        return
    cuts = []
    for side in (0.0, w):
        if (x0 < side) != (x1 < side):
            cuts.append((side - x0) / (x1 - x0))
    if len(cuts) == 2 and cuts[0] > cuts[1]:
        cuts.reverse()
    ax, ay = x0, y0
    for t in cuts:
        bx, by = x0 + (x1 - x0) * t, y0 + (y1 - y0) * t
        r.line(min(max(ax, 0.0), w), ay, min(max(bx, 0.0), w), by)
        ax, ay = bx, by
    r.line(min(max(ax, 0.0), w), ay, min(max(x1, 0.0), w), y1)


def arc_steps(r, sweep):
    """How many pieces an arc of radius r turning by sweep is drawn in (svg.rs arc_steps)."""
    if r != r or r <= 0.0:
        return 1
    st = 2.0 * math.acos(max(1.0 - 0.02 / r, -1.0))
    if not st > 0.0:
        return 256
    q = abs(sweep) / st
    if q != q:  # as Rust casts it: NaN to 0, then at least 1
        return 1
    if q >= 256.0:
        return 256
    return max(int(math.ceil(q)), 1)


def arc_mid(c, r, a0, sweep, out):
    """The points of an arc about c of radius r from angle a0 turning by sweep, between its ends
    (svg.rs arc_mid)."""
    n = arc_steps(r, sweep)
    for i in range(1, n):
        a = a0 + sweep * float(i) / float(n)
        out.append((c[0] + r * math.cos(a), c[1] + r * math.sin(a)))


def cap_mid(c, d, pen, out):
    """A stroke's end at c going out along the unit d, between the outline's points either side of
    it (svg.rs cap_mid)."""
    hw, cap = pen[0], pen[1]
    n = (-d[1], d[0])
    if cap == 2:
        out.append((c[0] + n[0] * hw + d[0] * hw, c[1] + n[1] * hw + d[1] * hw))
        out.append((c[0] - n[0] * hw + d[0] * hw, c[1] - n[1] * hw + d[1] * hw))
    elif cap == 1:
        arc_mid(c, hw, math.atan2(n[1], n[0]), -math.pi, out)


def side_pts(v, d1, d2, len1, len2, side, pen, out):
    """The outline's points round the corner at v on one side (svg.rs side_pts)."""
    hw, join, limit = pen[0], pen[2], pen[3]
    n1, n2 = (-d1[1], d1[0]), (-d2[1], d2[0])
    a = (v[0] + side * n1[0] * hw, v[1] + side * n1[1] * hw)
    b = (v[0] + side * n2[0] * hw, v[1] + side * n2[1] * hw)
    dot = d1[0] * d2[0] + d1[1] * d2[1]
    if 1.0 - dot <= 1.0 / 4096.0:
        out.append(a)
        out.append(b)
        return
    back = 1.0 + dot <= 1.0 / 4096.0
    cross = d1[0] * d2[1] - d1[1] * d2[0]
    half = math.sqrt((1.0 + dot) / 2.0)

    def meet():
        mx, my = side * (n1[0] + n2[0]), side * (n1[1] + n2[1])
        k = hw / half / math.sqrt(mx * mx + my * my)
        out.append((v[0] + mx * k, v[1] + my * k))

    if side == (-1.0 if cross > 0.0 else 1.0):
        out.append(a)
        if join == 1:
            a0 = math.atan2(side * n1[1], side * n1[0])
            if back:
                arc_mid(v, hw, a0, -side * math.pi, out)
            else:
                sw = math.atan2(side * n2[1], side * n2[0]) - a0
                if sw > math.pi:
                    sw -= 2.0 * math.pi
                elif sw < -math.pi:
                    sw += 2.0 * math.pi
                arc_mid(v, hw, a0, sw, out)
        elif join == 0:
            inv = 1.0 / limit
            if not back and ((dot == 0.0 and inv <= math.sqrt(0.5)) or half >= inv):
                meet()
        out.append(b)
    else:
        if not back and hw * math.sqrt((1.0 - dot) / 2.0) / half <= min(len1, len2):
            meet()
            return
        out.append(a)
        out.append(v)
        out.append(b)


def stroke_polys(dev, pen):
    """A stroke as the outline Skia gives it, one polygon a subpath (svg.rs stroke_polys)."""
    hw, cap = pen[0], pen[1]
    tol = 1.0 / 4096.0

    def same(a, b):
        return abs(a[0] - b[0]) <= tol and abs(a[1] - b[1]) <= tol

    out = []
    for pts, closed in dev:
        p = []
        for q in pts:
            if not p or not same(p[-1], q):
                p.append(q)
        if closed:
            while len(p) > 1 and same(p[0], p[-1]):
                p.pop()
        if not p:
            continue
        np_ = len(p)
        if np_ == 1:
            x, y = p[0]
            if cap == 1:
                n = arc_steps(hw, 2.0 * math.pi)
                out.append([(x + hw * math.cos(2.0 * math.pi * float(i) / float(n)), y + hw * math.sin(2.0 * math.pi * float(i) / float(n))) for i in range(n)])
            elif cap == 2:
                out.append([(x - hw, y - hw), (x + hw, y - hw), (x + hw, y + hw), (x - hw, y + hw)])
            continue
        m = np_ if closed else np_ - 1
        dirs, lens = [], []
        for i in range(m):
            a, b = p[i], p[(i + 1) % np_]
            dx, dy = b[0] - a[0], b[1] - a[1]
            ln = math.sqrt(dx * dx + dy * dy)
            dirs.append((dx / ln, dy / ln))
            lens.append(ln)
        left, right = [], []
        if not closed:
            n0 = (-dirs[0][1], dirs[0][0])
            left.append((p[0][0] + n0[0] * hw, p[0][1] + n0[1] * hw))
            right.append((p[0][0] - n0[0] * hw, p[0][1] - n0[1] * hw))
        for j in range(0 if closed else 1, m):
            i0 = (j + m - 1) % m
            side_pts(p[j], dirs[i0], dirs[j], lens[i0], lens[j], 1.0, pen, left)
            side_pts(p[j], dirs[i0], dirs[j], lens[i0], lens[j], -1.0, pen, right)
        if closed:
            out.append(ring_pts(left, right))
            continue
        e, de = p[np_ - 1], dirs[m - 1]
        ne = (-de[1], de[0])
        left.append((e[0] + ne[0] * hw, e[1] + ne[1] * hw))
        right.append((e[0] - ne[0] * hw, e[1] - ne[1] * hw))
        cap_mid(e, de, pen, left)
        left.extend(reversed(right))
        cap_mid(p[0], (-dirs[0][0], -dirs[0][1]), pen, left)
        out.append(left)
    return out


class Svg(object):
    """One inline <svg> element, drawn into a box."""

    def __init__(self, el, walk):
        self.el = el
        self.walk = walk
        a = style_attrs(el.a)
        vb = [float(x) for x in NUM_RE.findall(a.get("viewbox", a.get("viewBox", "")) or "")]
        self.vb = vb if len(vb) == 4 else None
        self.w_attr = self._len(a.get("width"))
        self.h_attr = self._len(a.get("height"))
        self.grads = {}
        # the size (device px) the drawing is scaled to where that is not its box's whole pixels
        # (svg.rs Svg.exact), and device px to a CSS px (Svg.z)
        self.exact = None
        self.z = 1.0
        self.grad_alpha = {}  # a gradient is drawn as one colour: as solid as its stops are on average
        for g in walk(el):
            if g.tag in ("lineargradient", "radialgradient") and g.a.get("id"):
                stops = [s for s in walk(g) if s.tag == "stop"]
                stop = stops[0] if stops else None
                sa = style_attrs(stop.a) if stop is not None else {}
                self.grads[g.a["id"]] = sa.get("stop-color")
                ops = []
                for s in stops:
                    try:
                        ops.append(max(0.0, min(1.0, float(style_attrs(s.a).get("stop-opacity", 1.0)))))
                    except ValueError:
                        ops.append(1.0)
                self.grad_alpha[g.a["id"]] = sum(ops) / len(ops) if ops else 1.0

    @staticmethod
    def _len(v):
        try:
            return float(NUM_RE.search(v).group(0)) if v and "%" not in v else None
        except (AttributeError, ValueError):
            return None

    def natural(self):
        """(width, height) in CSS px the way a browser sizes it: attributes, else the viewBox
        aspect at 300 px wide, else 300 x 150."""
        if self.w_attr and self.h_attr:
            return self.w_attr, self.h_attr
        if self.vb and self.vb[2] > 0 and self.vb[3] > 0:
            if self.w_attr:
                return self.w_attr, self.w_attr * self.vb[3] / self.vb[2]
            if self.h_attr:
                return self.h_attr * self.vb[2] / self.vb[3], self.h_attr
            return 300.0, 300.0 * self.vb[3] / self.vb[2]
        return self.w_attr or 300.0, self.h_attr or 150.0

    def own_size(self):
        """Its own width and height (CSS px) and shape (width over height), each None where it has
        none (svg.rs own_size)."""
        vr = self.vb[2] / self.vb[3] if self.vb and self.vb[2] > 0 and self.vb[3] > 0 else None
        ratio = vr
        if ratio is None and self.w_attr is not None and self.h_attr is not None and self.w_attr > 0 and self.h_attr > 0:
            ratio = self.w_attr / self.h_attr
        w = self.w_attr
        if w is None and self.h_attr is not None and vr is not None:
            w = self.h_attr * vr
        h = self.h_attr
        if h is None and self.w_attr is not None and vr is not None:
            h = self.w_attr / vr
        return w, h, ratio

    def has_ratio(self):
        """svg.rs has_ratio: whether it has a shape of its own (its width and height attributes,
        or a viewBox): what aspect-ratio: auto lets come first."""
        if self.w_attr is not None and self.h_attr is not None and self.w_attr > 0 and self.h_attr > 0:
            return True
        return bool(self.vb) and self.vb[2] > 0 and self.vb[3] > 0

    def draw(self, cv, x, y, w, h, current, under_rgb=None):
        """Draw into the box at (x, y) of w x h device px; current = (r, g, b) for currentColor."""
        if w <= 0 or h <= 0:
            return
        fw, fh = self.exact if self.exact else (float(w), float(h))
        vb = self.vb or [0.0, 0.0, float(self.w_attr if self.w_attr is not None else fw / self.z), float(self.h_attr if self.h_attr is not None else fh / self.z)]
        sx, sy, ox, oy = fit_view(vb, self.el.a.get("preserveaspectratio") or self.el.a.get("preserveAspectRatio") or "", x, y, fw, fh)
        base = (sx, 0.0, 0.0, sy, ox, oy)
        inh = {"fill": "black", "stroke": "none", "stroke-width": "1", "stroke-linecap": "butt", "stroke-linejoin": "miter", "stroke-miterlimit": "4", "opacity": 1.0}
        own = style_attrs(self.el.a)  # the svg element's own fill, stroke and width are inherited
        _paint_into(inh, own)
        try:
            inh["opacity"] = float(own.get("opacity", 1.0))
        except ValueError:
            pass
        self._draw_kids(cv, self.el, base, inh, current, x, y, w, h)

    def _draw_kids(self, cv, el, m, inh, current, bx, by, bw, bh):
        for k in el.kids:
            if not hasattr(k, "tag"):
                continue
            if k.tag in ("defs", "clippath", "mask", "marker", "symbol", "lineargradient", "radialgradient", "style", "title", "desc", "metadata"):
                continue
            a = style_attrs(k.a)
            if (a.get("display") or "").lower() == "none" or (a.get("visibility") or "").lower() == "hidden":
                continue
            st = dict(inh)
            _paint_into(st, a)
            try:
                st["opacity"] = inh["opacity"] * float(a.get("opacity", 1.0))
            except ValueError:
                pass
            km = mat_mul(m, parse_transform(a.get("transform"))) if a.get("transform") else m
            if k.tag == "g" or k.tag == "a" or k.tag == "switch":
                self._draw_kids(cv, k, km, st, current, bx, by, bw, bh)
                continue
            # the most a unit becomes across the screen: how finely curves are drawn
            flat = max(math.sqrt(km[0] * km[0] + km[1] * km[1]), math.sqrt(km[2] * km[2] + km[3] * km[3]))
            polys = shape_polys(k.tag, a, flat if flat > 0.0 else 1.0)
            if not polys:
                continue
            dev = [([apply(km, px, py) for (px, py) in pts], closed) for pts, closed in polys]
            # a plain rectangle square to the screen is drawn as one (exactly); any other shape as
            # a path, by Skia's analytic scan converter (aaa_snap)
            plain_rect = k.tag == "rect" and len(polys[0][0]) == 4 and km[1] == 0.0 and km[2] == 0.0
            fill = self._paint(st.get("fill"), current)
            if fill is not None:
                try:
                    fo = float(st.get("fill-opacity", 1.0)) * st["opacity"]
                except ValueError:
                    fo = st["opacity"]
                shapes = [pts for pts, _c in dev if len(pts) >= 3]
                if not plain_rect:
                    shapes = aaa_snap(shapes)
                self._fill(cv, shapes, fill, fo * self._paint_alpha(st.get("fill")), bx, by, bw, bh)
            stroke = self._paint(st.get("stroke"), current)
            if stroke is not None:
                # a width of 0 strokes nothing; a negative one is no width at all (the initial 1)
                try:
                    sw = float(NUM_RE.search(str(st.get("stroke-width", "1"))).group(0))
                except (AttributeError, ValueError):
                    sw = 1.0
                if sw < 0.0:
                    sw = 1.0
                if sw > 0.0:
                    scale = math.sqrt(abs(km[0] * km[3] - km[1] * km[2])) or 1.0
                    try:
                        so = float(st.get("stroke-opacity", 1.0)) * st["opacity"]
                    except ValueError:
                        so = st["opacity"]
                    pen = pen_of(st, max(0.5, sw * scale))
                    shapes = stroke_polys(dev, pen)
                    # a plain rectangle's frame with mitred corners is drawn as one
                    if not (plain_rect and pen[2] == 0 and pen[3] >= math.sqrt(2.0)):
                        shapes = aaa_snap(shapes)
                    self._fill(cv, shapes, stroke, so * self._paint_alpha(st.get("stroke")), bx, by, bw, bh)

    def _paint_alpha(self, v):
        """How solid a paint is of itself: a gradient's stops on average; any other paint 1."""
        m = re.match(r"url\(\s*#([^)\s]+)\s*\)", (v or "").strip())
        return self.grad_alpha.get(m.group(1), 1.0) if m else 1.0

    def _paint(self, v, current):
        v = (v or "").strip()
        m = re.match(r"url\(\s*#([^)\s]+)\s*\)", v)
        if m:
            g = self.grads.get(m.group(1))
            return parse_color(g, current) if g else current
        return parse_color(v, current)

    @staticmethod
    def _fill(cv, polys, rgb, opacity, bx, by, bw, bh):
        """Non-zero fill of polygons (device coords) within the box, blended with coverage: over
        the part of the box the shape can touch alone (svg.rs shape_box)."""
        if not polys or opacity <= 0 or bw <= 0 or bh <= 0:
            return
        lx = ly = float("inf")
        hx = hy = float("-inf")
        for pts in polys:
            for (x_, y_) in pts:
                lx, ly, hx, hy = min(lx, x_), min(ly, y_), max(hx, x_), max(hy, y_)
        if not (lx <= hx and ly <= hy):
            return
        x0 = max(int(max(math.floor(max(lx, -1e9)), -1e9)), bx)
        y0 = max(int(max(math.floor(max(ly, -1e9)), -1e9)), by)
        x1 = min(int(min(math.ceil(min(hx, 1e9)), 1e9)) + 1, bx + bw)
        y1 = min(int(min(math.ceil(min(hy, 1e9)), 1e9)) + 1, by + bh)
        if x1 <= x0 or y1 <= y0:
            return
        bx, by, bw, bh = x0, y0, x1 - x0, y1 - y0
        # consistent orientation, so overlapping pieces add instead of cancelling
        oriented = []
        for pts in polys:
            area = 0.0
            for (x0, y0), (x1, y1) in zip(pts, pts[1:] + pts[:1]):
                area += x0 * y1 - x1 * y0
            oriented.append(pts if area >= 0 else list(reversed(pts)))
        r = TT.Raster(bw, bh)
        for pts in oriented:
            for (x0, y0), (x1, y1) in zip(pts, pts[1:] + pts[:1]):
                put_edge(r, x0 - bx, y0 - by, x1 - bx, y1 - by, float(bw))
        cov = r.coverage()
        a_mul = max(0.0, min(1.0, opacity))
        for row in range(bh):
            for col in range(bw):
                c = cov[row * bw + col]
                if c:
                    a = int(c * a_mul)
                    if a:
                        cv.blend_pm(bx + col, by + row, rgb[0] * a // 255, rgb[1] * a // 255, rgb[2] * a // 255, a)
