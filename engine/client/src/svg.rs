//! Inline SVG for the layout engine: the client port of model/svg_model.py. The shapes a
//! page's icons and logos are made of, drawn with the engine's own exact-area rasteriser.
//!
//! How a path's edges are rounded (aaa_snap) and what a stroke's joins and ends do (side_pts,
//! cap_mid) follow Skia's rules: Copyright Google Inc., BSD terms, THIRD_PARTY_NOTICES.md.

use crate::gfx::Canvas;
use crate::html::{El, Node};
use crate::ttf::Raster;

type M = (f64, f64, f64, f64, f64, f64);

fn mat_mul(a: M, b: M) -> M {
    (
        a.0 * b.0 + a.2 * b.1,
        a.1 * b.0 + a.3 * b.1,
        a.0 * b.2 + a.2 * b.3,
        a.1 * b.2 + a.3 * b.3,
        a.0 * b.4 + a.2 * b.5 + a.4,
        a.1 * b.4 + a.3 * b.5 + a.5,
    )
}

fn apply(m: M, x: f64, y: f64) -> (f64, f64) {
    (m.0 * x + m.2 * y + m.4, m.1 * x + m.3 * y + m.5)
}

/// Every number in a string, in order.
fn nums(s: &str) -> Vec<f64> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let starts = c.is_ascii_digit() || ((c == b'-' || c == b'+' || c == b'.') && i + 1 < b.len() && (b[i + 1].is_ascii_digit() || b[i + 1] == b'.'));
        if !starts {
            i += 1;
            continue;
        }
        let st = i;
        i += 1;
        let mut dot = c == b'.';
        while i < b.len() {
            let d = b[i];
            if d.is_ascii_digit() {
                i += 1;
            } else if d == b'.' && !dot {
                dot = true;
                i += 1;
            } else if (d == b'e' || d == b'E') && i + 1 < b.len() && (b[i + 1].is_ascii_digit() || b[i + 1] == b'-' || b[i + 1] == b'+') {
                i += 2;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                break;
            } else {
                break;
            }
        }
        if let Ok(v) = s[st..i].parse::<f64>() {
            out.push(v);
        }
    }
    out
}

fn parse_transform(s: &str) -> M {
    let mut m: M = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let close = match rest[open..].find(')') {
            Some(c) => open + c,
            None => break,
        };
        let v = nums(&rest[open + 1..close]);
        let g = |i: usize, d: f64| v.get(i).copied().unwrap_or(d);
        let t: Option<M> = match name {
            "translate" => Some((1.0, 0.0, 0.0, 1.0, g(0, 0.0), g(1, 0.0))),
            "scale" => Some((g(0, 1.0), 0.0, 0.0, g(1, g(0, 1.0)), 0.0, 0.0)),
            "rotate" => {
                let a = g(0, 0.0).to_radians();
                let r = (a.cos(), a.sin(), -a.sin(), a.cos(), 0.0, 0.0);
                if v.len() > 2 {
                    Some(mat_mul(mat_mul((1.0, 0.0, 0.0, 1.0, v[1], v[2]), r), (1.0, 0.0, 0.0, 1.0, -v[1], -v[2])))
                } else {
                    Some(r)
                }
            }
            "matrix" if v.len() >= 6 => Some((v[0], v[1], v[2], v[3], v[4], v[5])),
            "skewX" => Some((1.0, 0.0, g(0, 0.0).to_radians().tan(), 1.0, 0.0, 0.0)),
            "skewY" => Some((1.0, g(0, 0.0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0)),
            _ => None,
        };
        if let Some(t) = t {
            m = mat_mul(m, t);
        }
        rest = &rest[close + 1..];
    }
    m
}

/// An endpoint arc as points (SVG implementation notes F.6.5), in as many pieces as keep each
/// within a 50th of a pixel of it at `scale` device px to the unit.
fn arc_points(x1: f64, y1: f64, rx: f64, ry: f64, phi: f64, large: bool, sweep: bool, x2: f64, y2: f64, scale: f64) -> Vec<(f64, f64)> {
    if rx == 0.0 || ry == 0.0 || (x1 == x2 && y1 == y2) {
        return vec![(x2, y2)];
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    let phi = phi.to_radians();
    let (cp, sp) = (phi.cos(), phi.sin());
    let (dx, dy) = ((x1 - x2) / 2.0, (y1 - y2) / 2.0);
    let x1p = cp * dx + sp * dy;
    let y1p = -sp * dx + cp * dy;
    let lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lam > 1.0 {
        rx *= lam.sqrt();
        ry *= lam.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut co = if den != 0.0 { (num / den).max(0.0).sqrt() } else { 0.0 };
    if large == sweep {
        co = -co;
    }
    let (cxp, cyp) = (co * rx * y1p / ry, -co * ry * x1p / rx);
    let cx = cp * cxp - sp * cyp + (x1 + x2) / 2.0;
    let cy = sp * cxp + cp * cyp + (y1 + y2) / 2.0;
    let ang = |ux: f64, uy: f64, vx: f64, vy: f64| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let t1 = ang(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
    if !sweep && dt > 0.0 {
        dt -= 2.0 * std::f64::consts::PI;
    } else if sweep && dt < 0.0 {
        dt += 2.0 * std::f64::consts::PI;
    }
    let steps = arc_steps(rx.max(ry) * scale, dt);
    (1..=steps)
        .map(|i| {
            let t = t1 + dt * i as f64 / steps as f64;
            let (ex, ey) = (rx * t.cos(), ry * t.sin());
            (cp * ex - sp * ey + cx, sp * ex + cp * ey + cy)
        })
        .collect()
}

/// How many straight pieces a curve is drawn in, each within a 50th of a pixel of it: e bounds
/// how far the curve strays from a chord (an eighth of its bend, its second derivative, in device
/// px), the stray falling with the square of the pieces. 1 to 256. Model: svg_model.curve_steps.
fn curve_steps(e: f64) -> usize {
    if e.is_nan() || e <= 0.0 {
        return 1;
    }
    ((e / 0.02).sqrt().ceil() as usize).clamp(1, 256)
}

/// A path's d attribute as polylines (points, closed), its curves in as many pieces as keep each
/// within a 50th of a pixel of the curve at `scale` device px to the unit (Chrome draws them
/// smooth: 16 pieces to a curve showed its corners on a large one).
pub(crate) fn path_polys(d: &str, scale: f64) -> Vec<(Vec<(f64, f64)>, bool)> {
    // tokens: command letters and numbers
    let mut toks: Vec<Result<char, f64>> = Vec::new();
    let b = d.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if "MmLlHhVvCcSsQqTtAaZz".contains(c) {
            toks.push(Ok(c));
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || c == '-' || c == '+' || c == '.' {
            let st = i;
            i += 1;
            let mut dot = c == '.';
            while i < b.len() {
                let e = b[i] as char;
                if e.is_ascii_digit() {
                    i += 1;
                } else if e == '.' && !dot {
                    dot = true;
                    i += 1;
                } else if (e == 'e' || e == 'E') && i + 1 < b.len() && ((b[i + 1] as char).is_ascii_digit() || b[i + 1] == b'-' || b[i + 1] == b'+') {
                    i += 2;
                    while i < b.len() && (b[i] as char).is_ascii_digit() {
                        i += 1;
                    }
                    break;
                } else {
                    break;
                }
            }
            if let Ok(v) = d[st..i].parse::<f64>() {
                toks.push(Err(v));
            }
            continue;
        }
        i += 1;
    }
    let mut polys: Vec<(Vec<(f64, f64)>, bool)> = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    let (mut x, mut y) = (0.0f64, 0.0f64);
    let mut start = (0.0f64, 0.0f64);
    let mut last_c: Option<(f64, f64)> = None;
    let mut last_q: Option<(f64, f64)> = None;
    let mut cmd: Option<char> = None;
    let mut k = 0usize;
    let take = |k: &mut usize, n: usize| -> Option<Vec<f64>> {
        let mut v = Vec::new();
        while v.len() < n && *k < toks.len() {
            match toks[*k] {
                Err(x) => {
                    v.push(x);
                    *k += 1;
                }
                Ok(_) => break,
            }
        }
        if v.len() == n { Some(v) } else { None }
    };
    let bez3 = |p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)| -> Vec<(f64, f64)> {
        let (ax, ay) = (p0.0 - 2.0 * p1.0 + p2.0, p0.1 - 2.0 * p1.1 + p2.1);
        let (bx, by) = (p1.0 - 2.0 * p2.0 + p3.0, p1.1 - 2.0 * p2.1 + p3.1);
        let dd = (ax * ax + ay * ay).sqrt().max((bx * bx + by * by).sqrt());
        let n = curve_steps(0.75 * dd * scale);
        (1..=n)
            .map(|i| {
                let t = i as f64 / n as f64;
                let u = 1.0 - t;
                (u * u * u * p0.0 + 3.0 * u * u * t * p1.0 + 3.0 * u * t * t * p2.0 + t * t * t * p3.0, u * u * u * p0.1 + 3.0 * u * u * t * p1.1 + 3.0 * u * t * t * p2.1 + t * t * t * p3.1)
            })
            .collect()
    };
    let bez2 = |p0: (f64, f64), p1: (f64, f64), p2: (f64, f64)| -> Vec<(f64, f64)> {
        let (ax, ay) = (p0.0 - 2.0 * p1.0 + p2.0, p0.1 - 2.0 * p1.1 + p2.1);
        let n = curve_steps(0.25 * (ax * ax + ay * ay).sqrt() * scale);
        (1..=n)
            .map(|i| {
                let t = i as f64 / n as f64;
                let u = 1.0 - t;
                (u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0, u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1)
            })
            .collect()
    };
    while k < toks.len() {
        if let Ok(c) = toks[k] {
            cmd = Some(c);
            k += 1;
            if c == 'Z' || c == 'z' {
                if !cur.is_empty() {
                    polys.push((std::mem::take(&mut cur), true));
                }
                x = start.0;
                y = start.1;
                last_c = None;
                last_q = None;
                continue;
            }
        }
        let c = match cmd {
            Some(c) => c,
            None => break,
        };
        let rel = c.is_ascii_lowercase();
        match c.to_ascii_uppercase() {
            'M' => {
                let v = match take(&mut k, 2) { Some(v) => v, None => break };
                if !cur.is_empty() {
                    polys.push((std::mem::take(&mut cur), false));
                }
                if rel { x += v[0]; y += v[1]; } else { x = v[0]; y = v[1]; }
                start = (x, y);
                cur.push((x, y));
                cmd = Some(if rel { 'l' } else { 'L' });
                last_c = None;
                last_q = None;
            }
            'L' => {
                let v = match take(&mut k, 2) { Some(v) => v, None => break };
                if rel { x += v[0]; y += v[1]; } else { x = v[0]; y = v[1]; }
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            'H' => {
                let v = match take(&mut k, 1) { Some(v) => v, None => break };
                x = if rel { x + v[0] } else { v[0] };
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            'V' => {
                let v = match take(&mut k, 1) { Some(v) => v, None => break };
                y = if rel { y + v[0] } else { v[0] };
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            'C' | 'S' => {
                let full = c.to_ascii_uppercase() == 'C';
                let v = match take(&mut k, if full { 6 } else { 4 }) { Some(v) => v, None => break };
                let pt = |a: f64, b: f64| if rel { (x + a, y + b) } else { (a, b) };
                let (p1, p2, p3) = if full {
                    (pt(v[0], v[1]), pt(v[2], v[3]), pt(v[4], v[5]))
                } else {
                    let p1 = match last_c { Some(lc) => (2.0 * x - lc.0, 2.0 * y - lc.1), None => (x, y) };
                    (p1, pt(v[0], v[1]), pt(v[2], v[3]))
                };
                cur.extend(bez3((x, y), p1, p2, p3));
                last_c = Some(p2);
                last_q = None;
                x = p3.0;
                y = p3.1;
            }
            'Q' | 'T' => {
                let full = c.to_ascii_uppercase() == 'Q';
                let v = match take(&mut k, if full { 4 } else { 2 }) { Some(v) => v, None => break };
                let pt = |a: f64, b: f64| if rel { (x + a, y + b) } else { (a, b) };
                let (p1, p2) = if full {
                    (pt(v[0], v[1]), pt(v[2], v[3]))
                } else {
                    let p1 = match last_q { Some(lq) => (2.0 * x - lq.0, 2.0 * y - lq.1), None => (x, y) };
                    (p1, pt(v[0], v[1]))
                };
                cur.extend(bez2((x, y), p1, p2));
                last_q = Some(p1);
                last_c = None;
                x = p2.0;
                y = p2.1;
            }
            'A' => {
                let v = match take(&mut k, 7) { Some(v) => v, None => break };
                let (ex, ey) = if rel { (x + v[5], y + v[6]) } else { (v[5], v[6]) };
                cur.extend(arc_points(x, y, v[0], v[1], v[2], v[3] != 0.0, v[4] != 0.0, ex, ey, scale));
                x = ex;
                y = ey;
                last_c = None;
                last_q = None;
            }
            _ => {
                k += 1;
            }
        }
    }
    if !cur.is_empty() {
        polys.push((cur, false));
    }
    polys
}

fn attr<'a>(a: &'a [(String, String)], k: &str) -> Option<&'a str> {
    a.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str())
}

/// Attributes with the inline style attribute folded in (style wins).
fn style_attrs(a: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = a.to_vec();
    if let Some(st) = attr(a, "style") {
        for part in st.split(';') {
            if let Some((k, v)) = part.split_once(':') {
                let k = k.trim().to_ascii_lowercase();
                out.retain(|(x, _)| *x != k);
                out.push((k, v.trim().to_string()));
            }
        }
    }
    out
}

/// A basic shape as polylines in user units, its curves in pieces as path_polys's at `scale`.
fn shape_polys(tag: &str, a: &[(String, String)], scale: f64) -> Vec<(Vec<(f64, f64)>, bool)> {
    let f = |k: &str, d: f64| -> f64 { attr(a, k).and_then(|v| nums(v).first().copied()).unwrap_or(d) };
    match tag {
        "path" => path_polys(attr(a, "d").unwrap_or(""), scale),
        "rect" => {
            let (x, y, w, h) = (f("x", 0.0), f("y", 0.0), f("width", 0.0), f("height", 0.0));
            let rx = if w != 0.0 { f("rx", f("ry", 0.0)).min(w / 2.0) } else { 0.0 };
            if rx <= 0.0 {
                return vec![(vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)], true)];
            }
            let mut pts = Vec::new();
            let n = arc_steps(rx * scale, std::f64::consts::FRAC_PI_2);
            for &(cx, cy, a0) in [(x + w - rx, y + rx, -90.0), (x + w - rx, y + h - rx, 0.0), (x + rx, y + h - rx, 90.0), (x + rx, y + rx, 180.0)].iter() {
                for k in 0..=n {
                    let t: f64 = (a0 + 90.0 * k as f64 / n as f64).to_radians();
                    pts.push((cx + rx * t.cos(), cy + rx * t.sin()));
                }
            }
            vec![(pts, true)]
        }
        "circle" | "ellipse" => {
            let (cx, cy) = (f("cx", 0.0), f("cy", 0.0));
            let (rx, ry) = if tag == "circle" { (f("r", 0.0), f("r", 0.0)) } else { (f("rx", 0.0), f("ry", 0.0)) };
            let n = arc_steps(rx.abs().max(ry.abs()) * scale, 2.0 * std::f64::consts::PI).max(8);
            vec![((0..n).map(|k| {
                let t = 2.0 * std::f64::consts::PI * k as f64 / n as f64;
                (cx + rx * t.cos(), cy + ry * t.sin())
            }).collect(), true)]
        }
        "line" => vec![(vec![(f("x1", 0.0), f("y1", 0.0)), (f("x2", 0.0), f("y2", 0.0))], false)],
        "polyline" | "polygon" => {
            let v = nums(attr(a, "points").unwrap_or(""));
            let pts: Vec<(f64, f64)> = v.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0], c[1])).collect();
            vec![(pts, tag == "polygon")]
        }
        _ => Vec::new(),
    }
}

/// An SVG paint: (r, g, b), None for none; currentColor -> current.
fn parse_color(s: &str, current: (u8, u8, u8)) -> Option<(u8, u8, u8)> {
    let s = s.trim();
    let l = s.to_ascii_lowercase();
    if s.is_empty() || l == "none" || l == "transparent" {
        return None;
    }
    if l == "currentcolor" {
        return Some(current);
    }
    if let Some(h) = s.strip_prefix('#') {
        let h: String = if h.len() == 3 || h.len() == 4 { h.chars().take(3).flat_map(|c| [c, c]).collect() } else { h.to_string() };
        if h.len() >= 6 && h.is_char_boundary(6) {
            let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
            if let (Some(r), Some(g), Some(b)) = (p(0), p(2), p(4)) {
                return Some((r, g, b));
            }
        }
        return Some(current);
    }
    if l.starts_with("rgb") {
        let v = nums(&l);
        if v.len() >= 3 {
            return Some((v[0].min(255.0) as u8, v[1].min(255.0) as u8, v[2].min(255.0) as u8));
        }
    }
    let named = match l.as_str() {
        "black" => (0, 0, 0),
        "white" => (255, 255, 255),
        "red" => (255, 0, 0),
        "green" => (0, 128, 0),
        "blue" => (0, 0, 255),
        "gray" | "grey" => (128, 128, 128),
        "orange" => (255, 165, 0),
        "yellow" => (255, 255, 0),
        "gold" => (255, 215, 0),
        "silver" => (192, 192, 192),
        _ => return Some(current),
    };
    Some(named)
}

fn walk<'a>(el: &'a El, out: &mut Vec<&'a El>) {
    for k in &el.kids {
        if let Node::El(e) = k {
            out.push(e);
            walk(e, out);
        }
    }
}

/// One inline <svg> element.
pub struct Svg<'a> {
    el: &'a El,
    vb: Option<[f64; 4]>,
    w_attr: Option<f64>,
    h_attr: Option<f64>,
    grads: Vec<(String, String)>,
    /// a gradient is drawn as one colour: as solid as its stops are on average (id, 0..1)
    grad_alpha: Vec<(String, f64)>,
    /// every shape inked in the colour given to draw (a CSS mask: only the picture's shape counts)
    pub ink: bool,
    /// the size (device px) the drawing is scaled to, where that is not its box's whole pixels:
    /// Chrome scales a 22 px icon to 28.6 px at 1.3, not to the 29 its box rounds to
    pub exact: Option<(f64, f64)>,
    /// device px to a CSS px: the user unit of a drawing without a viewBox or a size of its own
    pub z: f64,
}

#[derive(Clone)]
struct Inh {
    fill: String,
    stroke: String,
    stroke_width: String,
    fill_opacity: String,
    stroke_opacity: String,
    /// stroke-linecap, stroke-linejoin and stroke-miterlimit as written
    cap: String,
    join: String,
    miter: String,
    opacity: f64,
}

/// How a stroke is drawn: half its width (device px), its ends (0 butt, 1 round, 2 square), its
/// corners (0 miter, 1 round, 2 bevel) and how far a mitred corner may reach, in half widths.
struct Pen {
    hw: f64,
    cap: u8,
    join: u8,
    limit: f64,
}

impl Pen {
    fn of(st: &Inh, width: f64) -> Pen {
        let cap = match st.cap.trim().to_ascii_lowercase().as_str() {
            "round" => 1,
            "square" => 2,
            _ => 0,
        };
        let join = match st.join.trim().to_ascii_lowercase().as_str() {
            "round" => 1,
            "bevel" => 2,
            _ => 0,
        };
        // below 1 is no limit at all: the initial 4
        let limit = nums(&st.miter).first().copied().filter(|v| *v >= 1.0).unwrap_or(4.0);
        Pen { hw: width / 2.0, cap, join, limit }
    }
}

/// The viewBox fitted to the box as preserveAspectRatio says: (scale across, scale down, where
/// the view's corner lands). Unsaid: the whole view, its middle in the box's middle (xMidYMid
/// meet); "none" stretches it to the box (a wall drawn 700 by 1000 filling a tall narrow panel);
/// slice fills the box, cut where it runs past.
fn fit_view(vb: [f64; 4], par: &str, x: i32, y: i32, w: f64, h: f64) -> (f64, f64, f64, f64) {
    if !(vb[2] > 0.0 && vb[3] > 0.0) {
        return (1.0, 1.0, x as f64, y as f64);
    }
    let words: Vec<String> = par.split_whitespace().map(|t| t.to_ascii_lowercase()).collect();
    let align = words.first().map(|t| t.as_str()).unwrap_or("xmidymid");
    if align == "none" {
        let (sx, sy) = (w / vb[2], h / vb[3]);
        return (sx, sy, x as f64 - vb[0] * sx, y as f64 - vb[1] * sy);
    }
    let slice = words.get(1).map(|t| t == "slice").unwrap_or(false);
    let s = if slice { (w / vb[2]).max(h / vb[3]) } else { (w / vb[2]).min(h / vb[3]) };
    let fx = if align.starts_with("xmin") { 0.0 } else if align.starts_with("xmax") { 1.0 } else { 0.5 };
    let fy = if align.ends_with("ymin") { 0.0 } else if align.ends_with("ymax") { 1.0 } else { 0.5 };
    (s, s, x as f64 + (w - vb[2] * s) * fx - vb[0] * s, y as f64 + (h - vb[3] * s) * fy - vb[1] * s)
}

impl<'a> Svg<'a> {
    pub fn new(el: &'a El) -> Svg<'a> {
        let a = style_attrs(&el.attrs);
        let vbv = nums(attr(&a, "viewbox").or_else(|| attr(&a, "viewBox")).unwrap_or(""));
        let vb = if vbv.len() == 4 { Some([vbv[0], vbv[1], vbv[2], vbv[3]]) } else { None };
        let len = |k: &str| attr(&a, k).filter(|v| !v.contains('%')).and_then(|v| nums(v).first().copied());
        let mut all = Vec::new();
        walk(el, &mut all);
        let mut grads = Vec::new();
        let mut grad_alpha: Vec<(String, f64)> = Vec::new();
        for g in &all {
            if (g.tag == "lineargradient" || g.tag == "radialgradient") && g.attr("id").is_some() {
                let mut kids = Vec::new();
                walk(g, &mut kids);
                let ops: Vec<f64> = kids
                    .iter()
                    .filter(|s| s.tag == "stop")
                    .map(|s| {
                        let sa = style_attrs(&s.attrs);
                        attr(&sa, "stop-opacity").and_then(|o| o.trim().parse::<f64>().ok()).unwrap_or(1.0).max(0.0).min(1.0)
                    })
                    .collect();
                let mean = if ops.is_empty() { 1.0 } else { ops.iter().sum::<f64>() / ops.len() as f64 };
                grad_alpha.push((g.attr("id").unwrap_or("").to_string(), mean));
                if let Some(stop) = kids.iter().find(|s| s.tag == "stop") {
                    let sa = style_attrs(&stop.attrs);
                    if let Some(c) = attr(&sa, "stop-color") {
                        grads.push((g.attr("id").unwrap_or("").to_string(), c.to_string()));
                    }
                }
            }
        }
        Svg { el, vb, w_attr: len("width"), h_attr: len("height"), grads, grad_alpha, ink: false, exact: None, z: 1.0 }
    }

    /// (width, height) in CSS px as a browser sizes it.
    pub fn natural(&self) -> (f64, f64) {
        if let (Some(w), Some(h)) = (self.w_attr, self.h_attr) {
            return (w, h);
        }
        if let Some(vb) = self.vb {
            if vb[2] > 0.0 && vb[3] > 0.0 {
                if let Some(w) = self.w_attr {
                    return (w, w * vb[3] / vb[2]);
                }
                if let Some(h) = self.h_attr {
                    return (h * vb[2] / vb[3], h);
                }
                return (300.0, 300.0 * vb[3] / vb[2]);
            }
        }
        (self.w_attr.unwrap_or(300.0), self.h_attr.unwrap_or(150.0))
    }

    /// Its own width and height (CSS px) and shape (width over height), as CSS sizes a picture
    /// by them: its width and height attributes, the viewBox's shape (over theirs), each size
    /// from the other by that shape. Model: svg_model.Svg.own_size.
    pub fn own_size(&self) -> (Option<f64>, Option<f64>, Option<f64>) {
        let vr = self.vb.filter(|v| v[2] > 0.0 && v[3] > 0.0).map(|v| v[2] / v[3]);
        let ratio = vr.or(match (self.w_attr, self.h_attr) {
            (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
            _ => None,
        });
        let w = self.w_attr.or(match (self.h_attr, vr) {
            (Some(h), Some(r)) => Some(h * r),
            _ => None,
        });
        let h = self.h_attr.or(match (self.w_attr, vr) {
            (Some(w), Some(r)) => Some(w / r),
            _ => None,
        });
        (w, h, ratio)
    }

    /// Whether it has a shape of its own (its width and height attributes, or a viewBox): what
    /// aspect-ratio: auto lets come first. Model: svg_model.Svg.has_ratio.
    pub fn has_ratio(&self) -> bool {
        matches!((self.w_attr, self.h_attr), (Some(w), Some(h)) if w > 0.0 && h > 0.0) || self.vb.is_some_and(|v| v[2] > 0.0 && v[3] > 0.0)
    }

    /// Draw into the box at (x, y), w x h device px; current is the text colour.
    pub fn draw(&self, cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32, current: (u8, u8, u8)) {
        if w <= 0 || h <= 0 {
            return;
        }
        let (fw, fh) = self.exact.unwrap_or((w as f64, h as f64));
        let vb = self.vb.unwrap_or([0.0, 0.0, self.w_attr.unwrap_or(fw / self.z), self.h_attr.unwrap_or(fh / self.z)]);
        let (sx, sy, ox, oy) = fit_view(vb, self.el.attr("preserveaspectratio").or_else(|| self.el.attr("preserveAspectRatio")).unwrap_or(""), x, y, fw, fh);
        let own = style_attrs(&self.el.attrs);
        let mut inh = Inh {
            fill: "black".to_string(),
            stroke: "none".to_string(),
            stroke_width: "1".to_string(),
            fill_opacity: "1".to_string(),
            stroke_opacity: "1".to_string(),
            cap: "butt".to_string(),
            join: "miter".to_string(),
            miter: "4".to_string(),
            opacity: 1.0,
        };
        apply_paint(&mut inh, &own);
        inh.opacity = attr(&own, "opacity").and_then(|o| o.trim().parse::<f64>().ok()).unwrap_or(1.0);
        self.draw_kids(cv, self.el, (sx, 0.0, 0.0, sy, ox, oy), &inh, current, (x, y, w, h));
    }

    fn draw_kids(&self, cv: &mut Canvas, el: &El, m: M, inh: &Inh, current: (u8, u8, u8), bx: (i32, i32, i32, i32)) {
        for k in &el.kids {
            let k = match k {
                Node::El(e) => e,
                Node::Text(_) => continue,
            };
            if ["defs", "clippath", "mask", "marker", "symbol", "lineargradient", "radialgradient", "style", "title", "desc", "metadata"].contains(&k.tag.as_str()) {
                continue;
            }
            let a = style_attrs(&k.attrs);
            if attr(&a, "display").map(|d| d.eq_ignore_ascii_case("none")).unwrap_or(false) || attr(&a, "visibility").map(|d| d.eq_ignore_ascii_case("hidden")).unwrap_or(false) {
                continue;
            }
            let mut st = inh.clone();
            apply_paint(&mut st, &a);
            if let Some(o) = attr(&a, "opacity").and_then(|o| o.trim().parse::<f64>().ok()) {
                st.opacity = inh.opacity * o;
            }
            let km = match attr(&a, "transform") {
                Some(t) => mat_mul(m, parse_transform(t)),
                None => m,
            };
            if k.tag == "g" || k.tag == "a" || k.tag == "switch" {
                self.draw_kids(cv, k, km, &st, current, bx);
                continue;
            }
            // the most a unit becomes across the screen: how finely curves are drawn
            let flat = (km.0 * km.0 + km.1 * km.1).sqrt().max((km.2 * km.2 + km.3 * km.3).sqrt());
            let polys = shape_polys(&k.tag, &a, if flat > 0.0 { flat } else { 1.0 });
            if polys.is_empty() {
                continue;
            }
            let dev: Vec<(Vec<(f64, f64)>, bool)> = polys.iter().map(|(pts, c)| (pts.iter().map(|&(px, py)| apply(km, px, py)).collect(), *c)).collect();
            // a plain rectangle square to the screen is drawn as one (exactly); any other shape
            // as a path, by Skia's analytic scan converter (aaa_snap)
            let plain_rect = k.tag == "rect" && polys[0].0.len() == 4 && km.1 == 0.0 && km.2 == 0.0;
            if let Some(fill) = self.paint(&st.fill, current) {
                let fo = st.fill_opacity.trim().parse::<f64>().unwrap_or(1.0) * st.opacity;
                let mut shapes: Vec<Vec<(f64, f64)>> = dev.iter().filter(|(p, _)| p.len() >= 3).map(|(p, _)| p.clone()).collect();
                if !plain_rect {
                    aaa_snap(&mut shapes);
                }
                fill_polys(cv, &shapes, fill, fo * self.paint_alpha(&st.fill), bx);
            }
            if let Some(stroke) = self.paint(&st.stroke, current) {
                // a width of 0 strokes nothing; a negative one is no width at all (the initial 1)
                let sw = nums(&st.stroke_width).first().copied().filter(|v| *v >= 0.0).unwrap_or(1.0);
                if sw > 0.0 {
                    let scale = (km.0 * km.3 - km.1 * km.2).abs().sqrt();
                    let scale = if scale == 0.0 { 1.0 } else { scale };
                    let so = st.stroke_opacity.trim().parse::<f64>().unwrap_or(1.0) * st.opacity;
                    let pen = Pen::of(&st, (sw * scale).max(0.5));
                    let mut shapes = stroke_polys(&dev, &pen);
                    // a plain rectangle's frame with mitred corners is drawn as one
                    if !(plain_rect && pen.join == 0 && pen.limit >= std::f64::consts::SQRT_2) {
                        aaa_snap(&mut shapes);
                    }
                    fill_polys(cv, &shapes, stroke, so * self.paint_alpha(&st.stroke), bx);
                }
            }
        }
    }

    /// How solid a paint is of itself: a gradient's stops on average; any other paint 1.
    fn paint_alpha(&self, v: &str) -> f64 {
        let v = v.trim();
        if let Some(rest) = v.strip_prefix("url(") {
            let id = rest.trim_end_matches(')').trim().trim_start_matches('#');
            return self.grad_alpha.iter().find(|(g, _)| g == id).map(|(_, a)| *a).unwrap_or(1.0);
        }
        1.0
    }

    fn paint(&self, v: &str, current: (u8, u8, u8)) -> Option<(u8, u8, u8)> {
        let v = v.trim();
        if self.ink {
            // a mask's shape: whatever it is painted with, in the colour given
            return if v.eq_ignore_ascii_case("none") || v.eq_ignore_ascii_case("transparent") { None } else { Some(current) };
        }
        if let Some(rest) = v.strip_prefix("url(") {
            let id = rest.trim_end_matches(')').trim().trim_start_matches('#');
            return match self.grads.iter().find(|(g, _)| g == id) {
                Some((_, c)) => parse_color(c, current),
                None => Some(current),
            };
        }
        parse_color(v, current)
    }
}

fn apply_paint(st: &mut Inh, a: &[(String, String)]) {
    if let Some(v) = attr(a, "fill") {
        st.fill = v.to_string();
    }
    if let Some(v) = attr(a, "stroke") {
        st.stroke = v.to_string();
    }
    if let Some(v) = attr(a, "stroke-width") {
        st.stroke_width = v.to_string();
    }
    if let Some(v) = attr(a, "fill-opacity") {
        st.fill_opacity = v.to_string();
    }
    if let Some(v) = attr(a, "stroke-opacity") {
        st.stroke_opacity = v.to_string();
    }
    for (k, slot) in [("stroke-linecap", &mut st.cap), ("stroke-linejoin", &mut st.join), ("stroke-miterlimit", &mut st.miter)] {
        if let Some(v) = attr(a, k).filter(|v| !v.trim().eq_ignore_ascii_case("inherit")) {
            *slot = v.to_string();
        }
    }
}

/// A rounded rectangle's outline (device px), clockwise from its top right, each corner an arc of
/// r (no more than half a side) in a segment for every two thirds of a pixel of radius, two at
/// least. Model: svg_model.rrect_pts.
pub(crate) fn rrect_pts(x: f64, y: f64, w: f64, h: f64, r: f64) -> Vec<(f64, f64)> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    if r <= 0.0 {
        return vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    }
    let k = ((r * 1.5).ceil() as i32).max(2);
    let mut out = Vec::with_capacity(4 * (k as usize + 1));
    for (cx, cy, a0) in [(x + w - r, y + r, -90.0), (x + w - r, y + h - r, 0.0), (x + r, y + h - r, 90.0), (x + r, y + r, 180.0)] {
        for i in 0..=k {
            let a = (a0 + 90.0 * i as f64 / k as f64) * (std::f64::consts::PI / 180.0);
            out.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    out
}

/// One outline of the ring between two (the inner one inside the outer): the outer, a seam to
/// the inner, the inner the other way round, and the seam back; the seam's two edges cancel, so
/// what is filled is the ring alone. Model: svg_model.ring_pts.
pub(crate) fn ring_pts(outer: &[(f64, f64)], inner: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut p = outer.to_vec();
    p.push(outer[0]);
    p.extend(inner.iter().rev().copied());
    p.push(inner[inner.len() - 1]);
    p
}

/// A shape's points as Skia's analytic scan converter takes them, which Chrome draws paths with:
/// across to a 256th of a pixel (cut toward 0), down to the nearest quarter of one, so that an edge
/// level across a row of pixels covers a quarter of each at a time. Model: svg_model.aaa_snap.
pub(crate) fn aaa_snap(polys: &mut [Vec<(f64, f64)>]) {
    for p in polys.iter_mut() {
        for q in p.iter_mut() {
            q.0 = (q.0 * 256.0).trunc() / 256.0;
            q.1 = ((q.1 * 256.0).trunc() / 256.0 * 4.0 + 0.5).floor() / 4.0;
        }
    }
}

/// How many pieces an arc of radius r turning by sweep (radians) is drawn in: each chord within
/// a 50th of a pixel of the circle, 1 to 256. Model: svg_model.arc_steps.
fn arc_steps(r: f64, sweep: f64) -> usize {
    if r.is_nan() || r <= 0.0 {
        return 1;
    }
    let st = 2.0 * (1.0 - 0.02 / r).max(-1.0).acos();
    if !(st > 0.0) {
        return 256;
    }
    ((sweep.abs() / st).ceil() as usize).clamp(1, 256)
}

/// The points of an arc about c of radius r from angle a0 turning by sweep, between its ends (which
/// the outline already holds). Model: svg_model.arc_mid.
fn arc_mid(c: (f64, f64), r: f64, a0: f64, sweep: f64, out: &mut Vec<(f64, f64)>) {
    let n = arc_steps(r, sweep);
    for i in 1..n {
        let a = a0 + sweep * i as f64 / n as f64;
        out.push((c.0 + r * a.cos(), c.1 + r * a.sin()));
    }
}

/// A stroke's end at c going out along the unit d, between the outline's points either side of
/// it (c + h, then c - h, h a half width across d): nothing for butt, a half circle for round,
/// half a square for square. Model: svg_model.cap_mid.
fn cap_mid(c: (f64, f64), d: (f64, f64), pen: &Pen, out: &mut Vec<(f64, f64)>) {
    let hw = pen.hw;
    let n = (-d.1, d.0);
    if pen.cap == 2 {
        out.push((c.0 + n.0 * hw + d.0 * hw, c.1 + n.1 * hw + d.1 * hw));
        out.push((c.0 - n.0 * hw + d.0 * hw, c.1 - n.1 * hw + d.1 * hw));
    } else if pen.cap == 1 {
        arc_mid(c, hw, n.1.atan2(n.0), -std::f64::consts::PI, out);
    }
}

/// The outline's points round the corner at v, between a piece along the unit d1 (len1 long) and
/// the next along d2 (len2), on one side (+1 where the normal (-d.1, d.0) points, -1 the other),
/// as Skia strokes: on the corner's outer side its join (a miter's point, bevelled where that is
/// more than the limit in half widths away; a round join's arc; a bevel's two corners; a path
/// turned right round has a round end ahead of the turn with a round join); on the inner side the
/// point where the two edges meet, or, where that lies beyond either piece, the way round by the
/// corner itself. Nothing but the two edges' ends where the path goes nearly straight on.
/// Model: svg_model.side_pts.
#[allow(clippy::too_many_arguments)]
fn side_pts(v: (f64, f64), d1: (f64, f64), d2: (f64, f64), len1: f64, len2: f64, side: f64, pen: &Pen, out: &mut Vec<(f64, f64)>) {
    let hw = pen.hw;
    let (n1, n2) = ((-d1.1, d1.0), (-d2.1, d2.0));
    let a = (v.0 + side * n1.0 * hw, v.1 + side * n1.1 * hw);
    let b = (v.0 + side * n2.0 * hw, v.1 + side * n2.1 * hw);
    let dot = d1.0 * d2.0 + d1.1 * d2.1;
    if 1.0 - dot <= 1.0 / 4096.0 {
        out.push(a);
        out.push(b);
        return;
    }
    let back = 1.0 + dot <= 1.0 / 4096.0;
    let cross = d1.0 * d2.1 - d1.1 * d2.0;
    // the cosine of half the turn: where the edges meet is hw / half from the corner
    let half = ((1.0 + dot) / 2.0).sqrt();
    let meet = |out: &mut Vec<(f64, f64)>| {
        let (mx, my) = (side * (n1.0 + n2.0), side * (n1.1 + n2.1));
        let k = hw / half / (mx * mx + my * my).sqrt();
        out.push((v.0 + mx * k, v.1 + my * k));
    };
    if side == if cross > 0.0 { -1.0 } else { 1.0 } {
        out.push(a);
        match pen.join {
            1 => {
                let a0 = (side * n1.1).atan2(side * n1.0);
                if back {
                    arc_mid(v, hw, a0, -side * std::f64::consts::PI, out);
                } else {
                    let mut sw = (side * n2.1).atan2(side * n2.0) - a0;
                    if sw > std::f64::consts::PI {
                        sw -= 2.0 * std::f64::consts::PI;
                    } else if sw < -std::f64::consts::PI {
                        sw += 2.0 * std::f64::consts::PI;
                    }
                    arc_mid(v, hw, a0, sw, out);
                }
            }
            2 => {}
            _ => {
                let inv = 1.0 / pen.limit;
                if !back && ((dot == 0.0 && inv <= std::f64::consts::FRAC_1_SQRT_2) || half >= inv) {
                    meet(out);
                }
            }
        }
        out.push(b);
    } else {
        // how far back along each piece the inner edges meet
        if !back && hw * ((1.0 - dot) / 2.0).sqrt() / half <= len1.min(len2) {
            meet(out);
            return;
        }
        out.push(a);
        out.push(v);
        out.push(b);
    }
}

/// A stroke as the outline Skia gives it, one polygon a subpath: an open one along its left side,
/// round its end cap, back along its right side and round its start cap; a closed one its left
/// side and its right side as one ring (ring_pts). Points a 4096th of a pixel or less apart are
/// one; a subpath of no length is a dot with round ends, a square with square ones (upright),
/// nothing with butt ends. Model: svg_model.stroke_polys.
fn stroke_polys(dev: &[(Vec<(f64, f64)>, bool)], pen: &Pen) -> Vec<Vec<(f64, f64)>> {
    let hw = pen.hw;
    let tol = 1.0 / 4096.0;
    let same = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= tol && (a.1 - b.1).abs() <= tol;
    let mut out = Vec::new();
    for (pts, closed) in dev {
        let mut p: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
        for &q in pts {
            match p.last() {
                Some(&l) if same(l, q) => {}
                _ => p.push(q),
            }
        }
        if *closed {
            while p.len() > 1 && same(p[0], p[p.len() - 1]) {
                p.pop();
            }
        }
        if p.is_empty() {
            continue;
        }
        let np = p.len();
        if np == 1 {
            let (x, y) = p[0];
            if pen.cap == 1 {
                let n = arc_steps(hw, 2.0 * std::f64::consts::PI);
                out.push((0..n).map(|i| {
                    let a = 2.0 * std::f64::consts::PI * i as f64 / n as f64;
                    (x + hw * a.cos(), y + hw * a.sin())
                }).collect());
            } else if pen.cap == 2 {
                out.push(vec![(x - hw, y - hw), (x + hw, y - hw), (x + hw, y + hw), (x - hw, y + hw)]);
            }
            continue;
        }
        let m = if *closed { np } else { np - 1 };
        let mut dirs = Vec::with_capacity(m);
        let mut lens = Vec::with_capacity(m);
        for i in 0..m {
            let (a, b) = (p[i], p[(i + 1) % np]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let ln = (dx * dx + dy * dy).sqrt();
            dirs.push((dx / ln, dy / ln));
            lens.push(ln);
        }
        let (mut left, mut right) = (Vec::new(), Vec::new());
        if !*closed {
            let n0 = (-dirs[0].1, dirs[0].0);
            left.push((p[0].0 + n0.0 * hw, p[0].1 + n0.1 * hw));
            right.push((p[0].0 - n0.0 * hw, p[0].1 - n0.1 * hw));
        }
        for j in (if *closed { 0 } else { 1 })..m {
            let i0 = (j + m - 1) % m;
            side_pts(p[j], dirs[i0], dirs[j], lens[i0], lens[j], 1.0, pen, &mut left);
            side_pts(p[j], dirs[i0], dirs[j], lens[i0], lens[j], -1.0, pen, &mut right);
        }
        if *closed {
            out.push(ring_pts(&left, &right));
            continue;
        }
        let (e, de) = (p[np - 1], dirs[m - 1]);
        let ne = (-de.1, de.0);
        left.push((e.0 + ne.0 * hw, e.1 + ne.1 * hw));
        right.push((e.0 - ne.0 * hw, e.1 - ne.1 * hw));
        cap_mid(e, de, pen, &mut left);
        left.extend(right.iter().rev().copied());
        cap_mid(p[0], (-dirs[0].0, -dirs[0].1), pen, &mut left);
        out.push(left);
    }
    out
}

/// How much of each pixel of the box the polygons cover (non-zero fill), 0 to 255, row by row.
/// The part of the box a shape can touch: its points' bounds, to whole pixels and one past,
/// inside the box (None when it touches none of it). Coverage worked out over this part alone
/// is what it is over the whole box (nothing to its left adds to a row; what runs past the box
/// is held to its edge either way), without going over the whole box for every shape: a
/// drawing of a thousand shapes in a tall panel no longer takes a quarter of a second.
fn shape_box(polys: &[Vec<(f64, f64)>], bx: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let (bx0, by0, bw, bh) = bx;
    let (mut lx, mut ly, mut hx, mut hy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for p in polys {
        for &(x, y) in p {
            lx = lx.min(x);
            ly = ly.min(y);
            hx = hx.max(x);
            hy = hy.max(y);
        }
    }
    if !(lx <= hx && ly <= hy) {
        return None;
    }
    let x0 = (lx.floor().max(-1e9) as i32).max(bx0);
    let y0 = (ly.floor().max(-1e9) as i32).max(by0);
    let x1 = (hx.ceil().min(1e9) as i32 + 1).min(bx0 + bw);
    let y1 = (hy.ceil().min(1e9) as i32 + 1).min(by0 + bh);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

fn coverage_of(polys: &[Vec<(f64, f64)>], bx: (i32, i32, i32, i32)) -> Vec<u8> {
    let (bx0, by0, bw, bh) = bx;
    let mut r = Raster::new(bw as usize, bh as usize);
    let fw = bw as f64;
    for pts in polys {
        let mut area = 0.0;
        for i in 0..pts.len() {
            let (x0, y0) = pts[i];
            let (x1, y1) = pts[(i + 1) % pts.len()];
            area += x0 * y1 - x1 * y0;
        }
        let ordered: Vec<(f64, f64)> = if area >= 0.0 { pts.clone() } else { pts.iter().rev().copied().collect() };
        for i in 0..ordered.len() {
            let (x0, y0) = ordered[i];
            let (x1, y1) = ordered[(i + 1) % ordered.len()];
            put_edge(&mut r, x0 - bx0 as f64, y0 - by0 as f64, x1 - bx0 as f64, y1 - by0 as f64, fw);
        }
    }
    r.coverage()
}

/// An edge into the raster (w px wide), cut where it crosses the raster's left and right sides:
/// a part beyond either side runs down that side instead (every pixel of a row right of an edge
/// left of the raster counts it, none an edge right of it); heights above and below the raster
/// the raster takes as they are. Holding each point to the box instead bent an edge crossing it:
/// a miter's point running out of its drawing's box was drawn too thin where it crossed.
/// Model: svg_model.put_edge.
fn put_edge(r: &mut Raster, x0: f64, y0: f64, x1: f64, y1: f64, w: f64) {
    if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
        return;
    }
    let mut cuts = [0.0f64; 2];
    let mut n = 0;
    for side in [0.0, w] {
        if (x0 < side) != (x1 < side) {
            cuts[n] = (side - x0) / (x1 - x0);
            n += 1;
        }
    }
    if n == 2 && cuts[0] > cuts[1] {
        cuts.swap(0, 1);
    }
    let (mut ax, mut ay) = (x0, y0);
    for &t in &cuts[..n] {
        let (bx, by) = (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
        r.line(ax.max(0.0).min(w), ay, bx.max(0.0).min(w), by);
        ax = bx;
        ay = by;
    }
    r.line(ax.max(0.0).min(w), ay, x1.max(0.0).min(w), y1);
}

/// Non-zero fill of polygons within the box, blended with coverage.
pub(crate) fn fill_polys(cv: &mut Canvas, polys: &[Vec<(f64, f64)>], rgb: (u8, u8, u8), opacity: f64, bx: (i32, i32, i32, i32)) {
    if polys.is_empty() || opacity <= 0.0 || bx.2 <= 0 || bx.3 <= 0 {
        return;
    }
    let Some(sub) = shape_box(polys, bx) else { return };
    let (bx0, by0, bw, bh) = sub;
    let cov = coverage_of(polys, sub);
    let a_mul = opacity.max(0.0).min(1.0);
    for row in 0..bh {
        for col in 0..bw {
            let c = cov[(row * bw + col) as usize] as f64;
            if c > 0.0 {
                let a = (c * a_mul) as u32;
                if a > 0 {
                    cv.blend_pm(bx0 + col, by0 + row, rgb.0 as u32 * a / 255, rgb.1 as u32 * a / 255, rgb.2 as u32 * a / 255, a);
                }
            }
        }
    }
}

/// As fill_polys, each pixel in the colour `paint` gives for its middle: red, green, blue (0 to
/// 255) and how solid (0 to 1).
pub(crate) fn fill_polys_with(cv: &mut Canvas, polys: &[Vec<(f64, f64)>], bx: (i32, i32, i32, i32), paint: &dyn Fn(f64, f64) -> (f64, f64, f64, f64)) {
    if polys.is_empty() || bx.2 <= 0 || bx.3 <= 0 {
        return;
    }
    let Some(sub) = shape_box(polys, bx) else { return };
    let (bx0, by0, bw, bh) = sub;
    let cov = coverage_of(polys, sub);
    for row in 0..bh {
        for col in 0..bw {
            let c = cov[(row * bw + col) as usize] as f64;
            if c > 0.0 {
                let (r, g, b, solid) = paint((bx0 + col) as f64 + 0.5, (by0 + row) as f64 + 0.5);
                let a = (c * solid.max(0.0).min(1.0) + 0.5) as u32;
                if a > 0 {
                    let ch = |v: f64| (v.max(0.0).min(255.0) * a as f64 / 255.0 + 0.5) as u32;
                    cv.blend_pm(bx0 + col, by0 + row, ch(r), ch(g), ch(b), a);
                }
            }
        }
    }
}
