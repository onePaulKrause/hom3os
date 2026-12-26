//! The screensaver: the app's own sky (app/templates/stars.html, "stand under your sky"), drawn
//! natively. The same camera (facing south, tilted up 0.45 rad, a 70 degree field of view), the
//! same sky gradient by the Sun's height, the same coloured stars twinkling with rays on the
//! bright ones, the Milky Way band through the same anchor stars, the constellation lines and
//! names, the cardinal points, the planets and the Moon named, a shooting star now and then.
//! The positions come from the app (GET /ui/sky: the same functions its page calls through
//! /api/stars/sky and /api/celestial/sky; positions only, the location never leaves the app).
//! Shown after SAVER_MS without a touch or key; any touch or key ends it.

use crate::gfx::{scr_h, scr_w, Canvas, SizeSwap};
use crate::http;
use crate::json::{self, Value};
use crate::text::{self, Style};

/// How long without a touch or key before the sky shows.
pub const SAVER_MS: u64 = 120_000;
/// The positions again every two minutes, as the app's page loads them.
pub const REFRESH_MS: u64 = 120_000;
/// A frame every 66 ms: the stars twinkle and the shooting stars move.
pub const FRAME_MS: u64 = 66;

const YAW: f64 = std::f64::consts::PI; // facing south
const PITCH: f64 = 0.45; // tilted up, as the page starts
const FOV_DEG: f64 = 70.0;

// the page's own tables (stars.html, sky-extras)
const STAR_COLORS: &[(&str, [f64; 3])] = &[
    ("Betelgeuse", [1.0, 0.62, 0.42]), ("Antares", [1.0, 0.58, 0.4]), ("Aldebaran", [1.0, 0.72, 0.5]),
    ("Arcturus", [1.0, 0.78, 0.55]), ("Rigel", [0.72, 0.82, 1.0]), ("Spica", [0.72, 0.8, 1.0]),
    ("Vega", [0.85, 0.9, 1.0]), ("Sirius", [0.9, 0.94, 1.0]), ("Capella", [1.0, 0.9, 0.7]),
    ("Pollux", [1.0, 0.8, 0.58]), ("Alnitak", [0.75, 0.83, 1.0]), ("Alnilam", [0.75, 0.83, 1.0]),
    ("Mintaka", [0.75, 0.83, 1.0]), ("Altair", [0.92, 0.95, 1.0]), ("Deneb", [0.88, 0.92, 1.0]),
    ("Procyon", [0.97, 0.97, 0.9]), ("Achernar", [0.75, 0.85, 1.0]), ("Canopus", [0.98, 0.98, 0.92]),
    ("Hamal", [1.0, 0.78, 0.55]), ("Dubhe", [1.0, 0.85, 0.65]), ("Kochab", [1.0, 0.8, 0.58]),
    ("Alphard", [1.0, 0.75, 0.5]), ("Enif", [1.0, 0.75, 0.52]), ("Scheat", [1.0, 0.68, 0.45]),
    ("Mirach", [1.0, 0.68, 0.45]), ("Almach", [1.0, 0.78, 0.55]), ("Eltanin", [1.0, 0.78, 0.55]),
    ("Alpha Cen", [1.0, 0.92, 0.75]), ("Hadar", [0.75, 0.83, 1.0]), ("Acrux", [0.75, 0.83, 1.0]),
    ("Mimosa", [0.75, 0.83, 1.0]), ("Shaula", [0.75, 0.85, 1.0]), ("Regulus", [0.85, 0.9, 1.0]),
    ("Castor", [0.9, 0.93, 1.0]), ("Mira", [1.0, 0.55, 0.4]), ("Gacrux", [1.0, 0.62, 0.42]),
];
const PLANET_COLORS: &[(&str, [f64; 3])] = &[
    ("Mercury", [0.85, 0.82, 0.78]), ("Venus", [1.0, 0.97, 0.85]), ("Mars", [1.0, 0.55, 0.38]),
    ("Jupiter", [1.0, 0.9, 0.75]), ("Saturn", [0.95, 0.88, 0.65]),
];
const MW_ANCHORS: &[&str] = &["Deneb", "Schedar", "Mirfak", "Capella", "El Nath", "Alhena", "Sirius", "Avior", "Acrux", "Hadar", "Shaula", "Kaus Australis", "Altair", "Deneb"];
const CON_NAMES: &[(&str, &str)] = &[
    ("Ori", "Orion"), ("UMa", "Ursa Major"), ("UMi", "Ursa Minor"), ("Cas", "Cassiopeia"), ("Cyg", "Cygnus"),
    ("Lyr", "Lyra"), ("Aql", "Aquila"), ("Sco", "Scorpius"), ("Sgr", "Sagittarius"), ("Leo", "Leo"),
    ("Tau", "Taurus"), ("Gem", "Gemini"), ("CMa", "Canis Major"), ("CMi", "Canis Minor"), ("Aur", "Auriga"),
    ("Per", "Perseus"), ("And", "Andromeda"), ("Peg", "Pegasus"), ("Boo", "Bootes"), ("Vir", "Virgo"),
    ("CrB", "Corona Borealis"), ("Cep", "Cepheus"), ("Dra", "Draco"), ("Cru", "Crux"), ("Cen", "Centaurus"),
    ("Ari", "Aries"), ("Car", "Carina"), ("Oph", "Ophiuchus"), ("Cap", "Capricornus"), ("Aqr", "Aquarius"),
    ("Cet", "Cetus"), ("Gru", "Grus"), ("PsA", "Piscis Austrinus"), ("Eri", "Eridanus"), ("Hya", "Hydra"),
    ("Psc", "Pisces"), ("Equ", "Equuleus"), ("Lup", "Lupus"), ("Phe", "Phoenix"), ("Vel", "Vela"),
    ("TrA", "Triangulum Australe"), ("Pav", "Pavo"),
];

type V3 = [f64; 3];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(v: V3) -> V3 {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn dir_of(alt: f64, az: f64) -> V3 {
    let (al, z) = (alt.to_radians(), az.to_radians());
    [z.sin() * al.cos(), al.sin(), -z.cos() * al.cos()]
}

fn smooth(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn below(d: V3) -> f64 {
    smooth(0.015, -0.03, d[1])
}

fn pack(c: V3) -> u32 {
    let ch = |x: f64| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
    (ch(c[0]) << 16) | (ch(c[1]) << 8) | ch(c[2])
}

fn mix3(a: V3, b: V3, t: f64) -> V3 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// The page's camera at a screen size.
struct Cam {
    r: V3,
    u: V3,
    f: V3,
    t: f64,
    asp: f64,
    w: f64,
    h: f64,
}

impl Cam {
    fn new(w: i32, h: i32) -> Cam {
        let (cy, sy, cp, sp) = (YAW.cos(), YAW.sin(), PITCH.cos(), PITCH.sin());
        Cam { f: [sy * cp, sp, -cy * cp], r: [cy, 0.0, sy], u: [-sy * sp, cp, cy * sp], t: (FOV_DEG.to_radians() / 2.0).tan(), asp: w as f64 / h.max(1) as f64, w: w as f64, h: h as f64 }
    }

    /// Screen position, and whether it is on the screen (as the page's project()).
    fn project(&self, d: V3) -> Option<(f64, f64, bool)> {
        let (vx, vy, vz) = (dot(d, self.r), dot(d, self.u), dot(d, self.f));
        if vz <= 0.02 {
            return None;
        }
        let sx = (vx / (vz * self.t * self.asp)) * 0.5 + 0.5;
        let sy = 0.5 - (vy / (vz * self.t)) * 0.5;
        Some((sx * self.w, sy * self.h, sx > -0.05 && sx < 1.05 && sy > -0.05 && sy < 1.05))
    }

    fn zoom(&self) -> f64 {
        (1.22 / self.t).sqrt()
    }
}

fn num(v: &Value, k: &str) -> f64 {
    match v.get(k) {
        Some(Value::Num(x)) => *x,
        Some(Value::Int(i)) => *i as f64,
        _ => 0.0,
    }
}

/// A point of light: a star, a planet, the Moon or the Sun.
struct Pt {
    d: V3,
    mag: f64,
    c: V3,
    ph: f64,
    body: bool,
}

/// What does not move between frames, at one screen size: the sky, the Milky Way, the lines
/// and the labels; and the points to twinkle over it.
struct Scene {
    w: i32,
    h: i32,
    base: Vec<u32>,
    pts: Vec<(f64, f64, f64, u32, f64, bool, f64)>, // x, y, size, colour, alpha, big, twinkle phase
}

struct Shoot {
    start: u64,
    x: f64,
    y: f64,
    ang: f64,
    len: f64,
}

pub struct Saver {
    data: Option<Value>,
    why: String,
    fetched: u64,
    pub drawn: u64,
    scenes: Vec<Scene>,
    shoot: Option<Shoot>,
    next_shoot: u64,
    seed: u64,
}

impl Saver {
    pub fn start(port: u16, jar: &mut http::Jar, now: u64) -> Saver {
        let mut sv = Saver { data: None, why: String::new(), fetched: now, drawn: 0, scenes: Vec::new(), shoot: None, next_shoot: now + 9000, seed: now ^ 0x9e37_79b9_7f4a_7c15 };
        sv.load(port, jar);
        sv
    }

    /// The positions, from /ui/sky or the app's own routes; what went wrong said once.
    fn load(&mut self, port: u16, jar: &mut http::Jar) {
        match fetch(port, jar) {
            Ok(d) => {
                self.data = Some(d);
                self.why.clear();
                self.scenes.clear();
            }
            Err(e) => {
                if e != self.why {
                    eprintln!("engine: sky: {}", e);
                }
                if self.data.is_none() {
                    self.scenes.clear(); // the fallback says why
                }
                self.why = e;
            }
        }
    }

    /// True when the next frame is due.
    pub fn due(&self, now: u64) -> bool {
        self.drawn == 0 || now.saturating_sub(self.drawn) >= FRAME_MS
    }

    fn rand(&mut self) -> f64 {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.seed >> 11) as f64) / ((1u64 << 53) as f64)
    }

    /// The frame at w x h for now: the still sky from its cache, the stars twinkling over it,
    /// a shooting star when one is due. The positions are fetched again every two minutes.
    pub fn frame(&mut self, port: u16, jar: &mut http::Jar, now: u64, w: i32, h: i32) -> Canvas {
        if now.saturating_sub(self.fetched) >= REFRESH_MS {
            self.load(port, jar);
            self.fetched = now;
        }
        if now >= self.next_shoot && self.shoot.is_none() {
            let (rx, ry, ra, rl) = (self.rand(), self.rand(), self.rand(), self.rand());
            self.shoot = Some(Shoot { start: now, x: 0.10 + rx * 0.70, y: 0.08 + ry * 0.40, ang: (-20.0 - ra * 40.0f64).to_radians(), len: 240.0 + rl * 260.0 });
            let gap = self.rand();
            self.next_shoot = now + 16000 + (gap * 26000.0) as u64;
        }
        let _swap = SizeSwap::to(w, h);
        if !self.scenes.iter().any(|s| s.w == w && s.h == h) {
            let sc = build(self.data.as_ref(), &self.why, w, h);
            self.scenes.push(sc);
        }
        let mut cv = Canvas::new(0x000000);
        let time = now as f64 / 1000.0;
        if let Some(sc) = self.scenes.iter().find(|s| s.w == w && s.h == h) {
            if cv.px.len() == sc.base.len() {
                cv.px.copy_from_slice(&sc.base);
            }
            for p in sc.pts.iter() {
                let tw = 0.86 + 0.14 * (time * 2.6 + p.6 * 17.0).sin();
                sprite(&mut cv, p.0, p.1, p.2 * tw, p.3, p.4 * tw, p.5);
            }
        }
        let css = css_px(w, h);
        let mut done = false;
        if let Some(s) = &self.shoot {
            let p = (now.saturating_sub(s.start)) as f64 / 900.0;
            if p >= 1.0 {
                done = true;
            } else {
                let e = 1.0 - (1.0 - p) * (1.0 - p); // ease-out
                let o = if p < 0.12 { p / 0.12 } else { 1.0 - (p - 0.12) / 0.88 };
                let (dx, dy) = (s.ang.cos() * s.len * css * e, s.ang.sin() * s.len * css * e);
                let (cx, cy) = (s.x * w as f64 + 65.0 * css + dx, s.y * h as f64 + dy);
                let half = 65.0 * css;
                let n = (2.0 * half) as i32;
                for i in 0..=n {
                    let t = i as f64 / n as f64;
                    let along = -half + t * 2.0 * half;
                    let (px, py) = (cx + along * s.ang.cos(), cy + along * s.ang.sin());
                    let a = (t * 0.95 * o * 255.0) as u32;
                    for k in [-1.0f64, 0.0, 1.0] {
                        let (ox, oy) = (-s.ang.sin() * k * 0.8, s.ang.cos() * k * 0.8);
                        cv.blend((px + ox).round() as i32, (py + oy).round() as i32, 0xDCEBFF, if k == 0.0 { a } else { a / 2 });
                    }
                }
            }
        }
        if done {
            self.shoot = None;
        }
        cv
    }
}

/// css px to screen px: the panel is read close, the monitor from across a desk.
fn css_px(w: i32, h: i32) -> f64 {
    if w < h { 1.3 } else { 1.0 }
}

fn get(port: u16, path: &str, jar: &mut http::Jar) -> Result<Value, String> {
    let r = http::request(port, "GET", path, None, "", jar).map_err(|e| format!("{}: {}", path, e))?;
    if r.status != 200 {
        return Err(format!("{} answered {}", path, r.status));
    }
    json::parse(&r.body).map_err(|e| format!("{}: not JSON ({})", path, e))
}

/// The sky: GET /ui/sky (positions from the app, with the session's cookies); when that
/// fails, the two routes the app's own STARS page reads, put together the same way.
pub fn fetch(port: u16, jar: &mut http::Jar) -> Result<Value, String> {
    let first = match get(port, "/ui/sky", jar) {
        Ok(v) => match find_sky(&v) {
            Some(n) => return Ok(n.clone()),
            None => "/ui/sky: no sky in its answer".to_string(),
        },
        Err(e) => e,
    };
    let stars = match get(port, "/api/stars/sky", jar) {
        Ok(v) => v,
        Err(e) => return Err(format!("{}; {}", first, e)),
    };
    if !stars.truthy("available") {
        return Err(format!("{}; /api/stars/sky: {}", first, stars.sd("reason")));
    }
    let mut node: Vec<(String, Value)> = vec![("t".to_string(), Value::Str("sky".to_string())), ("available".to_string(), Value::Bool(true))];
    for key in ["stars", "constellation_lines"] {
        if let Some(x) = stars.get(key) {
            node.push((key.to_string(), x.clone()));
        }
    }
    if let Ok(c) = get(port, "/api/celestial/sky", jar) {
        if c.truthy("available") {
            for key in ["sun", "moon", "planets", "is_daytime", "is_placeholder"] {
                if let Some(x) = c.get(key) {
                    node.push((key.to_string(), x.clone()));
                }
            }
        }
    }
    eprintln!("engine: sky: {}; the app's own sky routes answered", first);
    Ok(Value::Obj(node))
}

fn find_sky(v: &Value) -> Option<&Value> {
    if v.is_obj() && v.s("t") == Some("sky") {
        return Some(v);
    }
    match v {
        Value::Arr(a) => a.iter().find_map(find_sky),
        Value::Obj(o) => o.iter().find_map(|(_, x)| find_sky(x)),
        _ => None,
    }
}

/// One point of light as the page's point shader draws it: a soft core, and on the big ones
/// two rays.
fn sprite(cv: &mut Canvas, x: f64, y: f64, s: f64, c: u32, alpha: f64, big: bool) {
    let half = (s / 2.0).max(0.5);
    let (x0, x1) = ((x - half).floor() as i32, (x + half).ceil() as i32);
    let (y0, y1) = ((y - half).floor() as i32, (y + half).ceil() as i32);
    for py in y0..=y1 {
        for px in x0..=x1 {
            let qx = (px as f64 + 0.5 - x) / half;
            let qy = (py as f64 + 0.5 - y) / half;
            if qx.abs() > 1.0 || qy.abs() > 1.0 {
                continue;
            }
            let r2 = qx * qx + qy * qy;
            let mut a = (-r2 * 5.0).exp();
            if big {
                a += 0.35 * (-qx.abs() * 9.0 - qy.abs() * 1.6).exp() + 0.35 * (-qy.abs() * 9.0 - qx.abs() * 1.6).exp();
            }
            let a = a.clamp(0.0, 1.0) * alpha;
            if a >= 0.01 {
                cv.blend(px, py, c, (a * 255.0) as u32);
            }
        }
    }
}

fn line(cv: &mut Canvas, a: (f64, f64), b: (f64, f64), c: u32, aa: f64, ab: f64) {
    let n = ((b.0 - a.0).abs().max((b.1 - a.1).abs())).ceil().max(1.0) as i32;
    for i in 0..=n {
        let t = i as f64 / n as f64;
        let al = (aa + (ab - aa) * t).clamp(0.0, 1.0);
        if al >= 0.01 {
            cv.blend((a.0 + (b.0 - a.0) * t).round() as i32, (a.1 + (b.1 - a.1) * t).round() as i32, c, (al * 255.0) as u32);
        }
    }
}

/// Text centred on (x, y) with the page's letter-spacing and a dark halo.
fn label(cv: &mut Canvas, s: &str, x: f64, y: f64, size: u16, c: u32, bold: bool) {
    let st = Style::Px(if bold { 1 } else { 0 }, size);
    let gap = (size as f64 * 0.12).round() as i32;
    let chars: Vec<String> = s.chars().map(|ch| ch.to_string()).collect();
    let total: i32 = chars.iter().map(|ch| text::width(ch, st)).sum::<i32>() + gap * (chars.len() as i32 - 1).max(0);
    let lh = text::line_h(st);
    let (mut px, py) = (x.round() as i32 - total / 2, y.round() as i32 - lh / 2);
    for ch in &chars {
        for (ox, oy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let _ = cv.text(ch, px + ox, py + oy, st, 0x02050c);
        }
        let w = cv.text(ch, px, py, st, c);
        px += w + gap;
    }
}

/// The still part of the sky at w x h (the current screen size).
fn build(sky: Option<&Value>, why: &str, w: i32, h: i32) -> Scene {
    let cam = Cam::new(w, h);
    let css = css_px(w, h);
    let mut cv = Canvas::new(0x02050c);
    let sun_alt = sky.and_then(|s| s.get("sun")).map(|s| num(s, "alt")).unwrap_or(-30.0);
    let day = ((sun_alt + 10.0) / 16.0).clamp(0.0, 1.0);
    // the sky: the page's gradient shader, pixel by pixel
    let zen = mix3([0.004, 0.010, 0.028], [0.22, 0.45, 0.80], day);
    let hor = mix3([0.030, 0.060, 0.105], [0.55, 0.70, 0.88], day);
    for py in 0..h {
        let vy = 1.0 - (py as f64 + 0.5) / h as f64 * 2.0;
        for px in 0..w {
            let vx = (px as f64 + 0.5) / w as f64 * 2.0 - 1.0;
            let ray = norm([
                cam.f[0] + cam.r[0] * vx * cam.t * cam.asp + cam.u[0] * vy * cam.t,
                cam.f[1] + cam.r[1] * vx * cam.t * cam.asp + cam.u[1] * vy * cam.t,
                cam.f[2] + cam.r[2] * vx * cam.t * cam.asp + cam.u[2] * vy * cam.t,
            ]);
            let hh = ray[1].clamp(-0.25, 1.0);
            let mut c = mix3(hor, zen, smooth(0.0, 0.7, hh));
            if ray[1] < 0.0 {
                c = mix3([0.010, 0.016, 0.022], c, (ray[1] * 6.0).exp());
            }
            cv.px[(py * w + px) as usize] = pack(c);
        }
    }
    let mut pts_out: Vec<(f64, f64, f64, u32, f64, bool, f64)> = Vec::new();
    let Some(s) = sky else {
        label(&mut cv, "the sky is not available yet", w as f64 / 2.0, h as f64 * 0.45, (13.0 * css) as u16, 0x96BEF0, false);
        if !why.is_empty() {
            // the reason, as the app's page shows it under its title
            let short: String = why.chars().take(70).collect();
            label(&mut cv, &short, w as f64 / 2.0, h as f64 * 0.45 + 30.0 * css, (10.0 * css) as u16, 0x5A6E8C, false);
        }
        return Scene { w, h, base: cv.px.clone(), pts: pts_out };
    };
    // the points: catalog stars, then the planets, the Moon and the Sun (the page's bodies)
    let mut pts: Vec<Pt> = Vec::new();
    let mut by_name: Vec<(String, V3)> = Vec::new();
    for (i, st) in s.arr("stars").iter().enumerate() {
        let name = st.sd("name").to_string();
        let mag = num(st, "mag");
        let d = dir_of(num(st, "alt"), num(st, "az"));
        let c = STAR_COLORS.iter().find(|(n, _)| *n == name.as_str()).map(|(_, c)| *c).unwrap_or(if mag < 1.5 { [0.92, 0.95, 1.0] } else { [0.85, 0.89, 0.98] });
        by_name.push((name, d));
        pts.push(Pt { d, mag, c, ph: (i as f64 * 0.7317) % 1.0, body: false });
    }
    let find = |n: &str| by_name.iter().find(|(k, _)| k.as_str() == n).map(|(_, d)| *d);
    let mut bodies: Vec<(String, V3, f64)> = Vec::new(); // name, direction, altitude
    for p in s.arr("planets") {
        let name = p.sd("name").to_string();
        let d = dir_of(num(p, "alt"), num(p, "az"));
        let c = PLANET_COLORS.iter().find(|(n, _)| *n == name.as_str()).map(|(_, c)| *c).unwrap_or([1.0, 1.0, 1.0]);
        pts.push(Pt { d, mag: -0.5, c, ph: 0.5, body: true });
        bodies.push((name, d, num(p, "alt")));
    }
    let mut moon_lab: Option<(V3, f64, f64)> = None;
    if let Some(m) = s.get("moon") {
        let d = dir_of(num(m, "alt"), num(m, "az"));
        pts.push(Pt { d, mag: -0.5, c: [1.0, 1.0, 1.0], ph: 0.5, body: true });
        let lit = match m.get("illuminated_fraction") {
            Some(_) => num(m, "illuminated_fraction"),
            None => num(m, "illum"),
        };
        moon_lab = Some((d, num(m, "alt"), lit));
    }
    if let Some(sun) = s.get("sun") {
        if num(sun, "alt") > -1.0 {
            pts.push(Pt { d: dir_of(num(sun, "alt"), num(sun, "az")), mag: -0.5, c: [1.0, 1.0, 1.0], ph: 0.5, body: true });
        }
    }
    // the Milky Way: a band through its anchor stars (Catmull-Rom), faint, by night only
    let anchors: Vec<V3> = MW_ANCHORS.iter().filter_map(|n| find(*n)).collect();
    if anchors.len() >= 4 && day < 1.0 {
        let n = anchors.len() - 1;
        let cat = |p0: V3, p1: V3, p2: V3, p3: V3, t: f64| -> V3 {
            let (t2, t3) = (t * t, t * t * t);
            let mut o = [0.0; 3];
            for k in 0..3 {
                o[k] = 0.5 * (2.0 * p1[k] + (p2[k] - p0[k]) * t + (2.0 * p0[k] - 5.0 * p1[k] + 4.0 * p2[k] - p3[k]) * t2 + (3.0 * p1[k] - p0[k] - 3.0 * p2[k] + p3[k]) * t3);
            }
            norm(o)
        };
        let mut strip: Vec<(V3, f64)> = Vec::new(); // vertex, side (+1 / -1)
        for sgi in 0..n {
            let (p0, p1, p2, p3) = (anchors[(sgi + n - 1) % n], anchors[sgi], anchors[sgi + 1], anchors[(sgi + 2) % n]);
            for ti in 0..12 {
                let u = ti as f64 / 12.0;
                let c = cat(p0, p1, p2, p3, u);
                let c2 = cat(p0, p1, p2, p3, u + 0.02);
                let tan = norm([c2[0] - c[0], c2[1] - c[1], c2[2] - c[2]]);
                let side = norm([tan[1] * c[2] - tan[2] * c[1], tan[2] * c[0] - tan[0] * c[2], tan[0] * c[1] - tan[1] * c[0]]);
                strip.push(([c[0] + side[0] * 0.14, c[1] + side[1] * 0.14, c[2] + side[2] * 0.14], 1.0));
                strip.push(([c[0] - side[0] * 0.14, c[1] - side[1] * 0.14, c[2] - side[2] * 0.14], -1.0));
            }
        }
        for i in 0..strip.len().saturating_sub(2) {
            tri(&mut cv, &cam, [strip[i], strip[i + 1], strip[i + 2]], day);
        }
    }
    // constellation lines: pairs (or runs) of names
    let mut centroids: Vec<(String, V3)> = Vec::new();
    if let Some(Value::Obj(cons)) = s.get("constellation_lines") {
        for (con, segs) in cons {
            if let Value::Arr(list) = segs {
                for seg in list {
                    if let Value::Arr(names) = seg {
                        let ds: Vec<Option<V3>> = names.iter().map(|n| if let Value::Str(nm) = n { find(nm.as_str()) } else { None }).collect();
                        for pair in ds.windows(2) {
                            if let (Some(a), Some(b)) = (pair[0], pair[1]) {
                                if let (Some(pa), Some(pb)) = (cam.project(a), cam.project(b)) {
                                    line(&mut cv, (pa.0, pa.1), (pb.0, pb.1), pack([0.45, 0.62, 0.9]), 0.34 * (1.0 - below(a)), 0.34 * (1.0 - below(b)));
                                }
                            }
                        }
                    }
                }
            }
            // the constellation's place: the mean direction of its stars
            let mut v = [0.0; 3];
            let mut k = 0;
            for st in s.arr("stars") {
                if st.sd("con") == con.as_str() {
                    let d = dir_of(num(st, "alt"), num(st, "az"));
                    v = [v[0] + d[0], v[1] + d[1], v[2] + d[2]];
                    k += 1;
                }
            }
            if k > 0 {
                centroids.push((con.clone(), norm(v)));
            }
        }
    }
    // labels: cardinal points, constellation names, planets, the Moon
    let fs = (11.0 * css).round() as u16;
    for (t, az) in [("N", 0.0f64), ("E", 90.0), ("S", 180.0), ("W", 270.0)] {
        if let Some((x, y, vis)) = cam.project(dir_of(1.2, az)) {
            if vis {
                label(&mut cv, t, x, y, fs, pack([120.0 / 255.0 * 0.9, 160.0 / 255.0 * 0.9, 210.0 / 255.0 * 0.9]), false);
            }
        }
    }
    for (con, d) in &centroids {
        if d[1] < -0.06 {
            continue;
        }
        if let Some((x, y, vis)) = cam.project(*d) {
            if vis {
                let name = CON_NAMES.iter().find(|(c, _)| *c == con.as_str()).map(|(_, n)| *n).unwrap_or(con.as_str());
                label(&mut cv, name, x, y, fs, pack(mix3([0.008, 0.02, 0.047], [150.0 / 255.0, 190.0 / 255.0, 240.0 / 255.0], 0.75)), false);
            }
        }
    }
    for (name, d, alt) in &bodies {
        if *alt > -1.0 {
            if let Some((x, y, vis)) = cam.project(*d) {
                if vis {
                    label(&mut cv, name, x, y + 14.0 * css, fs, pack(mix3([0.008, 0.02, 0.047], [1.0, 225.0 / 255.0, 170.0 / 255.0], 0.85)), false);
                }
            }
        }
    }
    if let Some((d, alt, lit)) = moon_lab {
        if alt > -1.0 {
            if let Some((x, y, vis)) = cam.project(d) {
                if vis {
                    let t = format!("Moon {}%", (lit * 100.0).round() as i64);
                    label(&mut cv, &t, x, y + 18.0 * css, fs, pack(mix3([0.008, 0.02, 0.047], [230.0 / 255.0, 235.0 / 255.0, 245.0 / 255.0], 0.9)), false);
                }
            }
        }
    }
    // the points, projected once; they twinkle frame by frame
    let zoom = cam.zoom();
    for p in &pts {
        if let Some((x, y, vis)) = cam.project(p.d) {
            if !vis {
                continue;
            }
            let mut sz = (9.5 - p.mag * 1.75).clamp(1.6, 11.0) * zoom;
            if p.body {
                sz = 8.0 * zoom;
            }
            let ba = 1.0 - below(p.d);
            let dd = if p.body { 1.0 } else { 1.0 - day * 0.93 };
            let a = ba * dd;
            if a < 0.01 {
                continue;
            }
            pts_out.push((x, y, sz, pack(p.c), a, sz >= 7.2, p.ph));
        }
    }
    Scene { w, h, base: cv.px.clone(), pts: pts_out }
}

/// One triangle of the Milky Way strip, as the page's band shader shades it.
fn tri(cv: &mut Canvas, cam: &Cam, v: [(V3, f64); 3], day: f64) {
    let mut p = [(0.0f64, 0.0f64); 3];
    for i in 0..3 {
        match cam.project(v[i].0) {
            Some((x, y, _)) => p[i] = (x, y),
            None => return,
        }
    }
    let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
    if area.abs() < 1e-6 {
        return;
    }
    let (w, h) = (scr_w(), scr_h());
    let x0 = p.iter().map(|q| q.0).fold(f64::MAX, f64::min).floor().max(0.0) as i32;
    let x1 = p.iter().map(|q| q.0).fold(f64::MIN, f64::max).ceil().min(w as f64 - 1.0) as i32;
    let y0 = p.iter().map(|q| q.1).fold(f64::MAX, f64::min).floor().max(0.0) as i32;
    let y1 = p.iter().map(|q| q.1).fold(f64::MIN, f64::max).ceil().min(h as f64 - 1.0) as i32;
    let bl = [below(v[0].0), below(v[1].0), below(v[2].0)];
    for py in y0..=y1 {
        for px in x0..=x1 {
            let (fx, fy) = (px as f64 + 0.5, py as f64 + 0.5);
            let w0 = ((p[1].0 - fx) * (p[2].1 - fy) - (p[2].0 - fx) * (p[1].1 - fy)) / area;
            let w1 = ((p[2].0 - fx) * (p[0].1 - fy) - (p[0].0 - fx) * (p[2].1 - fy)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let side = w0 * v[0].1 + w1 * v[1].1 + w2 * v[2].1;
            let vb = w0 * bl[0] + w1 * bl[1] + w2 * bl[2];
            let edge = 1.0 - side.abs();
            let hn = ((fx * 0.05 * 127.1 + fy * 0.05 * 311.7).sin() * 43758.5453).rem_euclid(1.0);
            let a = edge * edge * 0.13 * (hn * 0.5 + 0.5) * (1.0 - day) * (1.0 - vb);
            if a >= 0.005 {
                cv.blend(px, py, pack([0.62, 0.72, 0.95]), (a * 255.0) as u32);
            }
        }
    }
}
