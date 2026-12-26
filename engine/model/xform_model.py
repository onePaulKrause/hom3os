"""xform.rs: CSS transforms as a browser composes them, the same sums in the same order: the
matrix of a box's transform functions (2D and 3D) about its origin, the perspective its parent
gives it, and the plane it lands on as a homography from its own pixels to the screen's.
Matrices are 4 by 4, column by column (m[c * 4 + r]), as CSS writes matrix3d()."""
import math


class _NoMatrix(Exception):
    """A transform function that cannot be made a matrix (layout.rs: None)."""


def ident():
    m = [0.0] * 16
    m[0] = m[5] = m[10] = m[15] = 1.0
    return m


def mul(a, b):
    """The product a * b (b applied first)."""
    o = [0.0] * 16
    for c in range(4):
        for r in range(4):
            s = 0.0
            for k in range(4):
                s += a[k * 4 + r] * b[c * 4 + k]
            o[c * 4 + r] = s
    return o


def translate(x, y, z):
    m = ident()
    m[12], m[13], m[14] = x, y, z
    return m


def scale(x, y, z):
    m = ident()
    m[0], m[5], m[10] = x, y, z
    return m


def rotate3d(x, y, z, a):
    ln = math.sqrt(x * x + y * y + z * z)
    if ln == 0.0:
        return ident()
    x, y, z = x / ln, y / ln, z / ln
    sc = math.sin(a / 2.0) * math.cos(a / 2.0)
    sq = math.sin(a / 2.0) * math.sin(a / 2.0)
    m = ident()
    m[0] = 1.0 - 2.0 * (y * y + z * z) * sq
    m[1] = 2.0 * (x * y * sq + z * sc)
    m[2] = 2.0 * (x * z * sq - y * sc)
    m[4] = 2.0 * (x * y * sq - z * sc)
    m[5] = 1.0 - 2.0 * (x * x + z * z) * sq
    m[6] = 2.0 * (y * z * sq + x * sc)
    m[8] = 2.0 * (x * z * sq + y * sc)
    m[9] = 2.0 * (y * z * sq - x * sc)
    m[10] = 1.0 - 2.0 * (x * x + y * y) * sq
    return m


def perspective(d):
    m = ident()
    if d > 0.0:
        m[11] = -1.0 / d
    return m


def len_of(l, of, sc):
    """A box length of a size (panel px), exactly."""
    if isinstance(l, tuple):
        if l[0] == "%":
            return of * l[1] / 100.0
        if l[0] == "lin":
            return l[1] * sc + of * l[2] / 100.0
        vals = [p * sc + of * q / 100.0 for p, q in l[1][:3]]
        if l[0] == "min" and vals:
            r = math.inf
            for v_ in vals:
                r = min(r, v_)
            return r
        if l[0] == "max" and vals:
            r = -math.inf
            for v_ in vals:
                r = max(r, v_)
            return r
        if len(vals) == 3:
            return max(min(vals[1], vals[2]), vals[0])
        return 0.0
    if l == "auto" or l is None:
        return 0.0
    return l * sc


def matrix_of(ops, w, h, sc):
    """A box's transform functions as one matrix (panel px; percentages of its border box w by
    h); None when one cannot be made a matrix."""
    m = ident()
    try:
        for name, args in ops:
            def num(k):
                if k < len(args) and args[k][0] == "num":
                    return args[k][1]
                raise _NoMatrix()

            def ang(k):
                if k < len(args):
                    if args[k][0] == "ang":
                        return args[k][1]
                    if args[k][0] == "num" and args[k][1] == 0.0:
                        return 0.0
                raise _NoMatrix()

            def ln(k, of):
                if k < len(args):
                    if args[k][0] == "len":
                        return len_of(args[k][1], of, sc)
                    if args[k][0] == "num" and args[k][1] == 0.0:
                        return 0.0
                raise _NoMatrix()
            n = len(args)
            if name == "translate":
                f = translate(ln(0, w), ln(1, h) if n > 1 else 0.0, 0.0)
            elif name == "translatex":
                f = translate(ln(0, w), 0.0, 0.0)
            elif name == "translatey":
                f = translate(0.0, ln(0, h), 0.0)
            elif name == "translatez":
                f = translate(0.0, 0.0, ln(0, 0.0))
            elif name == "translate3d":
                f = translate(ln(0, w), ln(1, h), ln(2, 0.0))
            elif name == "scale":
                x = num(0)
                f = scale(x, num(1) if n > 1 else x, 1.0)
            elif name == "scalex":
                f = scale(num(0), 1.0, 1.0)
            elif name == "scaley":
                f = scale(1.0, num(0), 1.0)
            elif name == "scalez":
                f = scale(1.0, 1.0, num(0))
            elif name == "scale3d":
                f = scale(num(0), num(1), num(2))
            elif name in ("rotate", "rotatez"):
                f = rotate3d(0.0, 0.0, 1.0, ang(0))
            elif name == "rotatex":
                f = rotate3d(1.0, 0.0, 0.0, ang(0))
            elif name == "rotatey":
                f = rotate3d(0.0, 1.0, 0.0, ang(0))
            elif name == "rotate3d":
                f = rotate3d(num(0), num(1), num(2), ang(3))
            elif name in ("skew", "skewx", "skewy"):
                if name == "skewx":
                    ax, ay = ang(0), 0.0
                elif name == "skewy":
                    ax, ay = 0.0, ang(0)
                else:
                    ax, ay = ang(0), (ang(1) if n > 1 else 0.0)
                f = ident()
                f[4] = math.tan(ax)
                f[1] = math.tan(ay)
            elif name == "matrix":
                f = ident()
                f[0], f[1], f[4], f[5] = num(0), num(1), num(2), num(3)
                f[12] = num(4) * sc
                f[13] = num(5) * sc
            elif name == "matrix3d":
                f = [num(k) for k in range(16)]
                f[12] *= sc
                f[13] *= sc
                f[14] *= sc
            elif name == "perspective":
                f = perspective(ln(0, 0.0))
            else:
                return None
            m = mul(m, f)
    except _NoMatrix:
        return None
    return m


def plane(m):
    """The 3 by 3 homography (row by row) a matrix gives the plane z = 0."""
    return [m[0], m[4], m[12], m[1], m[5], m[13], m[3], m[7], m[15]]


def det3(h):
    """xform.rs det3: where the plane is in front of the eye, its sign is whether it shows its
    front (positive) or its back."""
    return h[0] * (h[4] * h[8] - h[5] * h[7]) + h[1] * (h[5] * h[6] - h[3] * h[8]) + h[2] * (h[3] * h[7] - h[4] * h[6])


def invert3(h):
    a = h[4] * h[8] - h[5] * h[7]
    b = h[5] * h[6] - h[3] * h[8]
    c = h[3] * h[7] - h[4] * h[6]
    det = h[0] * a + h[1] * b + h[2] * c
    if abs(det) < 1e-12:
        return None
    k = 1.0 / det
    return [a * k, (h[2] * h[7] - h[1] * h[8]) * k, (h[1] * h[5] - h[2] * h[4]) * k,
            b * k, (h[0] * h[8] - h[2] * h[6]) * k, (h[2] * h[3] - h[0] * h[5]) * k,
            c * k, (h[1] * h[6] - h[0] * h[7]) * k, (h[0] * h[4] - h[1] * h[3]) * k]


def map3(h, u, v):
    """Where a point of the plane lands: (x, y, w)."""
    w = h[6] * u + h[7] * v + h[8]
    x = h[0] * u + h[1] * v + h[2]
    y = h[3] * u + h[4] * v + h[5]
    if abs(w) < 1e-12:
        return x, y, w
    return x / w, y / w, w
