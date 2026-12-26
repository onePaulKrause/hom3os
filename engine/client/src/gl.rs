//! A page's 3D canvas (WebGL 2 and 1), drawn by the engine itself: no graphics processor is
//! asked. The page runtime (client/js/dom.js) records what the page's scripts call on the
//! canvas's context, one call a line; this module plays the lines: it keeps the context's
//! objects and state, compiles the shaders (glsl.rs, glslc.rs), works each draw's two shaders
//! through for the draw's uniforms (glslx.rs), runs the vertex program for the vertices, cuts
//! the primitives to what can be seen, and runs the fragment program for the pixels each
//! covers, 64 at a time.
//!
//! What is here: programs and uniforms (numbers, vectors, matrices, arrays, structs); vertex
//! arrays and buffers of every number type, indexed draws, instances; triangles, strips, fans,
//! points, lines; clipping; perspective-correct varyings; the depth buffer; blending in all its
//! factors and equations; scissor, colour mask, culling; textures from bytes (nearest and
//! linear, repeat, mirror and clamp); drawing into a texture. What is not is named once in the
//! engine's log (`engine: page 3d: ...`) when a page asks for it.

use crate::glslc::{base_of, Shader, Ty, B, TRUE};
use crate::glslx::{self, Out, Prog, Row, Textures, L};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const BYTE: u32 = 0x1400;
const UNSIGNED_BYTE: u32 = 0x1401;
const SHORT: u32 = 0x1402;
const UNSIGNED_SHORT: u32 = 0x1403;
const INT: u32 = 0x1404;
const UNSIGNED_INT: u32 = 0x1405;
const FLOAT: u32 = 0x1406;
const HALF_FLOAT: u32 = 0x140B;

const POINTS: u32 = 0;
const LINES: u32 = 1;
const LINE_LOOP: u32 = 2;
const LINE_STRIP: u32 = 3;
const TRIANGLES: u32 = 4;
const TRIANGLE_STRIP: u32 = 5;
const TRIANGLE_FAN: u32 = 6;

/// A vertex's place on the target is kept to this part of a pixel (as the browsers' own
/// software drawing keeps it).
const SUB: i64 = 16;
const MAX_SIDE: usize = 4096;
/// The most vertices one draw may have (a page's slip must not hold the engine).
const MAX_VERTS: usize = 4_000_000;

struct ShaderObj {
    vertex: bool,
    sh: Option<Arc<Shader>>,
}

#[derive(Clone, Debug)]
struct UniLeaf {
    stage: u8,
    base: u32,
    b: B,
    /// how many numbers one element holds, and how many elements follow from here
    n: u32,
    elems: u32,
}

struct Program {
    vs: Arc<Shader>,
    fs: Arc<Shader>,
    /// each stage's slots, the uniforms' numbers in theirs
    uvs: Vec<u32>,
    ufs: Vec<u32>,
    unis: HashMap<String, Vec<UniLeaf>>,
    /// the vertex shader's inputs: (location, first slot, numbers, whole numbers)
    attribs: Vec<(u32, u32, u32, bool)>,
    /// the fragment shader's given values, one entry per number: the vertex shader's slot
    /// that feeds it (u32::MAX: none does) and whether it is flat
    vary: Vec<(u32, bool)>,
    color: u32,
    /// the slots of each stage that are uniforms (what a draw's program depends on)
    key_vs: Vec<u32>,
    key_fs: Vec<u32>,
    cache_fs: Vec<(Vec<u32>, Arc<Prog>)>,
    cache_vs: Vec<(Vec<u32>, Arc<Prog>)>,
    gen: u32,
}

#[derive(Clone, Copy)]
struct Attr {
    on: bool,
    buf: u32,
    size: u32,
    ty: u32,
    norm: bool,
    stride: u32,
    offset: u32,
    int: bool,
    div: u32,
    cur: [f32; 4],
}

impl Attr {
    fn new() -> Attr {
        Attr { on: false, buf: 0, size: 4, ty: FLOAT, norm: false, stride: 0, offset: 0, int: false, div: 0, cur: [0.0, 0.0, 0.0, 1.0] }
    }
}

#[derive(Clone)]
struct Vao {
    attrs: Vec<Attr>,
    elem: u32,
}

impl Vao {
    fn new() -> Vao {
        Vao { attrs: vec![Attr::new(); 16], elem: 0 }
    }
}

/// A texture: its texels as 0xAARRGGBB, the first row given first.
pub struct Texture {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
    /// a texture given as floats keeps them (red, green, blue, alpha of each texel); empty
    /// for one given as bytes or drawn into
    fl: Vec<[f32; 4]>,
    linear_min: bool,
    linear_mag: bool,
    wrap_s: u32,
    wrap_t: u32,
    depth: Vec<f32>,
}

impl Texture {
    fn new() -> Texture {
        Texture { w: 0, h: 0, px: Vec::new(), fl: Vec::new(), linear_min: true, linear_mag: true, wrap_s: 0x2901, wrap_t: 0x2901, depth: Vec::new() }
    }
    #[inline]
    fn wrap(mode: u32, i: i64, n: i64) -> usize {
        match mode {
            0x812F => i.max(0).min(n - 1) as usize,
            0x8370 => {
                let p = i.rem_euclid(2 * n);
                (if p >= n { 2 * n - 1 - p } else { p }) as usize
            }
            _ => i.rem_euclid(n) as usize,
        }
    }
    #[inline]
    fn texel(&self, x: i64, y: i64, ch: usize) -> f32 {
        let xi = Texture::wrap(self.wrap_s, x, self.w as i64);
        let yi = Texture::wrap(self.wrap_t, y, self.h as i64);
        if let Some(t) = self.fl.get(yi * self.w + xi) {
            return t[ch.min(3)];
        }
        let p = self.px[yi * self.w + xi];
        (match ch {
            0 => (p >> 16) & 255,
            1 => (p >> 8) & 255,
            2 => p & 255,
            _ => p >> 24,
        }) as f32
            / 255.0
    }
}

struct TexSet<'a> {
    units: Vec<Option<&'a Texture>>,
}

impl<'a> Textures for TexSet<'a> {
    fn sample(&self, unit: u32, u: f32, v: f32, ch: usize) -> f32 {
        let t = match self.units.get(unit as usize).copied().flatten() {
            Some(t) if t.w > 0 && t.h > 0 => t,
            _ => return if ch == 3 { 1.0 } else { 0.0 },
        };
        if !(u.is_finite() && v.is_finite()) {
            return 0.0;
        }
        if t.linear_mag {
            let (fx, fy) = (u * t.w as f32 - 0.5, v * t.h as f32 - 0.5);
            let (x0, y0) = (fx.floor(), fy.floor());
            let (ax, ay) = (fx - x0, fy - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let top = t.texel(x0, y0, ch) * (1.0 - ax) + t.texel(x0 + 1, y0, ch) * ax;
            let bot = t.texel(x0, y0 + 1, ch) * (1.0 - ax) + t.texel(x0 + 1, y0 + 1, ch) * ax;
            top * (1.0 - ay) + bot * ay
        } else {
            t.texel((u * t.w as f32).floor() as i64, (v * t.h as f32).floor() as i64, ch)
        }
    }
    fn fetch(&self, unit: u32, x: i32, y: i32, ch: usize) -> f32 {
        match self.units.get(unit as usize).copied().flatten() {
            Some(t) if t.w > 0 && t.h > 0 && x >= 0 && y >= 0 && (x as usize) < t.w && (y as usize) < t.h => t.texel(x as i64, y as i64, ch),
            _ => 0.0,
        }
    }
    fn size(&self, unit: u32) -> (i32, i32) {
        match self.units.get(unit as usize).copied().flatten() {
            Some(t) => (t.w as i32, t.h as i32),
            None => (0, 0),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Fbo {
    color: u32,
    depth: u32,
    depth_rb: u32,
}

#[derive(Clone, Copy)]
struct Blend {
    on: bool,
    src_rgb: u32,
    dst_rgb: u32,
    src_a: u32,
    dst_a: u32,
    eq_rgb: u32,
    eq_a: u32,
    color: [f32; 4],
}

/// One vertex after its shader: where it is (clip space), how big as a point, and where its
/// values for the fragment shader start in the list of them.
#[derive(Clone, Copy)]
struct Vx {
    p: [f32; 4],
    size: f32,
    v: usize,
}

/// What a draw's pixels are worked out and written with.
#[derive(Clone, Copy)]
struct Paint<'a> {
    prog: &'a Prog,
    tex: &'a TexSet<'a>,
    /// each program input: (which, its register)
    w: usize,
    h: usize,
    /// the rows of the target this painter may write: [y0, y1)
    y0: usize,
    y1: usize,
    flip: bool,
    blend: Blend,
    mask: [bool; 4],
    depth_test: bool,
    depth_func: u32,
    depth_write: bool,
    scissor: (i32, i32, i32, i32),
    quads: bool,
    /// one row of the target is this many rows of the canvas the page thinks it draws on
    inv_scale: f32,
}

/// A primitive ready to be drawn: its corners after the vertex shader, where they are on the
/// target, and for a triangle which way it faces and the vertex its flat values come from.
enum Prim {
    Tri([Vx; 3], [[f32; 3]; 3], bool, usize),
    Point(Vx, [f32; 3], f32),
    Line([Vx; 2], [[f32; 3]; 2]),
}

/// The pixels gathered for one run of the fragment program.
struct Batch {
    n: usize,
    idx: [u32; L],
    fx: [f32; L],
    fy: [f32; L],
    cov: [bool; L],
}

pub struct Gl {
    pub w: usize,
    pub h: usize,
    pub alpha: bool,
    pub pma: bool,
    preserve: bool,
    color: Vec<u32>,
    depth: Vec<f32>,
    shown: bool,
    shaders: HashMap<u32, ShaderObj>,
    programs: HashMap<u32, Program>,
    buffers: HashMap<u32, Vec<u8>>,
    vaos: HashMap<u32, Vao>,
    vao: u32,
    textures: HashMap<u32, Texture>,
    units: Vec<u32>,
    unit: usize,
    fbos: HashMap<u32, Fbo>,
    fbo: u32,
    rbs: HashMap<u32, (usize, usize)>,
    rb: u32,
    locs: HashMap<u32, (u32, String, u32, Vec<UniLeaf>)>,
    program: u32,
    blend: Blend,
    caps: HashSet<u32>,
    clear_color: [f32; 4],
    clear_depth: f32,
    viewport: (i32, i32, i32, i32),
    scissor: (i32, i32, i32, i32),
    depth_mask: bool,
    depth_func: u32,
    depth_range: (f32, f32),
    color_mask: [bool; 4],
    cull: u32,
    front_ccw: bool,
    gens: u32,
    notes: Vec<String>,
    said: HashSet<String>,
    pub frames: u64,
    /// the time the last frame's draws took, and how many draws and pixels it had
    pub last_ms: f64,
    cur_ms: f64,
    pub draws: u32,
    cur_draws: u32,
    /// the canvas has a box on the screen (one that has none keeps its state, draws nothing)
    pub visible: bool,
    /// how many threads a big draw is shared between (this one and its helpers)
    pub threads: usize,
    /// the canvas is drawn at this many eighths of its size (8: all of it) and shown scaled
    /// up: a page whose frames take too long here is drawn smaller, so that it keeps moving
    eighths: usize,
    /// the size the canvas is drawn at
    bw: usize,
    bh: usize,
    auto: bool,
    avg_ms: f64,
    slow: u32,
    fast: u32,
    frame_drew: bool,
}

fn unhex(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let v = |c: u8| match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    };
    let mut i = 0;
    while i + 1 < b.len() {
        out.push(v(b[i]) << 4 | v(b[i + 1]));
        i += 2;
    }
    out
}

fn unpct(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let v = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (v(b[i + 1]), v(b[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn num(s: Option<&str>) -> f64 {
    s.and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0)
}

fn int(s: Option<&str>) -> i64 {
    match s {
        Some(v) => v.parse::<i64>().unwrap_or_else(|_| num(Some(v)) as i64),
        None => 0,
    }
}

/// Every uniform of a shader by the names a page may ask for it by: itself, its elements
/// (a[2]), its fields (light.pos), and those of those.
fn leaves(sh: &Shader, stage: u8, name: &str, ty: &Ty, base: u32, out: &mut HashMap<String, Vec<UniLeaf>>) {
    match ty {
        Ty::Array(e, n) => {
            let en = sh.scalars(e) as u32;
            if let Some(b) = base_of(e) {
                out.entry(name.to_string()).or_default().push(UniLeaf { stage, base, b, n: en, elems: *n as u32 });
                for i in 0..*n as u32 {
                    out.entry(format!("{}[{}]", name, i)).or_default().push(UniLeaf { stage, base: base + i * en, b, n: en, elems: *n as u32 - i });
                }
            } else {
                for i in 0..*n as u32 {
                    leaves(sh, stage, &format!("{}[{}]", name, i), e, base + i * en, out);
                }
            }
        }
        Ty::Struct(si) => {
            for (fname, fty, off) in sh.structs[*si].fields.iter() {
                leaves(sh, stage, &format!("{}.{}", name, fname), fty, base + *off as u32, out);
            }
        }
        _ => {
            if let Some(b) = base_of(ty) {
                out.entry(name.to_string()).or_default().push(UniLeaf { stage, base, b, n: sh.scalars(ty) as u32, elems: 1 });
            }
        }
    }
}

fn uniform_slots(sh: &Shader) -> Vec<u32> {
    let mut v = Vec::new();
    for u in sh.uniforms.iter() {
        for i in 0..sh.scalars(&u.ty) as u32 {
            v.push(u.base + i);
        }
    }
    v
}

#[inline]
/// A half-precision float (16 bits) as a float.
fn half_to_f32(h: u16) -> f32 {
    let (sign, exp, man) = ((h >> 15) as u32, ((h >> 10) & 31) as u32, (h & 1023) as u32);
    let bits = match exp {
        0 => {
            if man == 0 {
                sign << 31
            } else {
                // a number below the smallest ordinary one: its bits moved up until its top one is in place
                let shift = man.leading_zeros() - 21;
                (sign << 31) | ((113 - shift) << 23) | (((man << shift) & 1023) << 13)
            }
        }
        31 => (sign << 31) | 0x7F80_0000 | (man << 13),
        _ => (sign << 31) | ((exp + 112) << 23) | (man << 13),
    };
    f32::from_bits(bits)
}

fn to8(x: f32) -> u32 {
    let c = if x > 0.0 { if x < 1.0 { x } else { 1.0 } } else { 0.0 };
    (c * 255.0 + 0.5) as u32
}

#[inline]
fn pack(c: [f32; 4]) -> u32 {
    (to8(c[3]) << 24) | (to8(c[0]) << 16) | (to8(c[1]) << 8) | to8(c[2])
}

#[inline]
fn unpack(p: u32) -> [f32; 4] {
    const K: f32 = 1.0 / 255.0;
    [((p >> 16) & 255) as f32 * K, ((p >> 8) & 255) as f32 * K, (p & 255) as f32 * K, (p >> 24) as f32 * K]
}

#[inline]
fn factor(f: u32, s: &[f32; 4], d: &[f32; 4], c: &[f32; 4]) -> [f32; 4] {
    match f {
        0 => [0.0; 4],
        1 => [1.0; 4],
        0x300 => *s,
        0x301 => [1.0 - s[0], 1.0 - s[1], 1.0 - s[2], 1.0 - s[3]],
        0x302 => [s[3]; 4],
        0x303 => [1.0 - s[3]; 4],
        0x304 => [d[3]; 4],
        0x305 => [1.0 - d[3]; 4],
        0x306 => *d,
        0x307 => [1.0 - d[0], 1.0 - d[1], 1.0 - d[2], 1.0 - d[3]],
        0x308 => {
            let m = s[3].min(1.0 - d[3]);
            [m, m, m, 1.0]
        }
        0x8001 => *c,
        0x8002 => [1.0 - c[0], 1.0 - c[1], 1.0 - c[2], 1.0 - c[3]],
        0x8003 => [c[3]; 4],
        0x8004 => [1.0 - c[3]; 4],
        _ => [1.0; 4],
    }
}

#[inline]
fn blend_px(b: &Blend, s: [f32; 4], dst: u32) -> [f32; 4] {
    let s = [s[0].max(0.0).min(1.0), s[1].max(0.0).min(1.0), s[2].max(0.0).min(1.0), s[3].max(0.0).min(1.0)];
    let d = unpack(dst);
    let fs_rgb = factor(b.src_rgb, &s, &d, &b.color);
    let fd_rgb = factor(b.dst_rgb, &s, &d, &b.color);
    let fs_a = factor(b.src_a, &s, &d, &b.color)[3];
    let fd_a = factor(b.dst_a, &s, &d, &b.color)[3];
    let eq = |e: u32, s: f32, d: f32, fs: f32, fd: f32| match e {
        0x800A => s * fs - d * fd,
        0x800B => d * fd - s * fs,
        0x8007 => s.min(d),
        0x8008 => s.max(d),
        _ => s * fs + d * fd,
    };
    [eq(b.eq_rgb, s[0], d[0], fs_rgb[0], fd_rgb[0]), eq(b.eq_rgb, s[1], d[1], fs_rgb[1], fd_rgb[1]), eq(b.eq_rgb, s[2], d[2], fs_rgb[2], fd_rgb[2]), eq(b.eq_a, s[3], d[3], fs_a, fd_a)]
}

#[inline]
fn depth_pass(func: u32, z: f32, old: f32) -> bool {
    match func {
        0x200 => false,
        0x201 => z < old,
        0x202 => z == old,
        0x203 => z <= old,
        0x204 => z > old,
        0x205 => z != old,
        0x206 => z >= old,
        _ => true,
    }
}

impl<'a> Paint<'a> {
    /// The fragment program run for a batch's pixels, and what it leaves written.
    /// `fill` puts each input the program reads into its register for the batch.
    fn flush(&self, b: &mut Batch, regs: &mut [Row], color: &mut [u32], depth: &mut [f32], zs: &[f32; L], fill: &mut dyn FnMut(u32, &mut Row, &Batch)) {
        let n = b.n;
        if n == 0 {
            return;
        }
        // the places past the last pixel repeat it (the program runs all 64)
        for i in n..L {
            b.idx[i] = b.idx[n - 1];
            b.fx[i] = b.fx[n - 1];
            b.fy[i] = b.fy[n - 1];
            b.cov[i] = false;
        }
        if self.prog.inputs.iter().any(|i| i.0 >= 7) {
            let mut none = [0u32; L];
            fill(u32::MAX, &mut none, b);
        }
        for &(id, r) in self.prog.inputs.iter() {
            fill(id, &mut regs[r as usize], b);
        }
        glslx::run(self.prog, regs, self.tex);
        let get = |o: Out, i: usize| match o {
            Out::K(k) => k,
            Out::R(r) => regs[r as usize][i],
        };
        let outs = &self.prog.outs;
        let off = self.y0 * self.w;
        for i in 0..n {
            if !b.cov[i] || get(outs[4], i) != 0 {
                continue;
            }
            let at = b.idx[i] as usize - off;
            if self.depth_test {
                if !depth_pass(self.depth_func, zs[i], depth[at]) {
                    continue;
                }
                if self.depth_write {
                    depth[at] = zs[i];
                }
            }
            let s = [f32::from_bits(get(outs[0], i)), f32::from_bits(get(outs[1], i)), f32::from_bits(get(outs[2], i)), f32::from_bits(get(outs[3], i))];
            let c = if self.blend.on { blend_px(&self.blend, s, color[at]) } else { s };
            let mut p = pack(c);
            if self.mask != [true; 4] {
                let old = color[at];
                let keep = (if self.mask[0] { 0 } else { 0x00FF_0000 }) | (if self.mask[1] { 0 } else { 0x0000_FF00 }) | (if self.mask[2] { 0 } else { 0x0000_00FF }) | (if self.mask[3] { 0 } else { 0xFF00_0000u32 });
                p = (p & !keep) | (old & keep);
            }
            color[at] = p;
        }
        b.n = 0;
    }

    /// The rows and columns of the target a primitive may touch: its own box cut to the
    /// target, the scissor and this painter's rows. (x0, y0, x1, y1), the far sides not in it.
    fn clip_box(&self, minx: f32, miny: f32, maxx: f32, maxy: f32) -> Option<(i32, i32, i32, i32)> {
        if !(minx.is_finite() && miny.is_finite() && maxx.is_finite() && maxy.is_finite()) {
            return None;
        }
        let (sx, sy, sw, sh) = self.scissor;
        let x0 = (minx.floor() as i32).max(0).max(sx);
        let y0 = (miny.floor() as i32).max(self.y0 as i32).max(sy);
        let x1 = (maxx.ceil() as i32 + 1).min(self.w as i32).min(sx + sw);
        let y1 = (maxy.ceil() as i32 + 1).min(self.y1 as i32).min(sy + sh);
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some((x0, y0, x1, y1))
        }
    }

    /// One triangle: the pixels whose centres it covers (an edge shared by two triangles
    /// gives its pixels to one of them), the values across it right for its depth.
    fn triangle(&self, vs: [&Vx; 3], sc: &[[f32; 3]; 3], vary: &[u32], nvary: usize, uses: &[(u32, bool)], front: bool, flat_from: usize, regs: &mut [Row], color: &mut [u32], depth: &mut [f32]) {
        // whole numbers of a part of a pixel, so that neighbours agree on a shared edge
        let fx = |v: f32| (v as f64 * SUB as f64).round() as i64;
        let (i0, mut i1, mut i2) = (0usize, 1usize, 2usize);
        let (x, y) = ([fx(sc[0][0]), fx(sc[1][0]), fx(sc[2][0])], [fx(sc[0][1]), fx(sc[1][1]), fx(sc[2][1])]);
        let mut area = (x[1] - x[0]) * (y[2] - y[0]) - (y[1] - y[0]) * (x[2] - x[0]);
        if area == 0 {
            return;
        }
        if area < 0 {
            std::mem::swap(&mut i1, &mut i2);
            area = -area;
        }
        let ord = [i0, i1, i2];
        let (px, py) = ([x[ord[0]], x[ord[1]], x[ord[2]]], [y[ord[0]], y[ord[1]], y[ord[2]]]);
        let minx = px[0].min(px[1]).min(px[2]).div_euclid(SUB);
        let maxx = (px[0].max(px[1]).max(px[2]) + SUB - 1).div_euclid(SUB);
        let miny = py[0].min(py[1]).min(py[2]).div_euclid(SUB);
        let maxy = (py[0].max(py[1]).max(py[2]) + SUB - 1).div_euclid(SUB);
        let (bx0, by0, bx1, by1) = match self.clip_box(minx as f32 - 1.0, miny as f32 - 1.0, maxx as f32, maxy as f32) {
            Some(b) => b,
            None => return,
        };
        // places across the triangle are counted from its own corner on the whole target, not
        // from the corner of the rows in hand: the numbers are then the same however the rows
        // are shared out between threads
        let (ox, oy) = ((minx as i32 - 1).max(0).max(self.scissor.0), (miny as i32 - 1).max(0).max(self.scissor.1));
        // each edge's function at a pixel centre, its steps, and whether it keeps its own pixels
        let mut e_row = [0i64; 3];
        let mut dx = [0i64; 3];
        let mut dy = [0i64; 3];
        for i in 0..3 {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            let (ex, ey) = (px[k] - px[j], py[k] - py[j]);
            let (cx, cy) = (bx0 as i64 * SUB + SUB / 2, by0 as i64 * SUB + SUB / 2);
            // a pixel centre on an edge belongs to the triangle whose left edge it is, or whose
            // lower edge on the canvas (the canvas counts its rows upward: there it is the
            // first row's edge, as in Chromium's software drawing); in a texture drawn into,
            // the edge of its first row
            let own = ey < 0 || (ey == 0 && if self.flip { ex < 0 } else { ex > 0 });
            e_row[i] = ex * (cy - py[j]) - ey * (cx - px[j]) - if own { 0 } else { 1 };
            dx[i] = -ey * SUB;
            dy[i] = ex * SUB;
        }
        // across the triangle: the weights of its second and third corner as planes
        let inv = 1.0 / area as f64;
        let plane = |i: usize| {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            let (ex, ey) = ((px[k] - px[j]) as f64, (py[k] - py[j]) as f64);
            // weight at (ox + u + 0.5, oy + v + 0.5) = a u + b v + c
            let (cx, cy) = (ox as f64 * SUB as f64 + SUB as f64 * 0.5, oy as f64 * SUB as f64 + SUB as f64 * 0.5);
            ((-ey * SUB as f64 * inv) as f32, (ex * SUB as f64 * inv) as f32, ((ex * (cy - py[j] as f64) - ey * (cx - px[j] as f64)) * inv) as f32)
        };
        let (l1, l2) = (plane(1), plane(2));
        let v = [vs[ord[0]], vs[ord[1]], vs[ord[2]]];
        let z = [sc[ord[0]][2], sc[ord[1]][2], sc[ord[2]][2]];
        let iw = [1.0 / v[0].p[3], 1.0 / v[1].p[3], 1.0 / v[2].p[3]];
        let affine = (iw[0] - iw[1]).abs() <= iw[0].abs() * 1e-6 && (iw[0] - iw[2]).abs() <= iw[0].abs() * 1e-6;
        let flat_v = flat_from;
        let mut b = Batch { n: 0, idx: [0; L], fx: [0.0; L], fy: [0.0; L], cov: [true; L] };
        let mut zs = [0.0f32; L];
        let front_bits = if front { TRUE } else { 0 };
        let (w, h, flip, inv_scale) = (self.w, self.h, self.flip, self.inv_scale);
        // the corner weights for each pixel of the batch in hand, right for depth unless the
        // triangle is flat on: worked out when the first value across it is asked for
        let mut w1 = [0.0f32; L];
        let mut w2 = [0.0f32; L];
        let mut fill = |id: u32, row: &mut Row, b: &Batch| {
            if id == u32::MAX {
                for i in 0..L {
                    let (u, t) = (b.fx[i], b.fy[i]);
                    let (a1, a2) = (l1.0 * u + l1.1 * t + l1.2, l2.0 * u + l2.1 * t + l2.2);
                    if affine {
                        w1[i] = a1;
                        w2[i] = a2;
                    } else {
                        let (q0, q1, q2) = ((1.0 - a1 - a2) * iw[0], a1 * iw[1], a2 * iw[2]);
                        let den = 1.0 / (q0 + q1 + q2);
                        w1[i] = q1 * den;
                        w2[i] = q2 * den;
                    }
                }
                return;
            }
            match id {
                0 => {
                    for i in 0..L {
                        row[i] = ((ox as f32 + b.fx[i] + 0.5) * inv_scale).to_bits();
                    }
                }
                1 => {
                    for i in 0..L {
                        let yy = oy as f32 + b.fy[i] + 0.5;
                        row[i] = ((if flip { h as f32 - yy } else { yy }) * inv_scale).to_bits();
                    }
                }
                2 => {
                    for i in 0..L {
                        let (u, t) = (b.fx[i], b.fy[i]);
                        let (a1, a2) = (l1.0 * u + l1.1 * t + l1.2, l2.0 * u + l2.1 * t + l2.2);
                        row[i] = (z[0] + a1 * (z[1] - z[0]) + a2 * (z[2] - z[0])).to_bits();
                    }
                }
                3 => {
                    for i in 0..L {
                        let (u, t) = (b.fx[i], b.fy[i]);
                        let (a1, a2) = (l1.0 * u + l1.1 * t + l1.2, l2.0 * u + l2.1 * t + l2.2);
                        row[i] = (iw[0] + a1 * (iw[1] - iw[0]) + a2 * (iw[2] - iw[0])).to_bits();
                    }
                }
                4 | 5 => *row = [0; L],
                6 => *row = [front_bits; L],
                k => {
                    let k = (k - 7) as usize;
                    let (slot, flat) = uses.get(k).copied().unwrap_or((u32::MAX, false));
                    if slot == u32::MAX || k >= nvary {
                        *row = [0; L];
                    } else if flat {
                        *row = [vary[flat_v + k]; L];
                    } else {
                        let (c0, c1, c2) = (f32::from_bits(vary[v[0].v + k]), f32::from_bits(vary[v[1].v + k]), f32::from_bits(vary[v[2].v + k]));
                        let (d1, d2) = (c1 - c0, c2 - c0);
                        for i in 0..L {
                            row[i] = (c0 + w1[i] * d1 + w2[i] * d2).to_bits();
                        }
                    }
                }
            }
        };
        let zplane = |u: f32, t: f32| {
            let (a1, a2) = (l1.0 * u + l1.1 * t + l1.2, l2.0 * u + l2.1 * t + l2.2);
            z[0] + a1 * (z[1] - z[0]) + a2 * (z[2] - z[0])
        };
        if self.quads {
            // squares of 2 by 2 pixels, whole even when the triangle covers one of the four:
            // the slopes (dFdx, dFdy) are differences inside a square
            let (qx0, qy0) = (bx0 & !1, by0 & !1);
            let mut yy = qy0;
            while yy < by1 {
                let mut xx = qx0;
                while xx < bx1 {
                    let mut any = false;
                    let mut cov = [false; 4];
                    for (q, (qx, qy)) in [(0, 0), (1, 0), (0, 1), (1, 1)].iter().enumerate() {
                        let (cx, cy) = (xx + qx, yy + qy);
                        let (ux, uy) = ((cx - bx0) as i64, (cy - by0) as i64);
                        let inside = (0..3).all(|i| e_row[i] + dx[i] * ux + dy[i] * uy >= 0);
                        let ok = inside && cx >= bx0 && cx < bx1 && cy >= by0 && cy < by1;
                        cov[q] = ok;
                        any |= ok;
                    }
                    if any {
                        for (q, (qx, qy)) in [(0, 0), (1, 0), (0, 1), (1, 1)].iter().enumerate() {
                            let (cx, cy) = (xx + qx, yy + qy);
                            let n = b.n;
                            b.idx[n] = if cov[q] { (cy as usize * w + cx as usize) as u32 } else { (by0 as usize * w + bx0 as usize) as u32 };
                            b.fx[n] = (cx - ox) as f32;
                            b.fy[n] = (cy - oy) as f32;
                            b.cov[n] = cov[q];
                            zs[n] = zplane(b.fx[n], b.fy[n]);
                            b.n += 1;
                        }
                        if b.n == L {
                            self.flush(&mut b, regs, color, depth, &zs, &mut fill);
                        }
                    }
                    xx += 2;
                }
                yy += 2;
            }
            self.flush(&mut b, regs, color, depth, &zs, &mut fill);
            return;
        }
        let off = self.y0 * w;
        for yy in by0..by1 {
            let mut e = e_row;
            let mut inside_seen = false;
            for xx in bx0..bx1 {
                if e[0] >= 0 && e[1] >= 0 && e[2] >= 0 {
                    inside_seen = true;
                    let (u, t) = ((xx - ox) as f32, (yy - oy) as f32);
                    let at = yy as usize * w + xx as usize;
                    let zz = zplane(u, t);
                    // a pixel something nearer already holds needs no working out
                    if !self.depth_test || depth_pass(self.depth_func, zz, depth[at - off]) {
                        let n = b.n;
                        b.idx[n] = at as u32;
                        b.fx[n] = u;
                        b.fy[n] = t;
                        b.cov[n] = true;
                        zs[n] = zz;
                        b.n += 1;
                        if b.n == L {
                            self.flush(&mut b, regs, color, depth, &zs, &mut fill);
                        }
                    }
                } else if inside_seen {
                    break; // a triangle's pixels in a row are one run
                }
                e[0] += dx[0];
                e[1] += dx[1];
                e[2] += dx[2];
            }
            e_row[0] += dy[0];
            e_row[1] += dy[1];
            e_row[2] += dy[2];
        }
        self.flush(&mut b, regs, color, depth, &zs, &mut fill);
    }

    /// One point: a square of its size about its place; gl_PointCoord runs 0 to 1 across it,
    /// from its top.
    fn point(&self, v: &Vx, sc: &[f32; 3], size: f32, vary: &[u32], nvary: usize, uses: &[(u32, bool)], regs: &mut [Row], color: &mut [u32], depth: &mut [f32]) {
        let half = size * 0.5;
        let snap = |v: f32| ((v as f64 * SUB as f64).round() / SUB as f64) as f32;
        let (x0, y0) = (snap(sc[0] - half), snap(sc[1] - half));
        let size = snap(sc[0] + half) - x0;
        let (bx0, by0, bx1, by1) = match self.clip_box(x0, y0, x0 + size, y0 + size) {
            Some(b) => b,
            None => return,
        };
        let iw = 1.0 / v.p[3];
        let (h, flip, inv_scale, z) = (self.h, self.flip, self.inv_scale, sc[2]);
        let mut b = Batch { n: 0, idx: [0; L], fx: [0.0; L], fy: [0.0; L], cov: [true; L] };
        let zs = [z; L];
        let mut fill = |id: u32, row: &mut Row, b: &Batch| match id {
            0 => {
                for i in 0..L {
                    row[i] = ((b.fx[i] + 0.5) * inv_scale).to_bits();
                }
            }
            1 => {
                for i in 0..L {
                    let yy = b.fy[i] + 0.5;
                    row[i] = ((if flip { h as f32 - yy } else { yy }) * inv_scale).to_bits();
                }
            }
            2 => *row = [z.to_bits(); L],
            3 => *row = [iw.to_bits(); L],
            4 => {
                for i in 0..L {
                    row[i] = ((b.fx[i] + 0.5 - x0) / size).to_bits();
                }
            }
            5 => {
                for i in 0..L {
                    let t = (b.fy[i] + 0.5 - y0) / size;
                    row[i] = (if flip { t } else { 1.0 - t }).to_bits();
                }
            }
            6 => *row = [TRUE; L],
            k => {
                let k = (k - 7) as usize;
                let (slot, _) = uses.get(k).copied().unwrap_or((u32::MAX, false));
                *row = [if slot == u32::MAX || k >= nvary { 0 } else { vary[v.v + k] }; L];
            }
        };
        let off = self.y0 * self.w;
        for yy in by0..by1 {
            let cy = yy as f32 + 0.5;
            if (flip && (cy <= y0 || cy > y0 + size)) || (!flip && (cy < y0 || cy >= y0 + size)) {
                continue;
            }
            for xx in bx0..bx1 {
                let cx = xx as f32 + 0.5;
                if cx < x0 || cx >= x0 + size {
                    continue;
                }
                let at = yy as usize * self.w + xx as usize;
                if self.depth_test && !depth_pass(self.depth_func, z, depth[at - off]) {
                    continue;
                }
                let n = b.n;
                b.idx[n] = at as u32;
                b.fx[n] = xx as f32;
                b.fy[n] = yy as f32;
                b.n += 1;
                if b.n == L {
                    self.flush(&mut b, regs, color, depth, &zs, &mut fill);
                }
            }
        }
        self.flush(&mut b, regs, color, depth, &zs, &mut fill);
    }

    /// One line, a pixel wide: the pixels whose centres are inside the slanted box that runs
    /// from end to end along the line's longer direction and half a pixel to each side across
    /// it (as Chromium's software drawing draws a line).
    fn line(&self, vs: [&Vx; 2], sc: &[[f32; 3]; 2], vary: &[u32], nvary: usize, uses: &[(u32, bool)], regs: &mut [Row], color: &mut [u32], depth: &mut [f32]) {
        if !(sc[0][0].is_finite() && sc[0][1].is_finite() && sc[1][0].is_finite() && sc[1][1].is_finite()) {
            return;
        }
        let (dx, dy) = (sc[1][0] - sc[0][0], sc[1][1] - sc[0][1]);
        let (ox, oy) = if dx.abs() >= dy.abs() { (0.0f32, 0.5f32) } else { (0.5, 0.0) };
        let c = |e: usize, k: f32| [sc[e][0] + ox * k, sc[e][1] + oy * k, sc[e][2]];
        let quad = [(c(0, -1.0), vs[0]), (c(0, 1.0), vs[0]), (c(1, 1.0), vs[1]), (c(1, -1.0), vs[1])];
        for t in [[0usize, 1, 2], [0, 2, 3]] {
            self.triangle([quad[t[0]].1, quad[t[1]].1, quad[t[2]].1], &[quad[t[0]].0, quad[t[1]].0, quad[t[2]].0], vary, nvary, uses, true, vs[1].v, regs, color, depth);
        }
    }
}

/// A polygon cut by one side of what can be seen: dist gives how far inside each corner is.
fn clip_poly(poly: &[Vx], vary: &mut Vec<u32>, nvary: usize, dist: &dyn Fn(&[f32; 4]) -> f32) -> Vec<Vx> {
    let mut out = Vec::with_capacity(poly.len() + 2);
    for i in 0..poly.len() {
        let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
        let (da, db) = (dist(&a.p), dist(&b.p));
        if da >= 0.0 {
            out.push(*a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            let p = [a.p[0] + (b.p[0] - a.p[0]) * t, a.p[1] + (b.p[1] - a.p[1]) * t, a.p[2] + (b.p[2] - a.p[2]) * t, a.p[3] + (b.p[3] - a.p[3]) * t];
            let v = vary.len();
            for k in 0..nvary {
                let (x, y) = (f32::from_bits(vary[a.v + k]), f32::from_bits(vary[b.v + k]));
                vary.push((x + (y - x) * t).to_bits());
            }
            out.push(Vx { p, size: a.size, v });
        }
    }
    out
}

impl Gl {
    pub fn new() -> Gl {
        let mut vaos = HashMap::new();
        vaos.insert(0, Vao::new());
        Gl {
            w: 300,
            h: 150,
            alpha: true,
            pma: true,
            preserve: false,
            color: vec![0; 300 * 150],
            depth: vec![1.0; 300 * 150],
            shown: false,
            shaders: HashMap::new(),
            programs: HashMap::new(),
            buffers: HashMap::new(),
            vaos,
            vao: 0,
            textures: HashMap::new(),
            units: vec![0; 32],
            unit: 0,
            fbos: HashMap::new(),
            fbo: 0,
            rbs: HashMap::new(),
            rb: 0,
            locs: HashMap::new(),
            program: 0,
            blend: Blend { on: false, src_rgb: 1, dst_rgb: 0, src_a: 1, dst_a: 0, eq_rgb: 0x8006, eq_a: 0x8006, color: [0.0; 4] },
            caps: HashSet::new(),
            clear_color: [0.0; 4],
            clear_depth: 1.0,
            viewport: (0, 0, 300, 150),
            scissor: (0, 0, 300, 150),
            depth_mask: true,
            depth_func: 0x201,
            depth_range: (0.0, 1.0),
            color_mask: [true; 4],
            cull: 0x405,
            front_ccw: true,
            gens: 0,
            notes: Vec::new(),
            said: HashSet::new(),
            frames: 0,
            last_ms: 0.0,
            cur_ms: 0.0,
            draws: 0,
            cur_draws: 0,
            visible: true,
            threads: match std::env::var("HOM3_GL_THREADS").ok().and_then(|v| v.parse::<usize>().ok()) {
                Some(n) => n.max(1).min(16),
                None => std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(4),
            },
            eighths: match std::env::var("HOM3_GL_SCALE").ok().and_then(|v| v.parse::<f64>().ok()) {
                Some(f) => ((f * 8.0).round() as usize).max(1).min(8),
                None => 8,
            },
            bw: 300,
            bh: 150,
            auto: std::env::var("HOM3_GL_SCALE").is_err(),
            avg_ms: 0.0,
            slow: 0,
            fast: 0,
            frame_drew: false,
        }
    }

    /// Canvases are drawn at their own size whatever a frame costs (for checks of the picture).
    pub fn full_size(&mut self) {
        self.auto = false;
        self.eighths = 8;
    }

    /// A thing the page asked for that is said once in the engine's log.
    fn note(&mut self, s: String) {
        if self.said.len() < 200 && self.said.insert(s.clone()) {
            self.notes.push(s);
        }
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// The canvas's picture: rows from the top, each pixel 0xAARRGGBB, at the size it is
    /// drawn at (buf_size: the canvas's own size, or less where frames took too long).
    pub fn pixels(&self) -> &[u32] {
        &self.color
    }

    pub fn buf_size(&self) -> (usize, usize) {
        (self.bw, self.bh)
    }

    fn resize(&mut self, w: usize, h: usize) {
        let (w, h) = (w.max(1).min(MAX_SIDE), h.max(1).min(MAX_SIDE));
        self.w = w;
        self.h = h;
        self.alloc();
    }

    /// The canvas's buffers at the size it is drawn at now, empty.
    fn alloc(&mut self) {
        self.bw = ((self.w * self.eighths + 7) / 8).max(1);
        self.bh = ((self.h * self.eighths + 7) / 8).max(1);
        let bg = if self.alpha { 0 } else { 0xFF00_0000 };
        self.color = vec![bg; self.bw * self.bh];
        self.depth = vec![1.0; self.bw * self.bh];
        self.shown = false;
    }

    /// After a frame: whether the canvas should be drawn smaller (its frames take too long
    /// here) or can be drawn larger again.
    fn pace(&mut self) {
        if !self.auto || self.preserve || !self.frame_drew {
            return;
        }
        self.avg_ms = if self.avg_ms == 0.0 { self.last_ms } else { self.avg_ms * 0.7 + self.last_ms * 0.3 };
        const STEPS: [usize; 5] = [8, 6, 4, 3, 2];
        let at = STEPS.iter().position(|s| *s == self.eighths).unwrap_or(0);
        if self.avg_ms > 45.0 && at + 1 < STEPS.len() {
            self.slow += 1;
            self.fast = 0;
            if self.slow >= 5 {
                let was = self.avg_ms;
                self.eighths = STEPS[at + 1];
                self.avg_ms *= (STEPS[at + 1] * STEPS[at + 1]) as f64 / (STEPS[at] * STEPS[at]) as f64;
                self.slow = 0;
                self.alloc();
                self.note_now(format!("{}x{} drawn at {}/8 of its size from here, to keep it moving ({:.0} ms a frame before)", self.w, self.h, self.eighths, was));
            }
        } else if at > 0 && self.avg_ms * ((STEPS[at - 1] * STEPS[at - 1]) as f64 / (STEPS[at] * STEPS[at]) as f64) < 24.0 {
            self.fast += 1;
            self.slow = 0;
            if self.fast >= 90 {
                self.avg_ms *= (STEPS[at - 1] * STEPS[at - 1]) as f64 / (STEPS[at] * STEPS[at]) as f64;
                self.eighths = STEPS[at - 1];
                self.fast = 0;
                self.alloc();
                self.note_now(format!("{}x{} drawn at {}/8 of its size from here (its frames are quick again)", self.w, self.h, self.eighths));
            }
        } else {
            self.slow = 0;
            self.fast = 0;
        }
    }

    /// A line for the engine's log that may be said more than once.
    fn note_now(&mut self, s: String) {
        if self.notes.len() < 64 {
            self.notes.push(s);
        }
    }

    /// What the page drew before the last frame was shown is gone when it draws again
    /// (a browser hands the page a clean canvas each frame unless it asked to keep it).
    fn touch(&mut self) {
        if self.shown {
            self.shown = false;
            if !self.preserve && self.fbo == 0 {
                let bg = if self.alpha { 0 } else { 0xFF00_0000 };
                for p in self.color.iter_mut() {
                    *p = bg;
                }
                for d in self.depth.iter_mut() {
                    *d = 1.0;
                }
            }
        }
    }

    /// The size of what is drawn into now: the canvas, or the texture a framebuffer points at.
    fn target_size(&self) -> (usize, usize) {
        if self.fbo != 0 {
            if let Some(t) = self.fbos.get(&self.fbo).and_then(|f| self.textures.get(&f.color)) {
                return (t.w, t.h);
            }
            return (0, 0);
        }
        (self.bw, self.bh)
    }

    /// How much smaller than the page's own numbers the target in hand is drawn.
    fn scale(&self) -> f32 {
        if self.fbo == 0 { self.eighths as f32 / 8.0 } else { 1.0 }
    }

    /// Play a batch of the page's calls. True when the picture changed.
    pub fn exec(&mut self, cmds: &str) -> bool {
        let t0 = std::time::Instant::now();
        let mut drew = false;
        for line in cmds.split('\n') {
            let mut it = line.split(' ');
            let op = match it.next() {
                Some(o) if !o.is_empty() => o,
                _ => continue,
            };
            match op {
                "ctx" => {
                    let (w, h) = (int(it.next()) as usize, int(it.next()) as usize);
                    self.alpha = it.next() != Some("0");
                    let _depth = it.next();
                    let _stencil = it.next();
                    let _aa = it.next();
                    self.pma = it.next() != Some("0");
                    self.preserve = it.next() == Some("1");
                    self.resize(w, h);
                    self.viewport = (0, 0, self.w as i32, self.h as i32);
                    self.scissor = (0, 0, self.w as i32, self.h as i32);
                }
                "sz" => {
                    let (w, h) = (int(it.next()) as usize, int(it.next()) as usize);
                    if (w.max(1).min(MAX_SIDE), h.max(1).min(MAX_SIDE)) != (self.w, self.h) {
                        self.resize(w, h);
                        drew = true;
                    }
                }
                "ss" => {
                    let id = int(it.next()) as u32;
                    let vertex = it.next() == Some("v");
                    let src = unpct(it.next().unwrap_or(""));
                    let sh = match crate::glsl::parse(&src, vertex).and_then(|(tops, ver)| crate::glslc::check(&tops, ver, vertex)) {
                        Ok(s) => Some(Arc::new(s)),
                        Err(e) => {
                            self.note(format!("a {} shader was not understood: {}", if vertex { "vertex" } else { "fragment" }, e));
                            None
                        }
                    };
                    self.shaders.insert(id, ShaderObj { vertex, sh });
                }
                "lp" => {
                    let id = int(it.next()) as u32;
                    let (vs, fs) = (int(it.next()) as u32, int(it.next()) as u32);
                    let n = int(it.next()) as usize;
                    let mut binds: Vec<(String, u32)> = Vec::new();
                    for _ in 0..n.min(64) {
                        let name = unpct(it.next().unwrap_or(""));
                        binds.push((name, int(it.next()) as u32));
                    }
                    self.link(id, vs, fs, &binds);
                }
                "dp" => {
                    self.programs.remove(&(int(it.next()) as u32));
                }
                "ds" => {
                    self.shaders.remove(&(int(it.next()) as u32));
                }
                "db" => {
                    self.buffers.remove(&(int(it.next()) as u32));
                }
                "dt" => {
                    self.textures.remove(&(int(it.next()) as u32));
                }
                "dv" => {
                    self.vaos.remove(&(int(it.next()) as u32));
                }
                "df" => {
                    self.fbos.remove(&(int(it.next()) as u32));
                }
                "up" => self.program = int(it.next()) as u32,
                "ul" => {
                    let loc = int(it.next()) as u32;
                    let prog = int(it.next()) as u32;
                    let name = unpct(it.next().unwrap_or(""));
                    self.locs.insert(loc, (prog, name, u32::MAX, Vec::new()));
                }
                "u" | "um" => {
                    let loc = int(it.next()) as u32;
                    let kind = it.next().unwrap_or("f");
                    let n = int(it.next()) as usize;
                    let vals: Vec<f64> = it.map(|v| v.parse::<f64>().unwrap_or(0.0)).collect();
                    self.uniform(loc, op == "um", kind, n, &vals);
                }
                "bd" => {
                    let id = int(it.next()) as u32;
                    let _target = it.next();
                    let _usage = it.next();
                    self.buffers.insert(id, unhex(it.next().unwrap_or("")));
                }
                "bz" => {
                    let id = int(it.next()) as u32;
                    let _target = it.next();
                    let _usage = it.next();
                    let n = (int(it.next()).max(0) as usize).min(1 << 28);
                    self.buffers.insert(id, vec![0; n]);
                }
                "bs" => {
                    let id = int(it.next()) as u32;
                    let off = int(it.next()).max(0) as usize;
                    let data = unhex(it.next().unwrap_or(""));
                    if let Some(b) = self.buffers.get_mut(&id) {
                        if off + data.len() <= b.len() {
                            b[off..off + data.len()].copy_from_slice(&data);
                        }
                    }
                }
                "va" => {
                    self.vao = int(it.next()) as u32;
                    self.vaos.entry(self.vao).or_insert_with(Vao::new);
                }
                "ea" => {
                    let i = int(it.next()) as usize;
                    let on = it.next() == Some("1");
                    if let Some(a) = self.vaos.get_mut(&self.vao).and_then(|v| v.attrs.get_mut(i)) {
                        a.on = on;
                    }
                }
                "vp" => {
                    let i = int(it.next()) as usize;
                    let buf = int(it.next()) as u32;
                    let size = int(it.next()) as u32;
                    let ty = int(it.next()) as u32;
                    let norm = it.next() == Some("1");
                    let stride = int(it.next()) as u32;
                    let offset = int(it.next()) as u32;
                    let isint = it.next() == Some("1");
                    if let Some(a) = self.vaos.get_mut(&self.vao).and_then(|v| v.attrs.get_mut(i)) {
                        a.buf = buf;
                        a.size = size.max(1).min(4);
                        a.ty = ty;
                        a.norm = norm;
                        a.stride = stride;
                        a.offset = offset;
                        a.int = isint;
                    }
                }
                "vd" => {
                    let i = int(it.next()) as usize;
                    let d = int(it.next()) as u32;
                    if let Some(a) = self.vaos.get_mut(&self.vao).and_then(|v| v.attrs.get_mut(i)) {
                        a.div = d;
                    }
                }
                "v4" => {
                    let i = int(it.next()) as usize;
                    let c = [num(it.next()) as f32, num(it.next()) as f32, num(it.next()) as f32, num(it.next()) as f32];
                    if let Some(a) = self.vaos.get_mut(&self.vao).and_then(|v| v.attrs.get_mut(i)) {
                        a.cur = c;
                    }
                }
                "eb" => {
                    let b = int(it.next()) as u32;
                    if let Some(v) = self.vaos.get_mut(&self.vao) {
                        v.elem = b;
                    }
                }
                "en" => {
                    let cap = int(it.next()) as u32;
                    let on = it.next() == Some("1");
                    if on {
                        self.caps.insert(cap);
                    } else {
                        self.caps.remove(&cap);
                    }
                    if cap == 0xBE2 {
                        self.blend.on = on;
                    }
                    if on && matches!(cap, 0xB90 | 0x8037 | 0x809E | 0x80A0 | 0x8C89) {
                        let what = match cap {
                            0xB90 => "the stencil test",
                            0x8037 => "polygon offset",
                            0x8C89 => "rasterizer discard",
                            _ => "sample coverage",
                        };
                        self.note(format!("{} is not drawn with here: the page's draws go on without it", what));
                    }
                }
                "bf" => {
                    self.blend.src_rgb = int(it.next()) as u32;
                    self.blend.dst_rgb = int(it.next()) as u32;
                    self.blend.src_a = int(it.next()) as u32;
                    self.blend.dst_a = int(it.next()) as u32;
                }
                "be" => {
                    self.blend.eq_rgb = int(it.next()) as u32;
                    self.blend.eq_a = int(it.next()) as u32;
                }
                "bc" => self.blend.color = [num(it.next()) as f32, num(it.next()) as f32, num(it.next()) as f32, num(it.next()) as f32],
                "cc" => self.clear_color = [num(it.next()) as f32, num(it.next()) as f32, num(it.next()) as f32, num(it.next()) as f32],
                "cd" => self.clear_depth = (num(it.next()) as f32).max(0.0).min(1.0),
                "cl" if self.visible => {
                    let mask = int(it.next()) as u32;
                    self.touch();
                    self.clear(mask);
                    drew = true;
                }
                "vw" => self.viewport = (int(it.next()) as i32, int(it.next()) as i32, int(it.next()) as i32, int(it.next()) as i32),
                "sc" => self.scissor = (int(it.next()) as i32, int(it.next()) as i32, int(it.next()) as i32, int(it.next()) as i32),
                "dm" => self.depth_mask = it.next() == Some("1"),
                "dfn" => self.depth_func = int(it.next()) as u32,
                "dr" => self.depth_range = (num(it.next()) as f32, num(it.next()) as f32),
                "cm" => self.color_mask = [it.next() == Some("1"), it.next() == Some("1"), it.next() == Some("1"), it.next() == Some("1")],
                "cf" => self.cull = int(it.next()) as u32,
                "ff" => self.front_ccw = int(it.next()) as u32 != 0x900,
                "da" if self.visible => {
                    let mode = int(it.next()) as u32;
                    let first = int(it.next()).max(0) as usize;
                    let count = int(it.next()).max(0) as usize;
                    let inst = int(it.next()).max(1) as usize;
                    self.touch();
                    self.draw(mode, first, count, None, inst);
                    drew = true;
                }
                "de" if self.visible => {
                    let mode = int(it.next()) as u32;
                    let count = int(it.next()).max(0) as usize;
                    let ty = int(it.next()) as u32;
                    let offset = int(it.next()).max(0) as usize;
                    let inst = int(it.next()).max(1) as usize;
                    self.touch();
                    self.draw(mode, 0, count, Some((ty, offset)), inst);
                    drew = true;
                }
                "at" => self.unit = (int(it.next()).max(0) as usize).min(31),
                "bt" => {
                    let target = int(it.next()) as u32;
                    let id = int(it.next()) as u32;
                    if target == 0xDE1 {
                        self.units[self.unit] = id;
                        if id != 0 {
                            self.textures.entry(id).or_insert_with(Texture::new);
                        }
                    } else {
                        self.note("a texture that is not a flat picture (a cube, a stack, a volume) reads as empty here".to_string());
                    }
                }
                "ti" => {
                    let target = int(it.next()) as u32;
                    let level = int(it.next());
                    let _ifmt = it.next();
                    let (w, h) = (int(it.next()).max(0) as usize, int(it.next()).max(0) as usize);
                    let fmt = int(it.next()) as u32;
                    let ty = int(it.next()) as u32;
                    let data = it.next().unwrap_or("-");
                    if target == 0xDE1 && level == 0 {
                        let bytes = if data == "-" { Vec::new() } else { unhex(data) };
                        self.tex_image(w.min(MAX_SIDE), h.min(MAX_SIDE), fmt, ty, &bytes, None);
                    }
                }
                "ts" => {
                    let target = int(it.next()) as u32;
                    let level = int(it.next());
                    let (x, y) = (int(it.next()).max(0) as usize, int(it.next()).max(0) as usize);
                    let (w, h) = (int(it.next()).max(0) as usize, int(it.next()).max(0) as usize);
                    let fmt = int(it.next()) as u32;
                    let ty = int(it.next()) as u32;
                    let bytes = unhex(it.next().unwrap_or(""));
                    if target == 0xDE1 && level == 0 {
                        self.tex_image(w, h, fmt, ty, &bytes, Some((x, y)));
                    }
                }
                "tp" => {
                    let _target = it.next();
                    let pname = int(it.next()) as u32;
                    let v = int(it.next()) as u32;
                    let id = self.units[self.unit];
                    if let Some(t) = self.textures.get_mut(&id) {
                        match pname {
                            0x2800 => t.linear_mag = v != 0x2600,
                            0x2801 => t.linear_min = !matches!(v, 0x2600 | 0x2700 | 0x2702),
                            0x2802 => t.wrap_s = v,
                            0x2803 => t.wrap_t = v,
                            _ => {}
                        }
                    }
                }
                "fb" => {
                    self.fbo = int(it.next()) as u32;
                    if self.fbo != 0 {
                        self.fbos.entry(self.fbo).or_default();
                    }
                }
                "ft" => {
                    let attach = int(it.next()) as u32;
                    let _textarget = it.next();
                    let tex = int(it.next()) as u32;
                    if let Some(f) = self.fbos.get_mut(&self.fbo) {
                        match attach {
                            0x8CE0 => f.color = tex,
                            0x8D00 | 0x821A => f.depth = tex,
                            _ => {}
                        }
                    }
                    if attach > 0x8CE0 && attach < 0x8CF0 {
                        self.note("a framebuffer with more than one colour picture: only the first is drawn into".to_string());
                    }
                }
                "rb" => self.rb = int(it.next()) as u32,
                "rs" => {
                    let _ifmt = it.next();
                    let (w, h) = (int(it.next()).max(0) as usize, int(it.next()).max(0) as usize);
                    self.rbs.insert(self.rb, (w.min(MAX_SIDE), h.min(MAX_SIDE)));
                }
                "fr" => {
                    let attach = int(it.next()) as u32;
                    let rb = int(it.next()) as u32;
                    if let Some(f) = self.fbos.get_mut(&self.fbo) {
                        if matches!(attach, 0x8D00 | 0x821A) {
                            f.depth_rb = rb;
                        }
                    }
                }
                "pr" => {
                    self.shown = true;
                    self.frames += 1;
                    self.last_ms = self.cur_ms + t0.elapsed().as_secs_f64() * 1e3;
                    self.cur_ms = -t0.elapsed().as_secs_f64() * 1e3;
                    self.draws = self.cur_draws;
                    self.frame_drew = self.cur_draws > 0;
                    self.cur_draws = 0;
                    self.pace();
                }
                "x" => {
                    let name = unpct(it.next().unwrap_or(""));
                    self.note(format!("{} is not here: the call does nothing", name));
                }
                _ => {}
            }
        }
        self.cur_ms += t0.elapsed().as_secs_f64() * 1e3;
        drew
    }

    fn link(&mut self, id: u32, vs: u32, fs: u32, binds: &[(String, u32)]) {
        let (v, f) = match (self.shaders.get(&vs), self.shaders.get(&fs)) {
            (Some(ShaderObj { vertex: true, sh: Some(v) }), Some(ShaderObj { vertex: false, sh: Some(f) })) => (v.clone(), f.clone()),
            _ => {
                self.programs.remove(&id);
                self.note("a program whose shaders were not understood draws nothing".to_string());
                return;
            }
        };
        let mut unis = HashMap::new();
        for u in v.uniforms.iter() {
            leaves(&v, 0, &u.name, &u.ty, u.base, &mut unis);
        }
        for u in f.uniforms.iter() {
            leaves(&f, 1, &u.name, &u.ty, u.base, &mut unis);
        }
        // where each vertex input is fed from: the page runtime settled the locations
        let mut attribs = Vec::new();
        for a in v.inputs.iter() {
            let loc = binds.iter().find(|b| b.0 == a.name).map(|b| b.1).or(a.location.map(|l| l as u32)).unwrap_or(0);
            let whole = matches!(base_of(&a.ty), Some(B::Int) | Some(B::UInt));
            match &a.ty {
                Ty::M(c, r) => {
                    for col in 0..*c as u32 {
                        attribs.push((loc + col, a.base + col * *r as u32, *r as u32, false));
                    }
                }
                t => attribs.push((loc, a.base, v.scalars(t) as u32, whole)),
            }
        }
        // each number the fragment shader is given, and the vertex shader's slot that feeds it
        let mut vary = Vec::new();
        for i in f.inputs.iter() {
            let n = f.scalars(&i.ty) as u32;
            let src = v.outputs.iter().find(|o| o.name == i.name && v.scalars(&o.ty) as u32 == n);
            let flat = i.flat || src.map(|s| s.flat).unwrap_or(false) || matches!(base_of(&i.ty), Some(B::Int) | Some(B::UInt));
            for k in 0..n {
                vary.push((src.map(|s| s.base + k).unwrap_or(u32::MAX), flat));
            }
        }
        let color = match (f.outputs.iter().find(|o| o.location.unwrap_or(0) == 0), f.bi.frag_color) {
            (Some(o), _) => o.base,
            (None, Some(c)) => c,
            _ => f.dead,
        };
        self.gens += 1;
        let p = Program {
            uvs: vec![0; v.nslots as usize],
            ufs: vec![0; f.nslots as usize],
            unis,
            attribs,
            vary,
            color,
            key_vs: uniform_slots(&v),
            key_fs: uniform_slots(&f),
            cache_fs: Vec::new(),
            cache_vs: Vec::new(),
            gen: self.gens,
            vs: v,
            fs: f,
        };
        self.programs.insert(id, p);
    }

    fn uniform(&mut self, loc: u32, matrix: bool, kind: &str, n: usize, vals: &[f64]) {
        let (pid, gen_ok) = match self.locs.get(&loc) {
            Some((pid, _, gen, _)) => (*pid, self.programs.get(pid).map(|p| p.gen == *gen).unwrap_or(false)),
            None => return,
        };
        if !gen_ok {
            // the location's uniform, found in the program as it is linked now
            let found = match (self.programs.get(&pid), self.locs.get(&loc)) {
                (Some(p), Some(l)) => Some((p.gen, p.unis.get(&l.1).cloned().unwrap_or_default())),
                _ => None,
            };
            match (found, self.locs.get_mut(&loc)) {
                (Some((gen, leaves)), Some(l)) => {
                    l.2 = gen;
                    l.3 = leaves;
                }
                _ => return,
            }
        }
        let leaves = match self.locs.get(&loc) {
            Some(l) => l.3.clone(),
            None => return,
        };
        let p = match self.programs.get_mut(&pid) {
            Some(p) => p,
            None => return,
        };
        let n = n.max(1);
        for lf in leaves.iter() {
            let store = if lf.stage == 0 { &mut p.uvs } else { &mut p.ufs };
            let per = if matrix { n } else { n };
            let elems = (vals.len() / per).min(lf.elems as usize);
            for e in 0..elems {
                for c in 0..(lf.n as usize).min(per) {
                    // a matrix asked to be turned is read by rows
                    let src = if matrix && kind == "t" {
                        let dim = (per as f64).sqrt() as usize;
                        if dim * dim == per { (c % dim) * dim + c / dim } else { c }
                    } else {
                        c
                    };
                    let x = vals[e * per + src];
                    let bits = match lf.b {
                        B::Float => (x as f32).to_bits(),
                        B::Bool => if x != 0.0 { TRUE } else { 0 },
                        _ => (x as i64) as u32,
                    };
                    let s = lf.base as usize + e * lf.n as usize + c;
                    if s < store.len() {
                        store[s] = bits;
                    }
                }
            }
        }
    }

    fn tex_image(&mut self, w: usize, h: usize, fmt: u32, ty: u32, bytes: &[u8], sub: Option<(usize, usize)>) {
        let id = self.units[self.unit];
        let t = match self.textures.get_mut(&id) {
            Some(t) => t,
            None => return,
        };
        if sub.is_none() {
            t.w = w;
            t.h = h;
            t.px = vec![0; w * h];
            t.fl = Vec::new();
            t.depth = Vec::new();
        }
        if bytes.is_empty() {
            return;
        }
        let (ox, oy) = sub.unwrap_or((0, 0));
        // how many numbers a texel takes, how many bytes each, and how they read as red,
        // green, blue, alpha
        let float = ty == FLOAT;
        let half = matches!(ty, HALF_FLOAT | 0x8D61);
        let comps = match fmt {
            0x1908 | 0x8D99 => 4,
            0x1907 | 0x8D98 => 3,
            0x190A | 0x8227 | 0x8228 => 2,
            _ => 1,
        };
        let size = if float { 4 } else if half { 2 } else { 1 };
        let step = comps * size;
        if !matches!(ty, UNSIGNED_BYTE) && !float && !half {
            self.note("a texture's numbers are of a kind not read here (bytes and floats are): it stays empty".to_string());
            return;
        }
        let t = match self.textures.get_mut(&id) {
            Some(t) => t,
            None => return,
        };
        let get = |i: usize, c: usize| -> f32 {
            let at = i * step + c * size;
            if float {
                bytes.get(at..at + 4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0.0)
            } else if half {
                bytes.get(at..at + 2).map(|b| half_to_f32(u16::from_le_bytes([b[0], b[1]]))).unwrap_or(0.0)
            } else {
                bytes.get(at).copied().unwrap_or(0) as f32
            }
        };
        let as_floats = float || half;
        if as_floats && t.fl.len() != t.w * t.h {
            t.fl = vec![[0.0; 4]; t.w * t.h];
        }
        // (bytes: the whole numbers 0 to 255; floats: as they are)
        let one = if as_floats { 1.0 } else { 255.0 };
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let (r, g, b, a) = match fmt {
                    0x1908 | 0x8D99 => (get(i, 0), get(i, 1), get(i, 2), get(i, 3)),
                    0x1907 | 0x8D98 => (get(i, 0), get(i, 1), get(i, 2), one),
                    0x190A => (get(i, 0), get(i, 0), get(i, 0), get(i, 1)),
                    0x1909 => (get(i, 0), get(i, 0), get(i, 0), one),
                    0x1906 => (0.0, 0.0, 0.0, get(i, 0)),
                    0x8227 | 0x8228 => (get(i, 0), get(i, 1), 0.0, one),
                    _ => (get(i, 0), 0.0, 0.0, one),
                };
                let (tx, ty2) = (ox + x, oy + y);
                if tx < t.w && ty2 < t.h {
                    if as_floats {
                        t.fl[ty2 * t.w + tx] = [r, g, b, a];
                    } else if t.fl.is_empty() {
                        t.px[ty2 * t.w + tx] = ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
                    } else {
                        t.fl[ty2 * t.w + tx] = [r / 255.0, g / 255.0, b / 255.0, a / 255.0];
                    }
                }
            }
        }
    }

    fn clear(&mut self, mask: u32) {
        let (tw, th) = self.target_size();
        if tw == 0 || th == 0 {
            return;
        }
        // the part cleared: all of the target, or the scissor's box when it is on
        let (mut x0, mut y0, mut x1, mut y1) = (0usize, 0usize, tw, th);
        if self.caps.contains(&0xC11) {
            let k = self.scale();
            let (sx, sy, sw, sh) = self.scissor;
            let (sx, sy, sw, sh) = ((sx as f32 * k).floor() as i32, (sy as f32 * k).floor() as i32, (sw as f32 * k).ceil() as i32, (sh as f32 * k).ceil() as i32);
            x0 = sx.max(0) as usize;
            x1 = ((sx + sw).max(0) as usize).min(tw);
            let (a, b) = (sy.max(0) as usize, ((sy + sh).max(0) as usize).min(th));
            // the canvas counts its rows upward, its picture is kept from the top
            if self.fbo == 0 {
                y0 = th.saturating_sub(b);
                y1 = th.saturating_sub(a);
            } else {
                y0 = a;
                y1 = b;
            }
        }
        let mut cm = self.color_mask;
        if self.fbo == 0 && !self.alpha {
            cm[3] = false;
        }
        let mut c = self.clear_color;
        if self.fbo == 0 && !self.alpha {
            c[3] = 1.0;
        }
        let v = pack(c);
        let keep = (if cm[0] { 0 } else { 0x00FF_0000 }) | (if cm[1] { 0 } else { 0x0000_FF00 }) | (if cm[2] { 0 } else { 0x0000_00FF }) | (if cm[3] { 0 } else { 0xFF00_0000u32 });
        let (cd, dmask) = (self.clear_depth, self.depth_mask);
        let fbo = self.fbos.get(&self.fbo).copied();
        let (color, depth): (&mut Vec<u32>, Option<&mut Vec<f32>>) = match fbo {
            None => (&mut self.color, Some(&mut self.depth)),
            Some(f) => match self.textures.get_mut(&f.color) {
                Some(t) => {
                    if t.depth.len() != t.w * t.h {
                        t.depth = vec![1.0; t.w * t.h];
                    }
                    (&mut t.px, Some(&mut t.depth))
                }
                None => return,
            },
        };
        if mask & 0x4000 != 0 {
            for y in y0..y1 {
                for p in color[y * tw + x0..y * tw + x1].iter_mut() {
                    *p = (v & !keep) | (*p & keep);
                }
            }
        }
        if mask & 0x100 != 0 && dmask {
            if let Some(d) = depth {
                for y in y0..y1 {
                    for p in d[y * tw + x0..y * tw + x1].iter_mut() {
                        *p = cd;
                    }
                }
            }
        }
    }

    /// One number of a vertex's input, as the bits the shader reads.
    fn fetch(&self, a: &Attr, vertex: usize, comp: usize, whole: bool) -> u32 {
        let dflt = if comp == 3 { 1.0f32 } else { 0.0 };
        if !a.on {
            let v = a.cur[comp.min(3)];
            return if whole { v as i32 as u32 } else { v.to_bits() };
        }
        if comp >= a.size as usize {
            return if whole { dflt as i32 as u32 } else { dflt.to_bits() };
        }
        let buf = match self.buffers.get(&a.buf) {
            Some(b) => b,
            None => return 0,
        };
        let es = match a.ty {
            BYTE | UNSIGNED_BYTE => 1,
            SHORT | UNSIGNED_SHORT | HALF_FLOAT => 2,
            _ => 4,
        };
        let stride = if a.stride == 0 { es * a.size as usize } else { a.stride as usize };
        let at = a.offset as usize + vertex * stride + comp * es;
        let b = match buf.get(at..at + es) {
            Some(b) => b,
            None => return 0,
        };
        let (iv, max): (i64, f32) = match a.ty {
            BYTE => (b[0] as i8 as i64, 127.0),
            UNSIGNED_BYTE => (b[0] as i64, 255.0),
            SHORT => (i16::from_le_bytes([b[0], b[1]]) as i64, 32767.0),
            UNSIGNED_SHORT => (u16::from_le_bytes([b[0], b[1]]) as i64, 65535.0),
            INT => (i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64, 2147483647.0),
            UNSIGNED_INT => (u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64, 4294967295.0),
            HALF_FLOAT => {
                let v = half_to_f32(u16::from_le_bytes([b[0], b[1]]));
                return if whole { v as i32 as u32 } else { v.to_bits() };
            }
            _ => {
                let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                return if whole { v as i32 as u32 } else { v.to_bits() };
            }
        };
        if whole || a.int {
            if whole { iv as u32 } else { (iv as f32).to_bits() }
        } else if a.norm {
            ((iv as f32 / max).max(-1.0)).to_bits()
        } else {
            (iv as f32).to_bits()
        }
    }

    /// The fragment program for a draw's uniforms: worked through, or kept from a draw
    /// before with the same uniforms.
    fn frag_prog(&mut self, pid: u32) -> Option<Arc<Prog>> {
        let res = {
            let p = self.programs.get_mut(&pid)?;
            let key: Vec<u32> = p.key_fs.iter().map(|s| p.ufs[*s as usize]).collect();
            match p.cache_fs.iter().position(|c| c.0 == key) {
                Some(i) => {
                    if i > 0 {
                        let hit = p.cache_fs.remove(i);
                        p.cache_fs.insert(0, hit);
                    }
                    Ok((p.cache_fs[0].1.clone(), false))
                }
                None => {
                    let fs = p.fs.clone();
                    let mut inputs: Vec<(u32, u32, u32)> = Vec::new();
                    if let Some(s) = fs.bi.frag_coord {
                        inputs.push((s, 4, 0));
                    }
                    if let Some(s) = fs.bi.point_coord {
                        inputs.push((s, 2, 4));
                    }
                    if let Some(s) = fs.bi.front_facing {
                        inputs.push((s, 1, 6));
                    }
                    let mut at = 7u32;
                    for i in fs.inputs.iter() {
                        let n = fs.scalars(&i.ty) as u32;
                        inputs.push((i.base, n, at));
                        at += n;
                    }
                    let c = p.color;
                    let outs = [c, c + 1, c + 2, c + 3, fs.dead];
                    match glslx::specialise(&glslx::Spec { sh: &fs, uniforms: &p.ufs, inputs: &inputs, n_inputs: at, outputs: &outs }) {
                        Ok(prog) => {
                            let prog = Arc::new(prog);
                            p.cache_fs.insert(0, (key, prog.clone()));
                            p.cache_fs.truncate(24);
                            Ok((prog, true))
                        }
                        Err(e) => Err(e),
                    }
                }
            }
        };
        match res {
            Ok((prog, new)) => {
                if new {
                    for n in prog.notes.iter() {
                        self.note(format!("a fragment shader: {}", n));
                    }
                }
                Some(prog)
            }
            Err(e) => {
                self.note(format!("a fragment shader could not be run: {}", e));
                None
            }
        }
    }

    /// The vertex program for a draw's uniforms, asked for the position, the point size and
    /// the values the fragment program reads (their numbers in `used`).
    fn vert_prog(&mut self, pid: u32, used: &[u32]) -> Option<Arc<Prog>> {
        let res = {
            let p = self.programs.get_mut(&pid)?;
            let pos = p.vs.bi.position?;
            let mut key: Vec<u32> = p.key_vs.iter().map(|s| p.uvs[*s as usize]).collect();
            key.push(u32::MAX);
            key.extend(used.iter().copied());
            match p.cache_vs.iter().position(|c| c.0 == key) {
                Some(i) => {
                    if i > 0 {
                        let hit = p.cache_vs.remove(i);
                        p.cache_vs.insert(0, hit);
                    }
                    Ok(p.cache_vs[0].1.clone())
                }
                None => {
                    let vs = p.vs.clone();
                    let mut inputs: Vec<(u32, u32, u32)> = Vec::new();
                    if let Some(s) = vs.bi.vertex_id {
                        inputs.push((s, 1, 0));
                    }
                    if let Some(s) = vs.bi.instance_id {
                        inputs.push((s, 1, 1));
                    }
                    let mut at = 2u32;
                    for a in p.attribs.iter() {
                        inputs.push((a.1, a.2, at));
                        at += a.2;
                    }
                    let mut outs = vec![pos, pos + 1, pos + 2, pos + 3, vs.bi.point_size.unwrap_or(vs.dead)];
                    for k in used.iter() {
                        let slot = p.vary.get(*k as usize).map(|v| v.0).unwrap_or(u32::MAX);
                        outs.push(if slot == u32::MAX { vs.dead } else { slot });
                    }
                    match glslx::specialise(&glslx::Spec { sh: &vs, uniforms: &p.uvs, inputs: &inputs, n_inputs: at, outputs: &outs }) {
                        Ok(prog) => {
                            let prog = Arc::new(prog);
                            p.cache_vs.insert(0, (key, prog.clone()));
                            p.cache_vs.truncate(24);
                            Ok(prog)
                        }
                        Err(e) => Err(e),
                    }
                }
            }
        };
        match res {
            Ok(p) => Some(p),
            Err(e) => {
                self.note(format!("a vertex shader could not be run: {}", e));
                None
            }
        }
    }

    /// A draw: its vertices through the vertex shader, its primitives cut to what can be
    /// seen, their pixels through the fragment shader.
    fn draw(&mut self, mode: u32, first: usize, count: usize, elems: Option<(u32, usize)>, instances: usize) {
        self.cur_draws += 1;
        let (tw, th) = self.target_size();
        if count == 0 || tw == 0 || th == 0 || count > MAX_VERTS {
            return;
        }
        // every instance's vertices, one instance after another
        let instances = instances.max(1).min(MAX_VERTS / count);
        let pid = self.program;
        let fprog = match self.frag_prog(pid) {
            Some(p) => p,
            None => return,
        };
        // which of the fragment shader's given values its program reads: the vertex program
        // is asked for those alone
        let mut used: Vec<u32> = fprog.inputs.iter().filter(|i| i.0 >= 7).map(|i| i.0 - 7).collect();
        used.sort();
        let vprog = match self.vert_prog(pid, &used) {
            Some(p) => p,
            None => return,
        };
        let (attribs, uses, has_size) = {
            let p = &self.programs[&pid];
            (p.attribs.clone(), p.vary.clone(), p.vs.bi.point_size.is_some())
        };
        let nvary = uses.len();
        // the vertices this draw names, in its order
        let vao = match self.vaos.get(&self.vao) {
            Some(v) => v,
            None => return,
        };
        let index_of = |i: usize| -> usize {
            match elems {
                None => first + i,
                Some((ty, off)) => {
                    let buf = match self.buffers.get(&vao.elem) {
                        Some(b) => b,
                        None => return 0,
                    };
                    match ty {
                        UNSIGNED_BYTE => buf.get(off + i).copied().unwrap_or(0) as usize,
                        UNSIGNED_SHORT => buf.get(off + i * 2..off + i * 2 + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).unwrap_or(0),
                        _ => buf.get(off + i * 4..off + i * 4 + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).unwrap_or(0),
                    }
                }
            }
        };
        // the vertex program, 64 vertices at a time
        let total = count * instances;
        let mut vx: Vec<Vx> = Vec::with_capacity(total);
        let mut vary: Vec<u32> = vec![0; total * nvary];
        let vunits: Vec<Option<&Texture>> = self.units.iter().map(|id| self.textures.get(id)).collect();
        let vtex = TexSet { units: vunits };
        let mut regs = vprog.registers();
        let mut at = 0usize;
        // each input the program reads: which attribute number it is
        let mut feeds: Vec<(u32, Option<(Attr, usize, bool)>, u32)> = Vec::new();
        for &(id, r) in vprog.inputs.iter() {
            let mut src = None;
            if id >= 2 {
                let mut base = 2u32;
                for a in attribs.iter() {
                    if id < base + a.2 {
                        src = vao.attrs.get(a.0 as usize).map(|at| (*at, (id - base) as usize, a.3));
                        break;
                    }
                    base += a.2;
                }
            }
            feeds.push((id, src, r));
        }
        while at < total {
            let n = (total - at).min(L);
            for (id, src, r) in feeds.iter() {
                let mut row = [0u32; L];
                for i in 0..L {
                    let e = at + i.min(n - 1);
                    let (inst, vi) = (e / count, index_of(e % count));
                    row[i] = match (id, src) {
                        (0, _) => vi as u32,
                        (1, _) => inst as u32,
                        // (a value that steps once every so many instances)
                        (_, Some((a, comp, whole))) => self.fetch(a, if a.div > 0 { inst / a.div as usize } else { vi }, *comp, *whole),
                        _ => 0,
                    };
                }
                regs[*r as usize] = row;
            }
            glslx::run(&vprog, &mut regs, &vtex);
            let get = |o: Out, i: usize| match o {
                Out::K(k) => k,
                Out::R(r) => regs[r as usize][i],
            };
            for i in 0..n {
                let o = &vprog.outs;
                let pp = [f32::from_bits(get(o[0], i)), f32::from_bits(get(o[1], i)), f32::from_bits(get(o[2], i)), f32::from_bits(get(o[3], i))];
                let size = if has_size { f32::from_bits(get(o[4], i)) } else { 1.0 };
                let v = (at + i) * nvary;
                for (j, k) in used.iter().enumerate() {
                    vary[v + *k as usize] = get(o[5 + j], i);
                }
                vx.push(Vx { p: pp, size, v });
            }
            at += n;
        }
        // the target's pixels: the canvas's own, or a texture's (taken out of it while it is
        // drawn into: a shader that reads the texture it draws into reads nothing)
        let fbo = self.fbos.get(&self.fbo).copied();
        let mut own_color: Vec<u32>;
        let mut own_depth: Vec<f32>;
        let mut float_target = false;
        match fbo {
            None => {
                own_color = std::mem::take(&mut self.color);
                own_depth = std::mem::take(&mut self.depth);
            }
            Some(f) => {
                let t = match self.textures.get_mut(&f.color) {
                    Some(t) => t,
                    None => return,
                };
                if !t.fl.is_empty() {
                    // drawn into, a texture of floats is kept as bytes from here (0 to 1 in 256 steps)
                    let fl = std::mem::take(&mut t.fl);
                    t.px = fl.iter().map(|c| (to8(c[3]) << 24) | (to8(c[0]) << 16) | (to8(c[1]) << 8) | to8(c[2])).collect();
                    float_target = true;
                }
                own_color = std::mem::take(&mut t.px);
                own_depth = std::mem::take(&mut t.depth);
                if own_depth.len() != own_color.len() {
                    own_depth = vec![1.0; own_color.len()];
                }
            }
        }
        // what the pixels are written with
        let flip = fbo.is_none();
        let scale = self.scale();
        let (vpx, vpy, vpw, vph) = (self.viewport.0 as f32 * scale, self.viewport.1 as f32 * scale, self.viewport.2 as f32 * scale, self.viewport.3 as f32 * scale);
        let (dn, df) = self.depth_range;
        let scissor = if self.caps.contains(&0xC11) {
            let (sx, sy, sw, sh) = self.scissor;
            let (sx, sy, sw, sh) = ((sx as f32 * scale).floor() as i32, (sy as f32 * scale).floor() as i32, (sw as f32 * scale).ceil() as i32, (sh as f32 * scale).ceil() as i32);
            if flip { (sx, th as i32 - sy - sh, sw, sh) } else { (sx, sy, sw, sh) }
        } else {
            (0, 0, tw as i32, th as i32)
        };
        let depth_on = self.caps.contains(&0xB71);
        let cull_on = self.caps.contains(&0xB44);
        let (cull, front_ccw) = (self.cull, self.front_ccw);
        let units: Vec<Option<&Texture>> = self.units.iter().map(|id| self.textures.get(id)).collect();
        let texset = TexSet { units };
        let quads = fprog.ops.iter().any(|o| matches!(o.oc, glslx::Oc::Dfdx | glslx::Oc::Dfdy));
        let paint = Paint {
            prog: &fprog,
            tex: &texset,
            w: tw,
            h: th,
            y0: 0,
            y1: th,
            flip,
            blend: self.blend,
            // a canvas without alpha keeps every pixel's alpha at one
            mask: [self.color_mask[0], self.color_mask[1], self.color_mask[2], self.color_mask[3] && (self.alpha || !flip)],
            depth_test: depth_on,
            depth_func: self.depth_func,
            depth_write: depth_on && self.depth_mask,
            scissor,
            quads,
            inv_scale: 1.0 / scale,
        };
        let to_screen = |p: &[f32; 4]| -> [f32; 3] {
            let iw = 1.0 / p[3];
            let (nx, ny, nz) = (p[0] * iw, p[1] * iw, p[2] * iw);
            let x = vpx + (nx + 1.0) * 0.5 * vpw;
            let y = vpy + (ny + 1.0) * 0.5 * vph;
            [x, if flip { th as f32 - y } else { y }, dn + (nz * 0.5 + 0.5) * (df - dn)]
        };
        // the primitives, cut to what can be seen
        let mut prims: Vec<Prim> = Vec::new();
        let mut tris: Vec<[usize; 3]> = Vec::new();
        for inst in 0..instances {
            let o = inst * count;
            match mode {
                TRIANGLES => {
                    for i in 0..count / 3 {
                        tris.push([o + i * 3, o + i * 3 + 1, o + i * 3 + 2]);
                    }
                }
                TRIANGLE_STRIP => {
                    for i in 0..count.saturating_sub(2) {
                        // every second triangle of a strip turns the other way: its first two swap
                        tris.push(if i % 2 == 0 { [o + i, o + i + 1, o + i + 2] } else { [o + i + 1, o + i, o + i + 2] });
                    }
                }
                TRIANGLE_FAN => {
                    for i in 1..count.saturating_sub(1) {
                        tris.push([o, o + i, o + i + 1]);
                    }
                }
                _ => {}
            }
        }
        for t in tris.iter() {
            let tri = [vx[t[0]], vx[t[1]], vx[t[2]]];
            // all three in front and inside: drawn as it is; else cut where it leaves
            let inside = |v: &Vx| v.p[3] > 0.0 && v.p[0].abs() <= v.p[3] && v.p[1].abs() <= v.p[3] && v.p[2].abs() <= v.p[3];
            let mut poly: Vec<Vx> = tri.to_vec();
            if !tri.iter().all(inside) {
                let planes: [&dyn Fn(&[f32; 4]) -> f32; 7] = [&|p| p[3] - 1e-6, &|p| p[3] - p[2], &|p| p[3] + p[2], &|p| p[3] * 4.0 - p[0], &|p| p[3] * 4.0 + p[0], &|p| p[3] * 4.0 - p[1], &|p| p[3] * 4.0 + p[1]];
                for pl in planes.iter() {
                    if poly.len() < 3 {
                        break;
                    }
                    poly = clip_poly(&poly, &mut vary, nvary, *pl);
                }
                if poly.len() < 3 {
                    continue;
                }
            }
            let scs: Vec<[f32; 3]> = poly.iter().map(|v| to_screen(&v.p)).collect();
            // which way it faces: by the order of its corners on the canvas (rows upward)
            let mut area = 0.0f64;
            for i in 0..poly.len() {
                let (a, b) = (&scs[i], &scs[(i + 1) % poly.len()]);
                area += a[0] as f64 * b[1] as f64 - b[0] as f64 * a[1] as f64;
            }
            let ccw = if flip { area < 0.0 } else { area > 0.0 };
            let front = ccw == front_ccw;
            if cull_on && (cull == 0x408 || (cull == 0x405 && !front) || (cull == 0x404 && front)) {
                continue;
            }
            for i in 1..poly.len() - 1 {
                // (a triangle's last corner is the one a flat value is taken from)
                prims.push(Prim::Tri([poly[0], poly[i], poly[i + 1]], [scs[0], scs[i], scs[i + 1]], front, tri[2].v));
            }
        }
        match mode {
            POINTS => {
                for v in vx.iter() {
                    if !(v.p[3] > 0.0) || v.p[2].abs() > v.p[3] {
                        continue;
                    }
                    let size = if v.size.is_finite() { (v.size * scale).max(1.0).min(1023.0) } else { 1.0 };
                    prims.push(Prim::Point(*v, to_screen(&v.p), size));
                }
            }
            LINES | LINE_STRIP | LINE_LOOP => {
                let mut segs: Vec<(usize, usize)> = Vec::new();
                for inst in 0..instances {
                    let o = inst * count;
                    match mode {
                        LINES => {
                            for i in 0..count / 2 {
                                segs.push((o + i * 2, o + i * 2 + 1));
                            }
                        }
                        _ => {
                            for i in 0..count.saturating_sub(1) {
                                segs.push((o + i, o + i + 1));
                            }
                            if mode == LINE_LOOP && count > 2 {
                                segs.push((o + count - 1, o));
                            }
                        }
                    }
                }
                for (a, b) in segs {
                    let mut ends = [vx[a], vx[b]];
                    // cut to what is in front and inside
                    let mut ok = true;
                    let planes: [&dyn Fn(&[f32; 4]) -> f32; 7] = [&|p| p[3] - 1e-6, &|p| p[3] - p[2], &|p| p[3] + p[2], &|p| p[3] * 2.0 - p[0], &|p| p[3] * 2.0 + p[0], &|p| p[3] * 2.0 - p[1], &|p| p[3] * 2.0 + p[1]];
                    for pl in planes.iter() {
                        let (da, db) = (pl(&ends[0].p), pl(&ends[1].p));
                        if da < 0.0 && db < 0.0 {
                            ok = false;
                            break;
                        }
                        if da < 0.0 || db < 0.0 {
                            let t = da / (da - db);
                            let (pa, pb) = (ends[0], ends[1]);
                            let p = [pa.p[0] + (pb.p[0] - pa.p[0]) * t, pa.p[1] + (pb.p[1] - pa.p[1]) * t, pa.p[2] + (pb.p[2] - pa.p[2]) * t, pa.p[3] + (pb.p[3] - pa.p[3]) * t];
                            let v = vary.len();
                            for k in 0..nvary {
                                let (x, y) = (f32::from_bits(vary[pa.v + k]), f32::from_bits(vary[pb.v + k]));
                                vary.push((x + (y - x) * t).to_bits());
                            }
                            let cut = Vx { p, size: pa.size, v };
                            if da < 0.0 {
                                ends[0] = cut;
                            } else {
                                ends[1] = cut;
                            }
                        }
                    }
                    if ok {
                        prims.push(Prim::Line(ends, [to_screen(&ends[0].p), to_screen(&ends[1].p)]));
                    }
                }
            }
            _ => {}
        }
        // the rows the draw touches, and about how much work it is
        let (mut ya, mut yb, mut area) = (th as f32, 0.0f32, 0.0f64);
        for p in prims.iter() {
            let (x0, y0, x1, y1) = match p {
                Prim::Tri(_, sc, _, _) => (sc[0][0].min(sc[1][0]).min(sc[2][0]), sc[0][1].min(sc[1][1]).min(sc[2][1]), sc[0][0].max(sc[1][0]).max(sc[2][0]), sc[0][1].max(sc[1][1]).max(sc[2][1])),
                Prim::Point(_, sc, size) => (sc[0] - size, sc[1] - size, sc[0] + size, sc[1] + size),
                Prim::Line(_, sc) => (sc[0][0].min(sc[1][0]) - 1.0, sc[0][1].min(sc[1][1]) - 1.0, sc[0][0].max(sc[1][0]) + 1.0, sc[0][1].max(sc[1][1]) + 1.0),
            };
            if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
                continue;
            }
            let (cx0, cy0, cx1, cy1) = (x0.max(0.0), y0.max(0.0), x1.min(tw as f32), y1.min(th as f32));
            if cx1 > cx0 && cy1 > cy0 {
                ya = ya.min(cy0);
                yb = yb.max(cy1);
                area += ((cx1 - cx0) * (cy1 - cy0)) as f64 * if matches!(p, Prim::Tri(..)) { 0.5 } else { 1.0 };
            }
        }
        let (ya, yb) = ((ya.floor().max(0.0) as usize).min(th), ((yb.ceil() as usize) + 1).min(th));
        let work = area * (fprog.ops.len() + 6) as f64;
        // a big draw is shared between this thread and helpers, each with rows of its own
        let helpers = if work > 3.0e6 && yb > ya + 16 { self.threads.saturating_sub(1).min((yb - ya) / 8) } else { 0 };
        let one = |paint: Paint, color: &mut [u32], depth: &mut [f32]| {
            let mut regs = paint.prog.registers();
            for p in prims.iter() {
                match p {
                    Prim::Tri(v, sc, front, flat) => paint.triangle([&v[0], &v[1], &v[2]], sc, &vary, nvary, &uses, *front, *flat, &mut regs, color, depth),
                    Prim::Point(v, sc, size) => paint.point(v, sc, *size, &vary, nvary, &uses, &mut regs, color, depth),
                    Prim::Line(v, sc) => paint.line([&v[0], &v[1]], sc, &vary, nvary, &uses, &mut regs, color, depth),
                }
            }
        };
        if helpers == 0 {
            one(paint, &mut own_color[..], &mut own_depth[..]);
        } else {
            let n = helpers + 1;
            let rows = (yb - ya + n - 1) / n;
            // the rows cut into bands; each band's pixels are its worker's alone
            let mut bands: Vec<std::sync::Mutex<Option<(Paint, &mut [u32], &mut [f32])>>> = Vec::new();
            let (mut crest, mut drest) = (&mut own_color[ya * tw..yb * tw], &mut own_depth[ya * tw..yb * tw]);
            let mut y = ya;
            while y < yb {
                let take = rows.min(yb - y);
                let (c, c2) = crest.split_at_mut(take * tw);
                let (d, d2) = drest.split_at_mut(take * tw);
                crest = c2;
                drest = d2;
                let mut pb = paint;
                pb.y0 = y;
                pb.y1 = y + take;
                bands.push(std::sync::Mutex::new(Some((pb, c, d))));
                y += take;
            }
            let run_band = |slot: &std::sync::Mutex<Option<(Paint, &mut [u32], &mut [f32])>>| {
                let got = slot.lock().ok().and_then(|mut g| g.take());
                if let Some((pb, c, d)) = got {
                    one(pb, c, d);
                }
            };
            std::thread::scope(|sc| {
                for slot in bands.iter().skip(1) {
                    // (a helper that cannot be started: its band is done here, below)
                    let _ = std::thread::Builder::new().stack_size(512 * 1024).spawn_scoped(sc, move || run_band(slot));
                }
                run_band(&bands[0]);
            });
            for slot in bands.iter() {
                run_band(slot);
            }
        }
        match fbo {
            None => {
                self.color = own_color;
                self.depth = own_depth;
            }
            Some(f) => {
                if let Some(t) = self.textures.get_mut(&f.color) {
                    t.px = own_color;
                    t.depth = own_depth;
                }
            }
        }
        if float_target {
            self.note("a texture of floats is drawn into: kept as bytes from here (0 to 1 in 256 steps)".to_string());
        }
    }
}
