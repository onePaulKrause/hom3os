//! CSS transforms as a browser composes them: the matrix of a box's transform functions (2D and
//! 3D) about its origin, the perspective its parent gives it, and the plane the box lands on as
//! a homography from its own pixels to the screen's. Matrices are 4 by 4, column by column, as
//! CSS writes matrix3d(). The model's xform_model.py does the same sums in the same order.

use crate::css::{BoxLen, TfArg, TfOp};

/// A 4 by 4 matrix, column by column: m[c * 4 + r].
pub type M4 = [f64; 16];

pub fn ident() -> M4 {
    let mut m = [0.0; 16];
    m[0] = 1.0;
    m[5] = 1.0;
    m[10] = 1.0;
    m[15] = 1.0;
    m
}

/// a then b applied after it is mul(b, a): the product a * b.
pub fn mul(a: &M4, b: &M4) -> M4 {
    let mut o = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                s += a[k * 4 + r] * b[c * 4 + k];
            }
            o[c * 4 + r] = s;
        }
    }
    o
}

pub fn translate(x: f64, y: f64, z: f64) -> M4 {
    let mut m = ident();
    m[12] = x;
    m[13] = y;
    m[14] = z;
    m
}

fn scale(x: f64, y: f64, z: f64) -> M4 {
    let mut m = ident();
    m[0] = x;
    m[5] = y;
    m[10] = z;
    m
}

/// rotate3d(x, y, z, a) as the CSS spec writes it (its axis made a unit long).
fn rotate3d(x: f64, y: f64, z: f64, a: f64) -> M4 {
    let len = (x * x + y * y + z * z).sqrt();
    if len == 0.0 {
        return ident();
    }
    let (x, y, z) = (x / len, y / len, z / len);
    let sc = (a / 2.0).sin() * (a / 2.0).cos();
    let sq = (a / 2.0).sin() * (a / 2.0).sin();
    let mut m = ident();
    m[0] = 1.0 - 2.0 * (y * y + z * z) * sq;
    m[1] = 2.0 * (x * y * sq + z * sc);
    m[2] = 2.0 * (x * z * sq - y * sc);
    m[4] = 2.0 * (x * y * sq - z * sc);
    m[5] = 1.0 - 2.0 * (x * x + z * z) * sq;
    m[6] = 2.0 * (y * z * sq + x * sc);
    m[8] = 2.0 * (x * z * sq + y * sc);
    m[9] = 2.0 * (y * z * sq - x * sc);
    m[10] = 1.0 - 2.0 * (x * x + y * y) * sq;
    m
}

/// The perspective a distance (panel px) gives: what is nearer looks larger.
pub fn perspective(d: f64) -> M4 {
    let mut m = ident();
    if d > 0.0 {
        m[11] = -1.0 / d;
    }
    m
}

/// A box length of a size (panel px), exactly: a percentage of it, CSS px at the panel's scale.
pub fn len_of(l: BoxLen, of: f64, sc: f64) -> f64 {
    match l {
        BoxLen::Px(p) => p * sc,
        BoxLen::Pct(n) => of * n / 100.0,
        BoxLen::Lin(p, n) => p * sc + of * n / 100.0,
        BoxLen::Pick(kind, args, n) => {
            let vals: Vec<f64> = args[..(n as usize).min(3)].iter().map(|(p, q)| p * sc + of * q / 100.0).collect();
            match (kind, vals.len()) {
                (0, k) if k > 0 => vals.iter().copied().fold(f64::INFINITY, f64::min),
                (1, k) if k > 0 => vals.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                (_, 3) => vals[1].min(vals[2]).max(vals[0]),
                _ => 0.0,
            }
        }
        BoxLen::Auto => 0.0,
    }
}

/// A box's transform functions as one matrix (panel px; percentages of its border box, w by h),
/// each function applied after the one before it as CSS composes them; None when one of them
/// cannot be made a matrix (a missing argument).
pub fn matrix_of(ops: &[TfOp], w: f64, h: f64, sc: f64) -> Option<M4> {
    let mut m = ident();
    for o in ops {
        let num = |k: usize| -> Option<f64> {
            match o.args.get(k)? {
                TfArg::Num(n) => Some(*n),
                _ => None,
            }
        };
        let ang = |k: usize| -> Option<f64> {
            match o.args.get(k)? {
                TfArg::Ang(a) => Some(*a),
                TfArg::Num(n) if *n == 0.0 => Some(0.0),
                _ => None,
            }
        };
        let len = |k: usize, of: f64| -> Option<f64> {
            match o.args.get(k)? {
                TfArg::Len(l) => Some(len_of(*l, of, sc)),
                TfArg::Num(n) if *n == 0.0 => Some(0.0),
                _ => None,
            }
        };
        let n = o.args.len();
        let f = match o.name.as_str() {
            "translate" => translate(len(0, w)?, if n > 1 { len(1, h)? } else { 0.0 }, 0.0),
            "translatex" => translate(len(0, w)?, 0.0, 0.0),
            "translatey" => translate(0.0, len(0, h)?, 0.0),
            "translatez" => translate(0.0, 0.0, len(0, 0.0)?),
            "translate3d" => translate(len(0, w)?, len(1, h)?, len(2, 0.0)?),
            "scale" => {
                let x = num(0)?;
                scale(x, if n > 1 { num(1)? } else { x }, 1.0)
            }
            "scalex" => scale(num(0)?, 1.0, 1.0),
            "scaley" => scale(1.0, num(0)?, 1.0),
            "scalez" => scale(1.0, 1.0, num(0)?),
            "scale3d" => scale(num(0)?, num(1)?, num(2)?),
            "rotate" | "rotatez" => rotate3d(0.0, 0.0, 1.0, ang(0)?),
            "rotatex" => rotate3d(1.0, 0.0, 0.0, ang(0)?),
            "rotatey" => rotate3d(0.0, 1.0, 0.0, ang(0)?),
            "rotate3d" => rotate3d(num(0)?, num(1)?, num(2)?, ang(3)?),
            "skew" | "skewx" | "skewy" => {
                let (ax, ay) = match o.name.as_str() {
                    "skewx" => (ang(0)?, 0.0),
                    "skewy" => (0.0, ang(0)?),
                    _ => (ang(0)?, if n > 1 { ang(1)? } else { 0.0 }),
                };
                let mut s = ident();
                s[4] = ax.tan();
                s[1] = ay.tan();
                s
            }
            "matrix" => {
                let mut s = ident();
                s[0] = num(0)?;
                s[1] = num(1)?;
                s[4] = num(2)?;
                s[5] = num(3)?;
                s[12] = num(4)? * sc;
                s[13] = num(5)? * sc;
                s
            }
            "matrix3d" => {
                let mut s = [0.0; 16];
                for (k, v) in s.iter_mut().enumerate() {
                    *v = num(k)?;
                }
                // its moves are CSS px: at the panel's scale
                s[12] *= sc;
                s[13] *= sc;
                s[14] *= sc;
                s
            }
            "perspective" => perspective(len(0, 0.0)?),
            _ => return None,
        };
        m = mul(&m, &f);
    }
    Some(m)
}

/// The 3 by 3 homography (row by row) a matrix gives the plane z = 0: (u, v, 1) to (x w, y w, w).
pub fn plane(m: &M4) -> [f64; 9] {
    [m[0], m[4], m[12], m[1], m[5], m[13], m[3], m[7], m[15]]
}

/// A 3 by 3 matrix's inverse (row by row), None when it has none.
/// The determinant of a plane's homography: where the plane is in front of the eye, its sign is
/// whether the plane shows its front (positive) or its back.
pub fn det3(h: &[f64; 9]) -> f64 {
    h[0] * (h[4] * h[8] - h[5] * h[7]) + h[1] * (h[5] * h[6] - h[3] * h[8]) + h[2] * (h[3] * h[7] - h[4] * h[6])
}

pub fn invert3(h: &[f64; 9]) -> Option<[f64; 9]> {
    let a = h[4] * h[8] - h[5] * h[7];
    let b = h[5] * h[6] - h[3] * h[8];
    let c = h[3] * h[7] - h[4] * h[6];
    let det = h[0] * a + h[1] * b + h[2] * c;
    if det.abs() < 1e-12 {
        return None;
    }
    let k = 1.0 / det;
    Some([
        a * k,
        (h[2] * h[7] - h[1] * h[8]) * k,
        (h[1] * h[5] - h[2] * h[4]) * k,
        b * k,
        (h[0] * h[8] - h[2] * h[6]) * k,
        (h[2] * h[3] - h[0] * h[5]) * k,
        c * k,
        (h[1] * h[6] - h[0] * h[7]) * k,
        (h[0] * h[4] - h[1] * h[3]) * k,
    ])
}

/// Where a point of the plane lands: (x, y) and its w (0 or less: behind the eye).
pub fn map3(h: &[f64; 9], u: f64, v: f64) -> (f64, f64, f64) {
    let w = h[6] * u + h[7] * v + h[8];
    let x = h[0] * u + h[1] * v + h[2];
    let y = h[3] * u + h[4] * v + h[5];
    if w.abs() < 1e-12 {
        return (x, y, w);
    }
    (x / w, y / w, w)
}
