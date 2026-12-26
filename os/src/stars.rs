//! HOM3OS's screensaver: the app's sky, drawn as the engine draws it (engine/
//! client/src/sky.rs, itself from the app's stars.html), on HOM3OS's own
//! screens (the PIN gate's welcome and lock screens included) after two
//! minutes without a touch, a key or the mouse. The first touch or key only
//! wakes it. The app runs its own sky while it shows; this never draws over a
//! program.
//!
//! One astronomy, in the app: the desk thread fetches GET /ui/sky (positions
//! only, no session needed) every two minutes and hands the body to
//! `take_sky`. Until the first answer, or while the app says the sky is not
//! available, a plain field of stars stands in.
//!
//! The still sky (gradient, Milky Way, figure lines, labels) is drawn once per
//! refresh straight into the panel; frames restore small saved patches under
//! the twinkling points and the shooting star. No floating-point library
//! exists here (no_std): sqrt is the CPU's instruction, sin and exp are
//! range-reduced series (graphics accuracy).
use crate::draw::{self, Canvas};
use crate::font;
use core::sync::atomic::{AtomicU32, Ordering};

pub const IDLE_MS: u64 = 120_000;
/// How often the desk thread asks the app for the sky.
pub const REFRESH_MS: u64 = 120_000;
const N: usize = 180;
// x, y (pixels), peak brightness, twinkle phase
static mut STARS: [(u16, u16, u8, u8); N] = [(0, 0, 0, 0); N];
static mut SEED: u32 = 0x2545_F491;

fn rnd() -> u32 {
    let mut x = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(SEED)) };
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(SEED), x) };
    x
}

/// Black, then a fresh field (the stand-in until the app's sky answers).
fn plain_start(cv: &Canvas) {
    if cv.w < 4 || cv.h < 4 {
        return;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(SEED), (crate::time::uptime_ms_raw() as u32) | 1) };
    cv.rect(0, 0, cv.w, cv.h, 0);
    for i in 0..N {
        let s = ((rnd() % (cv.w as u32 - 2)) as u16, (rnd() % (cv.h as u32 - 2)) as u16, (96 + rnd() % 160) as u8, (rnd() & 0xFF) as u8);
        unsafe { (*core::ptr::addr_of_mut!(STARS))[i] = s };
    }
}

/// One frame of the stand-in: every star twinkles on its own slow triangle
/// wave, and one in sixteen drifts down a pixel, wrapping at the bottom.
fn plain_frame(cv: &Canvas, t_ms: u64) {
    if cv.w < 4 || cv.h < 4 {
        return;
    }
    let step = (t_ms / 66) as u32;
    for i in 0..N {
        let (x, y, peak, ph) = unsafe { (*core::ptr::addr_of!(STARS))[i] };
        let w = step.wrapping_add(ph as u32 * 4) % 128;
        let tri = if w < 64 { w } else { 127 - w };
        let level = (peak as u32 * (64 + tri * 3) / 256).min(255);
        // a cool white; the dimmer ones lean to HOM3 blue
        let blue = (level + (255 - level) / 6).min(255);
        let c = (level << 16) | (level << 8) | blue;
        if (step + i as u32) % 16 == 0 {
            cv.rect(x as usize, y as usize, 2, 2, 0);
            let ny = if y as usize + 3 >= cv.h { 0 } else { y + 1 };
            unsafe { (*core::ptr::addr_of_mut!(STARS))[i].1 = ny };
            cv.rect(x as usize, ny as usize, 2, 2, c);
        } else {
            cv.rect(x as usize, y as usize, 2, 2, c);
        }
    }
}

// ================================================================ maths
const PI: f64 = 3.141_592_653_589_793;
const LN2: f64 = 0.693_147_180_559_945_3;

fn sqrt(x: f64) -> f64 {
    if !(x > 0.0) {
        return 0.0;
    }
    let r: f64;
    unsafe { core::arch::asm!("fsqrt {0:d}, {1:d}", out(vreg) r, in(vreg) x, options(pure, nomem, nostack)) };
    r
}

fn floor(x: f64) -> f64 {
    let i = x as i64 as f64;
    if i > x {
        i - 1.0
    } else {
        i
    }
}

fn ceil(x: f64) -> f64 {
    -floor(-x)
}

fn fabs(x: f64) -> f64 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

fn fmin(a: f64, b: f64) -> f64 {
    if a < b {
        a
    } else {
        b
    }
}

fn fmax(a: f64, b: f64) -> f64 {
    if a > b {
        a
    } else {
        b
    }
}

fn clamp(x: f64, lo: f64, hi: f64) -> f64 {
    fmax(lo, fmin(hi, x))
}

fn fract(x: f64) -> f64 {
    x - floor(x)
}

/// sin: reduced to [-pi/2, pi/2], then the series to x^11 (error < 1e-7).
fn sin(x: f64) -> f64 {
    let k = floor(x / (2.0 * PI) + 0.5);
    let mut y = x - k * 2.0 * PI;
    if y > PI / 2.0 {
        y = PI - y;
    } else if y < -PI / 2.0 {
        y = -PI - y;
    }
    let y2 = y * y;
    y * (1.0 - y2 / 6.0 * (1.0 - y2 / 20.0 * (1.0 - y2 / 42.0 * (1.0 - y2 / 72.0 * (1.0 - y2 / 110.0)))))
}

fn cos(x: f64) -> f64 {
    sin(x + PI / 2.0)
}

/// exp: 2^k e^r with |r| <= ln2/2, the series to r^10.
fn exp(x: f64) -> f64 {
    if x < -60.0 {
        return 0.0;
    }
    let x = fmin(x, 60.0);
    let k = floor(x / LN2 + 0.5);
    let r = x - k * LN2;
    let mut s = 1.0;
    let mut term = 1.0;
    let mut i = 1.0;
    while i <= 10.0 {
        term = term * r / i;
        s += term;
        i += 1.0;
    }
    s * f64::from_bits(((k as i64 + 1023) as u64) << 52)
}

type V3 = [f64; 3];

fn norm(v: V3) -> V3 {
    let l = fmax(sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]), 1e-9);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn mix3(a: V3, b: V3, t: f64) -> V3 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn smooth(e0: f64, e1: f64, x: f64) -> f64 {
    let t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How far below the horizon a direction is, 0 above to 1 below (sky.rs's below()).
fn below(d: V3) -> f64 {
    smooth(0.015, -0.03, d[1])
}

fn pack(c: V3) -> u32 {
    let ch = |x: f64| (clamp(x, 0.0, 1.0) * 255.0 + 0.5) as u32;
    (ch(c[0]) << 16) | (ch(c[1]) << 8) | ch(c[2])
}

/// alt, az in degrees (az east of north) to a direction: x east, y up, z south.
fn dir_of(alt: f64, az: f64) -> V3 {
    let (al, z) = (alt * (PI / 180.0), az * (PI / 180.0));
    [sin(z) * cos(al), sin(al), -cos(z) * cos(al)]
}

// The page's camera: yaw pi (facing south), pitch 0.45 rad, 70 degree vertical
// field. With yaw pi: forward (0, sin p, cos p), right (-1, 0, 0), up (0, cos p, -sin p).
const SP: f64 = 0.434_965_534_111_230_2; // sin 0.45
const CP: f64 = 0.900_447_102_352_677_2; // cos 0.45
const T: f64 = 0.700_207_538_209_710_2; // tan 35 degrees

/// Screen position and whether it is on the screen (sky.rs's Cam::project).
fn project(d: V3, w: f64, h: f64) -> Option<(f64, f64, bool)> {
    let vx = -d[0];
    let vy = CP * d[1] - SP * d[2];
    let vz = SP * d[1] + CP * d[2];
    if vz <= 0.02 {
        return None;
    }
    let sx = (vx / (vz * T * (w / h))) * 0.5 + 0.5;
    let sy = 0.5 - (vy / (vz * T)) * 0.5;
    Some((sx * w, sy * h, sx > -0.05 && sx < 1.05 && sy > -0.05 && sy < 1.05))
}

// ================================================================ the sky's data
const MAXS: usize = 256;
const MAXL: usize = 512;

#[derive(Clone, Copy)]
struct Sky {
    ok: bool,
    sun_alt: f64,
    sun_az: f64,
    moon_alt: f64,
    moon_az: f64,
    moon_lit: f64,
    moon_seen: bool,
    pl_alt: [f64; 5],
    pl_az: [f64; 5],
    pl_seen: [bool; 5],
    ns: usize,
    alt: [f32; MAXS],
    az: [f32; MAXS],
    mag: [f32; MAXS],
    name: [[u8; 16]; MAXS],
    nlen: [u8; MAXS],
    con: [[u8; 4]; MAXS],
    nl: usize,
    la: [u16; MAXL],
    lb: [u16; MAXL],
}

const SKY0: Sky = Sky {
    ok: false,
    sun_alt: -30.0,
    sun_az: 0.0,
    moon_alt: -90.0,
    moon_az: 0.0,
    moon_lit: 0.0,
    moon_seen: false,
    pl_alt: [-90.0; 5],
    pl_az: [0.0; 5],
    pl_seen: [false; 5],
    ns: 0,
    alt: [0.0; MAXS],
    az: [0.0; MAXS],
    mag: [9.0; MAXS],
    name: [[0; 16]; MAXS],
    nlen: [0; MAXS],
    con: [[0; 4]; MAXS],
    nl: 0,
    la: [0; MAXL],
    lb: [0; MAXL],
};

// STAGE: the desk thread parses into it; LIVE: published under the kernel
// lock; SNAP: the main loop's copy for one build (taken under the lock too).
static mut STAGE: Sky = SKY0;
static mut LIVE: Sky = SKY0;
static mut SNAP: Sky = SKY0;
static GEN: AtomicU32 = AtomicU32::new(0);

const PLANETS: [&str; 5] = ["Mercury", "Venus", "Mars", "Jupiter", "Saturn"];
const PLANET_COLORS: [V3; 5] = [[0.85, 0.82, 0.78], [1.0, 0.97, 0.85], [1.0, 0.55, 0.38], [1.0, 0.9, 0.75], [0.95, 0.88, 0.65]];
const MW_ANCHORS: [&str; 14] = ["Deneb", "Schedar", "Mirfak", "Capella", "El Nath", "Alhena", "Sirius", "Avior", "Acrux", "Hadar", "Shaula", "Kaus Australis", "Altair", "Deneb"];
const STAR_COLORS: &[(&str, V3)] = &[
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

// ---------------------------------------------------------------- the reply's parser
// Only what the sky needs, read wherever the sky node sits in the reply (the
// screen wraps it): each key is found by name, its value parsed in place.
struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cur<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\n' | b'\r' | b'\t') {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> u8 {
        self.ws();
        if self.i < self.b.len() {
            self.b[self.i]
        } else {
            0
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == c {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        if !self.eat(b'"') {
            return None;
        }
        let s = self.i;
        while self.i < self.b.len() && self.b[self.i] != b'"' {
            if self.b[self.i] == b'\\' {
                self.i += 1;
            }
            self.i += 1;
        }
        if self.i >= self.b.len() {
            return None;
        }
        let r = &self.b[s..self.i];
        self.i += 1;
        Some(r)
    }

    fn number(&mut self) -> Option<f64> {
        self.ws();
        let b = self.b;
        let mut neg = false;
        if self.i < b.len() && b[self.i] == b'-' {
            neg = true;
            self.i += 1;
        }
        let mut v = 0.0f64;
        let mut any = false;
        while self.i < b.len() && b[self.i].is_ascii_digit() {
            v = v * 10.0 + (b[self.i] - b'0') as f64;
            self.i += 1;
            any = true;
        }
        if self.i < b.len() && b[self.i] == b'.' {
            self.i += 1;
            let mut f = 0.1;
            while self.i < b.len() && b[self.i].is_ascii_digit() {
                v += (b[self.i] - b'0') as f64 * f;
                f *= 0.1;
                self.i += 1;
                any = true;
            }
        }
        if self.i < b.len() && (b[self.i] == b'e' || b[self.i] == b'E') {
            self.i += 1;
            let mut eneg = false;
            if self.i < b.len() && (b[self.i] == b'-' || b[self.i] == b'+') {
                eneg = b[self.i] == b'-';
                self.i += 1;
            }
            let mut e = 0i32;
            while self.i < b.len() && b[self.i].is_ascii_digit() {
                e = (e * 10 + (b[self.i] - b'0') as i32).min(400);
                self.i += 1;
            }
            let mut k = 0;
            while k < e {
                if eneg {
                    v /= 10.0;
                } else {
                    v *= 10.0;
                }
                k += 1;
            }
        }
        if !any {
            return None;
        }
        Some(if neg { -v } else { v })
    }

    /// Step over any value (bounded nesting).
    fn skip(&mut self, depth: u32) -> bool {
        if depth > 32 {
            return false;
        }
        match self.peek() {
            b'"' => self.string().is_some(),
            b'{' => {
                self.i += 1;
                if self.eat(b'}') {
                    return true;
                }
                loop {
                    if self.string().is_none() || !self.eat(b':') || !self.skip(depth + 1) {
                        return false;
                    }
                    if self.eat(b',') {
                        continue;
                    }
                    return self.eat(b'}');
                }
            }
            b'[' => {
                self.i += 1;
                if self.eat(b']') {
                    return true;
                }
                loop {
                    if !self.skip(depth + 1) {
                        return false;
                    }
                    if self.eat(b',') {
                        continue;
                    }
                    return self.eat(b']');
                }
            }
            b't' | b'f' | b'n' => {
                while self.i < self.b.len() && self.b[self.i].is_ascii_alphabetic() {
                    self.i += 1;
                }
                true
            }
            _ => self.number().is_some(),
        }
    }
}

/// Each member of the object at the cursor: f(key, cursor) consumes its value.
fn members<'a>(c: &mut Cur<'a>, f: &mut dyn FnMut(&'a [u8], &mut Cur<'a>) -> bool) -> bool {
    if !c.eat(b'{') {
        return false;
    }
    if c.eat(b'}') {
        return true;
    }
    loop {
        let k = match c.string() {
            Some(k) => k,
            None => return false,
        };
        if !c.eat(b':') || !f(k, c) {
            return false;
        }
        if c.eat(b',') {
            continue;
        }
        return c.eat(b'}');
    }
}

/// Each element of the array at the cursor: f(cursor) consumes it.
fn elements<'a>(c: &mut Cur<'a>, f: &mut dyn FnMut(&mut Cur<'a>) -> bool) -> bool {
    if !c.eat(b'[') {
        return false;
    }
    if c.eat(b']') {
        return true;
    }
    loop {
        if !f(c) {
            return false;
        }
        if c.eat(b',') {
            continue;
        }
        return c.eat(b']');
    }
}

fn num_into(c: &mut Cur, v: &mut f64) -> bool {
    match c.number() {
        Some(x) => {
            *v = x;
            true
        }
        None => false,
    }
}

fn str_into<'a>(c: &mut Cur<'a>, v: &mut &'a [u8]) -> bool {
    match c.string() {
        Some(x) => {
            *v = x;
            true
        }
        None => false,
    }
}

/// The value's position for `"key":` (the first occurrence), or None.
fn find_key(b: &[u8], key: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + key.len() + 2 <= b.len() {
        if b[i] == b'"' && &b[i + 1..i + 1 + key.len()] == key && b[i + 1 + key.len()] == b'"' {
            let mut j = i + 2 + key.len();
            while j < b.len() && matches!(b[j], b' ' | b'\n' | b'\r' | b'\t') {
                j += 1;
            }
            if j < b.len() && b[j] == b':' {
                return Some(j + 1);
            }
        }
        i += 1;
    }
    None
}

fn star_index(s: &Sky, n: &[u8]) -> Option<usize> {
    let n = &n[..n.len().min(16)];
    (0..s.ns).find(|&i| &s.name[i][..s.nlen[i] as usize] == n)
}

fn add_line(s: &mut Sky, a: &[u8], b: &[u8]) {
    if s.nl >= MAXL {
        return;
    }
    if let (Some(ia), Some(ib)) = (star_index(s, a), star_index(s, b)) {
        s.la[s.nl] = ia as u16;
        s.lb[s.nl] = ib as u16;
        s.nl += 1;
    }
}

/// The body of GET /ui/sky (the desk thread, every REFRESH_MS): parsed, then
/// published for the next frame. A reply without the sky leaves the stand-in.
pub fn take_sky(body: &[u8]) {
    let s = unsafe { &mut *core::ptr::addr_of_mut!(STAGE) };
    *s = SKY0;
    let avail = match find_key(body, b"available") {
        Some(p) => {
            let mut c = Cur { b: body, i: p };
            c.peek() == b't'
        }
        None => false,
    };
    if avail {
        if let Some(p) = find_key(body, b"stars") {
            let mut c = Cur { b: body, i: p };
            elements(&mut c, &mut |c| {
                let mut nm: &[u8] = b"";
                let mut cn: &[u8] = b"";
                let (mut a, mut z, mut m) = (0.0f64, 0.0f64, 9.0f64);
                let ok = members(c, &mut |k, c| match k {
                    b"name" => str_into(c, &mut nm),
                    b"con" => str_into(c, &mut cn),
                    b"alt" => num_into(c, &mut a),
                    b"az" => num_into(c, &mut z),
                    b"mag" => num_into(c, &mut m),
                    _ => c.skip(0),
                });
                if ok && s.ns < MAXS {
                    let i = s.ns;
                    s.alt[i] = a as f32;
                    s.az[i] = z as f32;
                    s.mag[i] = m as f32;
                    let l = nm.len().min(16);
                    s.name[i][..l].copy_from_slice(&nm[..l]);
                    s.nlen[i] = l as u8;
                    let lc = cn.len().min(4);
                    s.con[i][..lc].copy_from_slice(&cn[..lc]);
                    s.ns += 1;
                }
                ok
            });
        }
        if let Some(p) = find_key(body, b"constellation_lines") {
            let mut c = Cur { b: body, i: p };
            members(&mut c, &mut |_k, c| {
                elements(c, &mut |c| {
                    let mut a: &[u8] = b"";
                    let mut b: &[u8] = b"";
                    let mut k = 0u32;
                    let ok = elements(c, &mut |c| {
                        let r = if k == 0 {
                            str_into(c, &mut a)
                        } else if k == 1 {
                            str_into(c, &mut b)
                        } else {
                            c.skip(0)
                        };
                        k += 1;
                        r
                    });
                    if ok {
                        add_line(s, a, b);
                    }
                    ok
                })
            });
        }
        if let Some(p) = find_key(body, b"planets") {
            let mut c = Cur { b: body, i: p };
            elements(&mut c, &mut |c| {
                let mut nm: &[u8] = b"";
                let (mut a, mut z) = (-90.0f64, 0.0f64);
                let ok = members(c, &mut |k, c| match k {
                    b"name" => str_into(c, &mut nm),
                    b"alt" => num_into(c, &mut a),
                    b"az" => num_into(c, &mut z),
                    _ => c.skip(0),
                });
                if let Some(j) = PLANETS.iter().position(|p| p.as_bytes() == nm) {
                    s.pl_alt[j] = a;
                    s.pl_az[j] = z;
                    s.pl_seen[j] = true;
                }
                ok
            });
        }
        if let Some(p) = find_key(body, b"sun") {
            let mut c = Cur { b: body, i: p };
            let (mut a, mut z) = (-30.0f64, 0.0f64);
            members(&mut c, &mut |k, c| match k {
                b"alt" => num_into(c, &mut a),
                b"az" => num_into(c, &mut z),
                _ => c.skip(0),
            });
            s.sun_alt = a;
            s.sun_az = z;
        }
        if let Some(p) = find_key(body, b"moon") {
            let mut c = Cur { b: body, i: p };
            let (mut a, mut z, mut l) = (-90.0f64, 0.0f64, 0.0f64);
            let ok = members(&mut c, &mut |k, c| match k {
                b"alt" => num_into(c, &mut a),
                b"az" => num_into(c, &mut z),
                b"illuminated_fraction" => num_into(c, &mut l),
                _ => c.skip(0),
            });
            s.moon_alt = a;
            s.moon_az = z;
            s.moon_lit = l;
            s.moon_seen = ok;
        }
        s.ok = s.ns > 0;
    }
    crate::gic::critical(|| unsafe { *core::ptr::addr_of_mut!(LIVE) = *core::ptr::addr_of!(STAGE) });
    GEN.fetch_add(1, Ordering::Release);
}

// ================================================================ drawing (sky.rs's, on the panel)
fn get(cv: &Canvas, x: usize, y: usize) -> u32 {
    if x < cv.w && y < cv.h {
        unsafe { core::ptr::read_volatile(cv.fb.add(y * cv.stride + x)) }
    } else {
        0
    }
}

fn blend_i(cv: &Canvas, x: i64, y: i64, c: u32, a: f64) {
    if x < 0 || y < 0 || a < 0.01 {
        return;
    }
    cv.blend(x as usize, y as usize, c, (clamp(a, 0.0, 1.0) * 255.0) as u8);
}

/// A point of light: a soft core exp(-5 r^2), two rays on big points.
fn sprite(cv: &Canvas, x: f64, y: f64, s: f64, c: u32, alpha: f64, big: bool) {
    let half = fmax(s / 2.0, 0.5);
    let (x0, x1) = (floor(x - half) as i64, ceil(x + half) as i64);
    let (y0, y1) = (floor(y - half) as i64, ceil(y + half) as i64);
    let mut py = y0;
    while py <= y1 {
        let mut px = x0;
        while px <= x1 {
            let qx = (px as f64 + 0.5 - x) / half;
            let qy = (py as f64 + 0.5 - y) / half;
            if fabs(qx) <= 1.0 && fabs(qy) <= 1.0 {
                let r2 = qx * qx + qy * qy;
                let mut a = exp(-r2 * 5.0);
                if big {
                    a += 0.35 * exp(-fabs(qx) * 9.0 - fabs(qy) * 1.6) + 0.35 * exp(-fabs(qy) * 9.0 - fabs(qx) * 1.6);
                }
                blend_i(cv, px, py, c, clamp(a, 0.0, 1.0) * alpha);
            }
            px += 1;
        }
        py += 1;
    }
}

fn line(cv: &Canvas, a: (f64, f64), b: (f64, f64), c: u32, aa: f64, ab: f64) {
    let n = clamp(ceil(fmax(fabs(b.0 - a.0), fabs(b.1 - a.1))), 1.0, 4000.0) as i64;
    let mut i = 0;
    while i <= n {
        let t = i as f64 / n as f64;
        let al = clamp(aa + (ab - aa) * t, 0.0, 1.0);
        blend_i(cv, floor(a.0 + (b.0 - a.0) * t + 0.5) as i64, floor(a.1 + (b.1 - a.1) * t + 0.5) as i64, c, al);
        i += 1;
    }
}

/// Text centred on (x, y) with a dark halo (the page's labels).
fn label(cv: &Canvas, s: &str, x: f64, y: f64, c: u32) {
    let f = &font::SMALL;
    let tw = draw::text_w_font(s, f) as f64;
    let lh = f.line_h as f64;
    let (px, py) = (x - tw / 2.0, y - lh / 2.0);
    if px < 2.0 || py < 2.0 || px + tw + 2.0 >= cv.w as f64 || py + lh + 2.0 >= cv.h as f64 {
        return;
    }
    let (ix, iy) = (px as usize, py as usize);
    cv.text_font(s, ix - 1, iy, f, 0x0002_050C);
    cv.text_font(s, ix + 1, iy, f, 0x0002_050C);
    cv.text_font(s, ix, iy - 1, f, 0x0002_050C);
    cv.text_font(s, ix, iy + 1, f, 0x0002_050C);
    cv.text_font(s, ix, iy, f, c);
}

/// One triangle of the Milky Way's strip: alpha edge^2 x 0.13 x noise x
/// (1 - day), faded below the horizon (sky.rs's tri()).
fn tri(cv: &Canvas, v: [[f64; 4]; 3], day: f64) {
    let (w, h) = (cv.w as f64, cv.h as f64);
    let mut p = [(0.0f64, 0.0f64); 3];
    for i in 0..3 {
        match project([v[i][0], v[i][1], v[i][2]], w, h) {
            Some((x, y, _)) => p[i] = (x, y),
            None => return,
        }
    }
    let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
    if fabs(area) < 1e-6 {
        return;
    }
    let x0 = fmax(floor(fmin(p[0].0, fmin(p[1].0, p[2].0))), 0.0);
    let x1 = fmin(ceil(fmax(p[0].0, fmax(p[1].0, p[2].0))), w - 1.0);
    let y0 = fmax(floor(fmin(p[0].1, fmin(p[1].1, p[2].1))), 0.0);
    let y1 = fmin(ceil(fmax(p[0].1, fmax(p[1].1, p[2].1))), h - 1.0);
    // a triangle stretched toward the camera's edge would cost a screenful: skipped
    if x1 < x0 || y1 < y0 || (x1 - x0) * (y1 - y0) > w * h / 4.0 {
        return;
    }
    let bl = [below([v[0][0], v[0][1], v[0][2]]), below([v[1][0], v[1][1], v[1][2]]), below([v[2][0], v[2][1], v[2][2]])];
    let tint = pack([0.62, 0.72, 0.95]);
    let mut py = y0 as i64;
    while py <= y1 as i64 {
        let mut px = x0 as i64;
        while px <= x1 as i64 {
            let (fx, fy) = (px as f64 + 0.5, py as f64 + 0.5);
            let w0 = ((p[1].0 - fx) * (p[2].1 - fy) - (p[2].0 - fx) * (p[1].1 - fy)) / area;
            let w1 = ((p[2].0 - fx) * (p[0].1 - fy) - (p[0].0 - fx) * (p[2].1 - fy)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                let side = w0 * v[0][3] + w1 * v[1][3] + w2 * v[2][3];
                let vb = w0 * bl[0] + w1 * bl[1] + w2 * bl[2];
                let edge = 1.0 - fabs(side);
                let hn = fract(sin(fx * 0.05 * 127.1 + fy * 0.05 * 311.7) * 43758.5453);
                let a = edge * edge * 0.13 * (hn * 0.5 + 0.5) * (1.0 - day) * (1.0 - vb);
                if a >= 0.005 {
                    cv.blend(px as usize, py as usize, tint, (a * 255.0) as u8);
                }
            }
            px += 1;
        }
        py += 1;
    }
}

// ---------------------------------------------------------------- points, twinkle, shooting star
#[derive(Clone, Copy)]
struct Pt {
    x: f64,
    y: f64,
    s: f64,
    c: u32,
    a: f64,
    big: bool,
    ph: f64,
    slot: usize,
}

const NO_SLOT: usize = usize::MAX;
const P0: Pt = Pt { x: 0.0, y: 0.0, s: 0.0, c: 0, a: 0.0, big: false, ph: 0.0, slot: NO_SLOT };
const MAXP: usize = MAXS + 8;
static mut PTS: [Pt; MAXP] = [P0; MAXP];
static mut NP: usize = 0;
// the brightest points twinkle: the pixels under each are kept to redraw it
const TW: usize = 64;
const PS: usize = 20;
static mut PATCH: [u32; TW * PS * PS] = [0; TW * PS * PS];
static mut PBOX: [(usize, usize, usize, usize); TW] = [(0, 0, 0, 0); TW];
static mut NTW: usize = 0;
// the Milky Way's strip: point (x, y, z) and side (+1 / -1)
static mut STRIP: [[f64; 4]; 13 * 12 * 2] = [[0.0; 4]; 13 * 12 * 2];
// the shooting star: (active, start ms, x frac, y frac, angle, length css px)
static mut SHOOT: (bool, u64, f64, f64, f64, f64) = (false, 0, 0.0, 0.0, 0.0, 0.0);
static mut NEXT_SHOOT: u64 = 0;
static mut STREAK: [(u16, u16, u32); 768] = [(0, 0, 0); 768];
static mut NSTREAK: usize = 0;
static mut BUILT_GEN: u32 = u32::MAX;
static mut SKY_MODE: bool = false;

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}

fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

fn rndf() -> f64 {
    (rnd() & 0xFF_FFFF) as f64 / 16_777_216.0
}

fn star_color(n: &[u8], mag: f64) -> u32 {
    for &(k, c) in STAR_COLORS.iter() {
        if k.as_bytes() == n {
            return pack(c);
        }
    }
    pack(if mag < 1.5 { [0.92, 0.95, 1.0] } else { [0.85, 0.89, 0.98] })
}

fn add_pt(x: f64, y: f64, s: f64, c: u32, a: f64, ph: f64) {
    let n = rv(core::ptr::addr_of!(NP));
    if n < MAXP && a >= 0.01 {
        unsafe { (*core::ptr::addr_of_mut!(PTS))[n] = Pt { x, y, s, c, a, big: s >= 7.2, ph, slot: NO_SLOT } };
        wv(core::ptr::addr_of_mut!(NP), n + 1);
    }
}

/// The still sky (gradient, Milky Way, lines, labels) into the panel, then the
/// points; the brightest points' patches kept for their twinkle.
fn build(cv: &Canvas, now_ms: u64) {
    crate::gic::critical(|| unsafe { *core::ptr::addr_of_mut!(SNAP) = *core::ptr::addr_of!(LIVE) });
    let s = unsafe { &*core::ptr::addr_of!(SNAP) };
    let (w, h) = (cv.w as f64, cv.h as f64);
    let asp = w / h;
    let css = if cv.w < cv.h { 1.3 } else { 1.0 };
    let day = clamp((s.sun_alt + 10.0) / 16.0, 0.0, 1.0);
    let zen = mix3([0.004, 0.010, 0.028], [0.22, 0.45, 0.80], day);
    let hor = mix3([0.030, 0.060, 0.105], [0.55, 0.70, 0.88], day);
    // the sky: the view ray's height mixes horizon to zenith; below, the ground
    for py in 0..cv.h {
        let q = (1.0 - (py as f64 + 0.5) / h * 2.0) * T;
        let top = SP + CP * q;
        let base = 1.0 + q * q;
        for px in 0..cv.w {
            let a = ((px as f64 + 0.5) / w * 2.0 - 1.0) * T * asp;
            let ry = top / sqrt(a * a + base);
            let mut c = mix3(hor, zen, smooth(0.0, 0.7, clamp(ry, -0.25, 1.0)));
            if ry < 0.0 {
                c = mix3([0.010, 0.016, 0.022], c, exp(ry * 6.0));
            }
            cv.px(px, py, pack(c));
        }
    }
    let find = |n: &str| star_index(s, n.as_bytes()).map(|i| dir_of(s.alt[i] as f64, s.az[i] as f64));
    // the Milky Way: a band 0.14 wide through its anchors (closed Catmull-Rom), by night
    let mut an = [[0.0f64; 3]; 14];
    let mut na = 0usize;
    for &n in MW_ANCHORS.iter() {
        if let Some(d) = find(n) {
            an[na] = d;
            na += 1;
        }
    }
    if na >= 4 && day < 1.0 {
        let n = na - 1;
        let cat = |p0: V3, p1: V3, p2: V3, p3: V3, t: f64| -> V3 {
            let (t2, t3) = (t * t, t * t * t);
            let mut o = [0.0f64; 3];
            for k in 0..3 {
                o[k] = 0.5 * (2.0 * p1[k] + (p2[k] - p0[k]) * t + (2.0 * p0[k] - 5.0 * p1[k] + 4.0 * p2[k] - p3[k]) * t2 + (3.0 * p1[k] - p0[k] - 3.0 * p2[k] + p3[k]) * t3);
            }
            norm(o)
        };
        let strip = unsafe { &mut *core::ptr::addr_of_mut!(STRIP) };
        let mut ns = 0usize;
        for sgi in 0..n {
            let (p0, p1, p2, p3) = (an[(sgi + n - 1) % n], an[sgi], an[sgi + 1], an[(sgi + 2) % n]);
            for ti in 0..12 {
                let u = ti as f64 / 12.0;
                let c = cat(p0, p1, p2, p3, u);
                let c2 = cat(p0, p1, p2, p3, u + 0.02);
                let tn = norm([c2[0] - c[0], c2[1] - c[1], c2[2] - c[2]]);
                let sd = norm([tn[1] * c[2] - tn[2] * c[1], tn[2] * c[0] - tn[0] * c[2], tn[0] * c[1] - tn[1] * c[0]]);
                if ns + 2 <= strip.len() {
                    strip[ns] = [c[0] + sd[0] * 0.14, c[1] + sd[1] * 0.14, c[2] + sd[2] * 0.14, 1.0];
                    strip[ns + 1] = [c[0] - sd[0] * 0.14, c[1] - sd[1] * 0.14, c[2] - sd[2] * 0.14, -1.0];
                    ns += 2;
                }
            }
        }
        let mut i = 0;
        while i + 2 < ns {
            tri(cv, [strip[i], strip[i + 1], strip[i + 2]], day);
            i += 1;
        }
    }
    // the figures' lines
    let lc = pack([0.45, 0.62, 0.9]);
    for i in 0..s.nl {
        let (ia, ib) = (s.la[i] as usize, s.lb[i] as usize);
        let da = dir_of(s.alt[ia] as f64, s.az[ia] as f64);
        let db = dir_of(s.alt[ib] as f64, s.az[ib] as f64);
        if let (Some(pa), Some(pb)) = (project(da, w, h), project(db, w, h)) {
            line(cv, (pa.0, pa.1), (pb.0, pb.1), lc, 0.34 * (1.0 - below(da)), 0.34 * (1.0 - below(db)));
        }
    }
    // labels: N E S W on the horizon, the figures' names, the planets', the Moon's
    let cc = pack([120.0 / 255.0 * 0.9, 160.0 / 255.0 * 0.9, 210.0 / 255.0 * 0.9]);
    for &(t, az) in [("N", 0.0f64), ("E", 90.0), ("S", 180.0), ("W", 270.0)].iter() {
        if let Some((x, y, true)) = project(dir_of(1.2, az), w, h) {
            label(cv, t, x, y, cc);
        }
    }
    let ink = [0.008, 0.02, 0.047];
    let mut done: [[u8; 4]; 48] = [[0; 4]; 48];
    let mut nd = 0usize;
    for i in 0..s.nl {
        let code = s.con[s.la[i] as usize];
        if code[0] == 0 || done[..nd].iter().any(|d| *d == code) || nd >= done.len() {
            continue;
        }
        done[nd] = code;
        nd += 1;
        let mut v = [0.0f64; 3];
        for j in 0..s.ns {
            if s.con[j] == code {
                let d = dir_of(s.alt[j] as f64, s.az[j] as f64);
                v = [v[0] + d[0], v[1] + d[1], v[2] + d[2]];
            }
        }
        let d = norm(v);
        if d[1] < -0.06 {
            continue;
        }
        let cl = code.iter().position(|&b| b == 0).unwrap_or(4);
        let abbr = core::str::from_utf8(&code[..cl]).unwrap_or("");
        let full = CON_NAMES.iter().find(|(a, _)| *a == abbr).map(|(_, f)| *f).unwrap_or(abbr);
        if let Some((x, y, true)) = project(d, w, h) {
            label(cv, full, x, y, pack(mix3(ink, [150.0 / 255.0, 190.0 / 255.0, 240.0 / 255.0], 0.75)));
        }
    }
    for k in 0..5 {
        if s.pl_seen[k] && s.pl_alt[k] > 0.0 {
            if let Some((x, y, true)) = project(dir_of(s.pl_alt[k], s.pl_az[k]), w, h) {
                label(cv, PLANETS[k], x, y + 14.0 * css, pack(mix3(ink, [1.0, 225.0 / 255.0, 170.0 / 255.0], 0.85)));
            }
        }
    }
    if s.moon_seen && s.moon_alt > 0.0 {
        if let Some((x, y, true)) = project(dir_of(s.moon_alt, s.moon_az), w, h) {
            let pc = (clamp(s.moon_lit, 0.0, 1.0) * 100.0 + 0.5) as u32;
            let mut t = *b"Moon 100%";
            let n = if pc >= 100 {
                9
            } else if pc >= 10 {
                t[5] = b'0' + (pc / 10) as u8;
                t[6] = b'0' + (pc % 10) as u8;
                t[7] = b'%';
                8
            } else {
                t[5] = b'0' + pc as u8;
                t[6] = b'%';
                7
            };
            label(cv, core::str::from_utf8(&t[..n]).unwrap_or("Moon"), x, y + 18.0 * css, pack(mix3(ink, [230.0 / 255.0, 235.0 / 255.0, 245.0 / 255.0], 0.9)));
        }
    }
    // the points: stars by magnitude, then the planets, the Moon, the Sun
    wv(core::ptr::addr_of_mut!(NP), 0);
    let zoom = sqrt(1.22 / T);
    for i in 0..s.ns {
        let d = dir_of(s.alt[i] as f64, s.az[i] as f64);
        if let Some((x, y, true)) = project(d, w, h) {
            let mag = s.mag[i] as f64;
            let c = star_color(&s.name[i][..s.nlen[i] as usize], mag);
            add_pt(x, y, clamp(9.5 - mag * 1.75, 1.6, 11.0) * zoom, c, (1.0 - day * 0.93) * (1.0 - below(d)), fract(i as f64 * 0.7317));
        }
    }
    for k in 0..5 {
        if s.pl_seen[k] {
            let d = dir_of(s.pl_alt[k], s.pl_az[k]);
            if let Some((x, y, true)) = project(d, w, h) {
                add_pt(x, y, 8.0 * zoom, pack(PLANET_COLORS[k]), 1.0 - below(d), 0.5);
            }
        }
    }
    if s.moon_seen {
        let d = dir_of(s.moon_alt, s.moon_az);
        if let Some((x, y, true)) = project(d, w, h) {
            add_pt(x, y, 8.0 * zoom, 0x00FF_FFFF, 1.0 - below(d), 0.5);
        }
    }
    if s.sun_alt > 0.0 {
        let d = dir_of(s.sun_alt, s.sun_az);
        if let Some((x, y, true)) = project(d, w, h) {
            add_pt(x, y, 8.0 * zoom, 0x00FF_FFFF, 1.0, 0.5);
        }
    }
    // the brightest points' patches (largest first), then every point once
    let pts = unsafe { &mut *core::ptr::addr_of_mut!(PTS) };
    let np = rv(core::ptr::addr_of!(NP));
    let mut ntw = 0usize;
    while ntw < TW {
        let mut best = NO_SLOT;
        for i in 0..np {
            if pts[i].slot == NO_SLOT && pts[i].s + 4.0 <= PS as f64 && (best == NO_SLOT || pts[i].s * pts[i].a > pts[best].s * pts[best].a) {
                best = i;
            }
        }
        if best == NO_SLOT {
            break;
        }
        let half = fmax(pts[best].s / 2.0, 0.5);
        let bx = fmax(floor(pts[best].x - half) - 1.0, 0.0) as usize;
        let by = fmax(floor(pts[best].y - half) - 1.0, 0.0) as usize;
        let bw = (PS).min(cv.w.saturating_sub(bx));
        let bh = (PS).min(cv.h.saturating_sub(by));
        let patch = unsafe { &mut *core::ptr::addr_of_mut!(PATCH) };
        for yy in 0..bh {
            for xx in 0..bw {
                patch[ntw * PS * PS + yy * PS + xx] = get(cv, bx + xx, by + yy);
            }
        }
        unsafe { (*core::ptr::addr_of_mut!(PBOX))[ntw] = (bx, by, bw, bh) };
        pts[best].slot = ntw;
        ntw += 1;
    }
    wv(core::ptr::addr_of_mut!(NTW), ntw);
    let time = now_ms as f64 / 1000.0;
    for i in 0..np {
        let p = pts[i];
        let tw = if p.slot == NO_SLOT { 1.0 } else { 0.86 + 0.14 * sin(time * 2.6 + p.ph * 17.0) };
        sprite(cv, p.x, p.y, p.s * tw, p.c, p.a * tw, p.big);
    }
    wv(core::ptr::addr_of_mut!(NSTREAK), 0);
    wv(core::ptr::addr_of_mut!(SHOOT), (false, 0, 0.0, 0.0, 0.0, 0.0));
}

fn restore_streak(cv: &Canvas) {
    let n = rv(core::ptr::addr_of!(NSTREAK));
    let st = unsafe { &*core::ptr::addr_of!(STREAK) };
    let mut i = n;
    while i > 0 {
        i -= 1;
        let (x, y, c) = st[i];
        cv.px(x as usize, y as usize, c);
    }
    wv(core::ptr::addr_of_mut!(NSTREAK), 0);
}

fn streak_px(cv: &Canvas, x: f64, y: f64, a: u32) {
    let (xi, yi) = (floor(x + 0.5), floor(y + 0.5));
    if xi < 0.0 || yi < 0.0 || xi >= cv.w as f64 || yi >= cv.h as f64 || a == 0 {
        return;
    }
    let (xu, yu) = (xi as usize, yi as usize);
    let n = rv(core::ptr::addr_of!(NSTREAK));
    let st = unsafe { &mut *core::ptr::addr_of_mut!(STREAK) };
    if n >= st.len() {
        return;
    }
    st[n] = (xu as u16, yu as u16, get(cv, xu, yu));
    wv(core::ptr::addr_of_mut!(NSTREAK), n + 1);
    cv.blend(xu, yu, 0x00DC_EBFF, a.min(255) as u8);
}

/// One frame of the sky: the twinkling points redrawn over their kept
/// patches, and the shooting star (first after 9 s, then every 16 to 42 s).
fn sky_frame(cv: &Canvas, now_ms: u64) {
    restore_streak(cv);
    let time = now_ms as f64 / 1000.0;
    let pts = unsafe { &*core::ptr::addr_of!(PTS) };
    let np = rv(core::ptr::addr_of!(NP));
    let patch = unsafe { &*core::ptr::addr_of!(PATCH) };
    let pbox = unsafe { &*core::ptr::addr_of!(PBOX) };
    for i in 0..np {
        let p = pts[i];
        if p.slot == NO_SLOT {
            continue;
        }
        let (bx, by, bw, bh) = pbox[p.slot];
        for yy in 0..bh {
            for xx in 0..bw {
                cv.px(bx + xx, by + yy, patch[p.slot * PS * PS + yy * PS + xx]);
            }
        }
        let tw = 0.86 + 0.14 * sin(time * 2.6 + p.ph * 17.0);
        sprite(cv, p.x, p.y, p.s * tw, p.c, p.a * tw, p.big);
    }
    let (w, h) = (cv.w as f64, cv.h as f64);
    let css = if cv.w < cv.h { 1.3 } else { 1.0 };
    let mut sh = rv(core::ptr::addr_of!(SHOOT));
    if !sh.0 && now_ms >= rv(core::ptr::addr_of!(NEXT_SHOOT)) {
        sh = (true, now_ms, 0.10 + rndf() * 0.70, 0.08 + rndf() * 0.40, (-20.0 - rndf() * 40.0) * (PI / 180.0), 240.0 + rndf() * 260.0);
        wv(core::ptr::addr_of_mut!(NEXT_SHOOT), now_ms + 16_000 + (rndf() * 26_000.0) as u64);
    }
    if sh.0 {
        let p = now_ms.saturating_sub(sh.1) as f64 / 900.0;
        if p >= 1.0 {
            sh.0 = false;
        } else {
            let e = 1.0 - (1.0 - p) * (1.0 - p);
            let o = if p < 0.12 { p / 0.12 } else { 1.0 - (p - 0.12) / 0.88 };
            let (ca, sa) = (cos(sh.4), sin(sh.4));
            let (dx, dy) = (ca * sh.5 * css * e, sa * sh.5 * css * e);
            let half = 65.0 * css;
            let (cx, cy) = (sh.2 * w + half + dx, sh.3 * h + dy);
            let n = (2.0 * half) as i64;
            let mut i = 0;
            while i <= n {
                let t = i as f64 / n as f64;
                let along = -half + t * 2.0 * half;
                let (px, py) = (cx + along * ca, cy + along * sa);
                let a = (t * 0.95 * o * 255.0) as u32;
                streak_px(cv, px + sa * 0.8, py - ca * 0.8, a / 2);
                streak_px(cv, px, py, a);
                streak_px(cv, px - sa * 0.8, py + ca * 0.8, a / 2);
                i += 1;
            }
        }
        wv(core::ptr::addr_of_mut!(SHOOT), sh);
    }
}

/// The screensaver starts: the app's sky when it has answered, else the
/// stand-in field.
pub fn start(cv: &Canvas) {
    if cv.w < 4 || cv.h < 4 {
        return;
    }
    let now = crate::time::uptime_ms_raw();
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(SEED), (now as u32) | 1) };
    let g = GEN.load(Ordering::Acquire);
    let ok = crate::gic::critical(|| unsafe { (*core::ptr::addr_of!(LIVE)).ok });
    if ok {
        build(cv, now);
        wv(core::ptr::addr_of_mut!(BUILT_GEN), g);
        wv(core::ptr::addr_of_mut!(SKY_MODE), true);
        wv(core::ptr::addr_of_mut!(NEXT_SHOOT), now + 9_000);
    } else {
        wv(core::ptr::addr_of_mut!(SKY_MODE), false);
        plain_start(cv);
    }
}

/// One frame (about 15 a second). A new sky from the app (every two minutes)
/// is drawn afresh.
pub fn frame(cv: &Canvas, t_ms: u64) {
    if cv.w < 4 || cv.h < 4 {
        return;
    }
    let g = GEN.load(Ordering::Acquire);
    if g != rv(core::ptr::addr_of!(BUILT_GEN)) {
        let ok = crate::gic::critical(|| unsafe { (*core::ptr::addr_of!(LIVE)).ok });
        if ok {
            start(cv);
            return;
        }
        wv(core::ptr::addr_of_mut!(BUILT_GEN), g);
    }
    if rv(core::ptr::addr_of!(SKY_MODE)) {
        sky_frame(cv, t_ms);
    } else {
        plain_frame(cv, t_ms);
    }
}
