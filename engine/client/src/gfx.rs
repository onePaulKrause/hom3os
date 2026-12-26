//! Canvas, text and PNG for the native client.
//! Line-for-line port of model/nfe_model.py (Canvas, mix, chars, text_w,
//! ellipsize, wrap, png). Integer math only: tools/compare.py compares pixels.

use crate::font::Font;
use crate::text::Style;

use std::sync::atomic::{AtomicI32, Ordering};

/// The panel's size in px. 800 x 1280 until set: on the device from SCREEN_INFO, on the PC
/// from HOM3_PANEL ("WxH"). Everything that lays out or draws reads these, so the same
/// engine runs on any panel the kernel reports (the custom board's included).
static PANEL_W: AtomicI32 = AtomicI32::new(800);
static PANEL_H: AtomicI32 = AtomicI32::new(1280);

thread_local! {
    /// this thread's drawing surface while it differs from the panel (SizeSwap); (0, 0): the panel
    static SURFACE: std::cell::Cell<(i32, i32)> = const { std::cell::Cell::new((0, 0)) };
    /// this thread's drawing is for another screen at its own density (0: the panel's)
    static DENSITY: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// The drawing surface's size for a while (SizeSwap): a laid-out page of any height, the
/// monitor. set_panel's 240..4096 check is for the panel's own size from the caps file; a page
/// 197 px tall (or 6000) must get a surface that tall. Each thread has its own: a page laid out
/// on the layout thread never changes the size the panel's frame is drawn at.
pub fn set_surface(w: i32, h: i32) {
    SURFACE.with(|s| s.set((w.clamp(1, 16000), h.clamp(1, 16000))));
}

pub fn set_panel(w: i32, h: i32) -> bool {
    if (240..=4096).contains(&w) && (240..=4096).contains(&h) {
        PANEL_W.store(w, Ordering::Relaxed);
        PANEL_H.store(h, Ordering::Relaxed);
        true
    } else {
        false
    }
}

/// Pixels per inch of the panel, x10. The reference (and the value when the board's caps file
/// gives no size) is 1890: the Surenoo SDSO080A 8.0-inch 800 x 1280 every board run has used.
pub const REF_PPI10: i32 = 1890;
static PANEL_PPI10: AtomicI32 = AtomicI32::new(REF_PPI10);

/// Physical size from the board's caps file (/etc/hom3/caps.json "panel": {"mm": [w, h]}).
pub fn set_panel_mm(wmm: f64, hmm: f64) {
    if wmm > 20.0 && hmm > 20.0 && wmm < 1000.0 && hmm < 1000.0 {
        let dpx = ((scr_w() as f64).powi(2) + (scr_h() as f64).powi(2)).sqrt();
        let din = (wmm * wmm + hmm * hmm).sqrt() / 25.4;
        let ppi10 = (dpx / din * 10.0).round() as i32;
        if (500..=8000).contains(&ppi10) {
            PANEL_PPI10.store(ppi10, Ordering::Relaxed);
        }
    }
}

/// PC checks: the panel's density directly (pixels per inch x 10).
pub fn set_panel_ppi10(v: i32) {
    if (500..=8000).contains(&v) {
        PANEL_PPI10.store(v, Ordering::Relaxed);
    }
}

/// The engine's own sizes (bar, buttons, keyboard, fonts) scale with density, x100:
/// 100 on the reference 189-ppi panel (the look seen on every board run), 79 on a
/// 10.1-inch 800 x 1280 (149 ppi), 156 on a 5-inch 720 x 1280 (294 ppi).
/// The screen's density in tenths of a ppi (189 ppi -> 1890): the panel's, or, while a
/// `SizeSwap::to_at` lives on this thread, the other screen's (the monitor's).
pub fn ppi10() -> i32 {
    let d = DENSITY.with(|d| d.get());
    if d > 0 {
        d
    } else {
        PANEL_PPI10.load(Ordering::Relaxed)
    }
}

pub fn ui_scale() -> i32 {
    ((ppi10() * 100 + REF_PPI10 / 2) / REF_PPI10).max(50).min(300)
}

/// A size given for the reference 189-ppi panel, in this panel's pixels.
#[inline]
pub fn dp(v: i32) -> i32 {
    (v * ui_scale() + 50) / 100
}

/// "WxH;PPI" for the app's view module: media queries, grids and CSS scale follow the panel.
pub fn panel_header() -> String {
    // whole pixels per inch: the caps file's 107.64 x 172.22 mm gives 188.8, sent as 189
    let p = (ppi10() + 5) / 10;
    format!("{}x{};{}", scr_w(), scr_h(), p)
}

/// While alive, layout and drawing work at another size (the monitor's); the panel's size
/// comes back when it is dropped, also when a render panics.
pub struct SizeSwap(i32, i32, i32);

impl SizeSwap {
    pub fn to(w: i32, h: i32) -> SizeSwap {
        let back = SURFACE.with(|s| s.get());
        set_surface(w, h);
        SizeSwap(back.0, back.1, DENSITY.with(|d| d.get()))
    }

    /// Another size and that screen's own density (a monitor's: its scale is its own).
    pub fn to_at(w: i32, h: i32, ppi10: i32) -> SizeSwap {
        let swap = SizeSwap::to(w, h);
        if (500..=8000).contains(&ppi10) {
            DENSITY.with(|d| d.set(ppi10));
        }
        swap
    }
}

impl Drop for SizeSwap {
    fn drop(&mut self) {
        let back = (self.0, self.1);
        SURFACE.with(|s| s.set(back));
        let d = self.2;
        DENSITY.with(|c| c.set(d));
    }
}

#[inline]
pub fn scr_w() -> i32 {
    let s = SURFACE.with(|s| s.get());
    if s.0 > 0 {
        s.0
    } else {
        PANEL_W.load(Ordering::Relaxed)
    }
}

#[inline]
pub fn scr_h() -> i32 {
    let s = SURFACE.with(|s| s.get());
    if s.1 > 0 {
        s.1
    } else {
        PANEL_H.load(Ordering::Relaxed)
    }
}

/// Skia's 8 by 8 ordered dither (THIRD_PARTY_NOTICES.md), as a browser dithers every gradient:
/// what goes onto a pixel's colour (0..255) at x, y before it is rounded, under half a step
/// either way. Model: dither.
pub fn dither(x: i32, y: i32) -> f64 {
    let xx = x as u32;
    let yy = (y as u32) ^ xx;
    let m = ((yy & 1) << 5) | ((xx & 1) << 4) | ((yy & 2) << 2) | ((xx & 2) << 1) | ((yy & 4) >> 1) | ((xx & 4) >> 2);
    (m as f64 * 2.0 - 63.0) / 128.0
}

/// Blend colour b over a with weight t (0..255).
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let r = (((b >> 16) & 0xFF) * t + ((a >> 16) & 0xFF) * (255 - t)) / 255;
    let g = (((b >> 8) & 0xFF) * t + ((a >> 8) & 0xFF) * (255 - t)) / 255;
    let bl = ((b & 0xFF) * t + (a & 0xFF) * (255 - t)) / 255;
    (r << 16) | (g << 8) | bl
}

/// A wallpaper already at the panel's size (XRGB), cover-fitted and centred.
pub struct Wall {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
}

impl std::fmt::Debug for Wall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Wall({}x{})", self.w, self.h)
    }
}

/// How much of the page's own background lies over the wallpaper, of 255 (text stays readable).
pub const WALL_VEIL: u32 = 150;

/// Cover-fit an image (RGBA) to pw x ph: crop the middle to the panel's shape, then average
/// the source pixels under each panel pixel (box filter; nearest when enlarging). Alpha is
/// laid over black. Model: nfe_model.wall_from.
pub fn wall_from(rgba: &[u8], iw: usize, ih: usize, pw: i32, ph: i32) -> Option<Wall> {
    if iw == 0 || ih == 0 || pw <= 0 || ph <= 0 || rgba.len() < iw * ih * 4 {
        return None;
    }
    let (pw_u, ph_u) = (pw as usize, ph as usize);
    // the crop: the largest middle part of the image with the panel's proportions
    let (cw, ch) = if iw * ph_u > ih * pw_u { (ih * pw_u / ph_u, ih) } else { (iw, iw * ph_u / pw_u) };
    let (cw, ch) = (cw.max(1).min(iw), ch.max(1).min(ih));
    let (x0, y0) = ((iw - cw) / 2, (ih - ch) / 2);
    let mut px = vec![0u32; pw_u * ph_u];
    for ty in 0..ph_u {
        let sy0 = y0 + ty * ch / ph_u;
        let sy1 = (y0 + (ty + 1) * ch / ph_u).max(sy0 + 1).min(ih);
        for tx in 0..pw_u {
            let sx0 = x0 + tx * cw / pw_u;
            let sx1 = (x0 + (tx + 1) * cw / pw_u).max(sx0 + 1).min(iw);
            let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let o = (sy * iw + sx) * 4;
                    let a = rgba[o + 3] as u64;
                    r += rgba[o] as u64 * a / 255;
                    g += rgba[o + 1] as u64 * a / 255;
                    b += rgba[o + 2] as u64 * a / 255;
                    n += 1;
                }
            }
            let (r, g, b) = ((r + n / 2) / n, (g + n / 2) / n, (b + n / 2) / n);
            px[ty * pw_u + tx] = ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
        }
    }
    Some(Wall { w: pw, h: ph, px })
}

#[derive(Clone)]
/// A gradient ready to paint over a box: linear (its direction's sine and cosine, its line's
/// length) or radial (its centre and radii), in px from the box's top left; repeating or not;
/// its stops (where along it, 0 to 1, and the colour premultiplied: 0..255 and alpha 0..1).
pub struct GradPaint {
    pub radial: bool,
    pub sin: f64,
    pub cos: f64,
    pub len: f64,
    pub cx: f64,
    pub cy: f64,
    pub rx: f64,
    pub ry: f64,
    pub repeating: bool,
    pub stops: Vec<(f64, [f64; 4])>,
}

impl GradPaint {
    /// The colour (premultiplied) at a place along the gradient.
    pub fn at(&self, t: f64) -> [f64; 4] {
        let n = self.stops.len();
        let mut t = t;
        if self.repeating {
            let (a, b) = (self.stops[0].0, self.stops[n - 1].0);
            if b - a > 0.000001 {
                t = a + (t - a).rem_euclid(b - a);
            }
        }
        if t <= self.stops[0].0 {
            return self.stops[0].1;
        }
        if t >= self.stops[n - 1].0 {
            return self.stops[n - 1].1;
        }
        for i in 0..n - 1 {
            let (p0, c0) = self.stops[i];
            let (p1, c1) = self.stops[i + 1];
            if t < p1 {
                if p1 <= p0 {
                    return c1;
                }
                let f = (t - p0) / (p1 - p0);
                return [c0[0] + (c1[0] - c0[0]) * f, c0[1] + (c1[1] - c0[1]) * f, c0[2] + (c1[2] - c0[2]) * f, c0[3] + (c1[3] - c0[3]) * f];
            }
        }
        self.stops[n - 1].1
    }
}

pub struct Canvas {
    pub px: Vec<u32>,
    clip: (i32, i32, i32, i32),
}

impl Canvas {
    pub fn new(bg: u32) -> Canvas {
        Canvas { px: vec![bg; (scr_w() * scr_h()) as usize], clip: (0, 0, scr_w(), scr_h()) }
    }

    /// A canvas that starts as the wallpaper under a veil of the page's background.
    pub fn with_wall(bg: u32, wall: &Wall) -> Canvas {
        let mut cv = Canvas::new(bg);
        if wall.w != scr_w() || wall.h != scr_h() || wall.px.len() != cv.px.len() {
            return cv;
        }
        let v = WALL_VEIL;
        let (br, bgc, bb) = ((bg >> 16) & 255, (bg >> 8) & 255, bg & 255);
        for (o, w) in cv.px.iter_mut().zip(wall.px.iter()) {
            let (r, g, b) = ((w >> 16) & 255, (w >> 8) & 255, w & 255);
            let m = |c: u32, k: u32| (c * (255 - v) + k * v + 127) / 255;
            *o = (m(r, br) << 16) | (m(g, bgc) << 8) | m(b, bb);
        }
        cv
    }

    pub fn get_clip(&self) -> (i32, i32, i32, i32) {
        self.clip
    }

    pub fn restore_clip(&mut self, c: (i32, i32, i32, i32)) {
        self.clip = c;
    }

    /// Narrow the clip to columns [x0, x1) (a row's cell: nothing it draws spills into the next).
    pub fn clip_x(&mut self, x0: i32, x1: i32) {
        self.clip.0 = self.clip.0.max(x0);
        self.clip.2 = self.clip.2.min(x1);
    }

    pub fn set_clip(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        self.clip = (x0.max(0), y0.max(0), x1.min(scr_w()), y1.min(scr_h()));
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let (cx0, cy0, cx1, cy1) = self.clip;
        let x0 = x.max(cx0);
        let y0 = y.max(cy0);
        let x1 = (x + w).min(cx1);
        let y1 = (y + h).min(cy1);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for yy in y0..y1 {
            let row = (yy * scr_w()) as usize;
            for xx in x0..x1 {
                self.px[row + xx as usize] = c;
            }
        }
    }

    pub fn blend(&mut self, x: i32, y: i32, c: u32, a: u32) {
        let (cx0, cy0, cx1, cy1) = self.clip;
        if a == 0 || x < cx0 || y < cy0 || x >= cx1 || y >= cy1 {
            return;
        }
        let i = (y * scr_w() + x) as usize;
        if a >= 255 {
            self.px[i] = c;
        } else {
            self.px[i] = mix(self.px[i], c, a);
        }
    }

    /// A premultiplied colour pixel (colour emoji) over the canvas.
    pub fn blend_pm(&mut self, x: i32, y: i32, r: u32, g: u32, b: u32, a: u32) {
        let (cx0, cy0, cx1, cy1) = self.clip;
        if a == 0 || x < cx0 || y < cy0 || x >= cx1 || y >= cy1 {
            return;
        }
        let i = (y * scr_w() + x) as usize;
        if a >= 255 {
            self.px[i] = (r << 16) | (g << 8) | b;
            return;
        }
        let d = self.px[i];
        let k = 255 - a;
        let nr = (r + ((d >> 16) & 0xFF) * k / 255).min(255);
        let ng = (g + ((d >> 8) & 0xFF) * k / 255).min(255);
        let nb = (b + (d & 0xFF) * k / 255).min(255);
        self.px[i] = (nr << 16) | (ng << 8) | nb;
    }

    /// A see-through fill: the colour mixed into what is already there (a of 255).
    pub fn fill_a(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32, a: u32) {
        if a == 0 {
            return;
        }
        if a >= 255 {
            self.fill(x, y, w, h, c);
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.clip;
        let (x0, y0, x1, y1) = (x.max(cx0), y.max(cy0), (x + w).min(cx1), (y + h).min(cy1));
        let sw = scr_w();
        let mut yy = y0;
        while yy < y1 {
            let mut xx = x0;
            while xx < x1 {
                let i = (yy * sw + xx) as usize;
                self.px[i] = mix(self.px[i], c, a);
                xx += 1;
            }
            yy += 1;
        }
    }

    pub fn round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2);
        if r <= 0 {
            self.fill(x, y, w, h, c);
            return;
        }
        self.fill(x, y + r, w, h - 2 * r, c);
        self.fill(x + r, y, w - 2 * r, r, c);
        self.fill(x + r, y + h - r, w - 2 * r, r, c);
        let rr = (8 * r) * (8 * r);
        for py in 0..r {
            for px in 0..r {
                let mut n: i32 = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let dx = 8 * r - (8 * px + 2 * sx + 1);
                        let dy = 8 * r - (8 * py + 2 * sy + 1);
                        if dx * dx + dy * dy <= rr {
                            n += 1;
                        }
                    }
                }
                if n == 0 {
                    continue;
                }
                let a = (n * 255 / 16) as u32;
                self.blend(x + px, y + py, c, a);
                self.blend(x + w - 1 - px, y + py, c, a);
                self.blend(x + px, y + h - 1 - py, c, a);
                self.blend(x + w - 1 - px, y + h - 1 - py, c, a);
            }
        }
    }

    /// A see-through rounded box: its colour mixed into what is there (a of 255), its corners
    /// antialiased as round_rect's. Model: Canvas.round_rect_a.
    pub fn round_rect_a(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: u32, a: u32) {
        if w <= 0 || h <= 0 || a == 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2).max(0);
        if r <= 0 {
            self.fill_a(x, y, w, h, c, a);
            return;
        }
        self.fill_a(x, y + r, w, h - 2 * r, c, a);
        self.fill_a(x + r, y, w - 2 * r, r, c, a);
        self.fill_a(x + r, y + h - r, w - 2 * r, r, c, a);
        let rr = (8 * r) * (8 * r);
        for py in 0..r {
            for px in 0..r {
                let mut n: u32 = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let dx = 8 * r - (8 * px + 2 * sx + 1);
                        let dy = 8 * r - (8 * py + 2 * sy + 1);
                        if dx * dx + dy * dy <= rr {
                            n += 1;
                        }
                    }
                }
                if n == 0 {
                    continue;
                }
                let aa = a * n / 16;
                self.blend(x + px, y + py, c, aa);
                self.blend(x + w - 1 - px, y + py, c, aa);
                self.blend(x + px, y + h - 1 - py, c, aa);
                self.blend(x + w - 1 - px, y + h - 1 - py, c, aa);
            }
        }
    }

    /// A see-through frame: the ring between a rounded box (x, y, w, h, r) and the rounded box
    /// inside it (inner: x, y, w, h, r), its colour mixed into what is there (a of 255), both
    /// edges antialiased as round_rect's corners are. Model: Canvas.ring_a.
    #[allow(clippy::too_many_arguments)]
    pub fn ring_a(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, inner: (i32, i32, i32, i32, i32), c: u32, a: u32) {
        if w <= 0 || h <= 0 || a == 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2).max(0);
        let (ix, iy, iw, ih, ir) = inner;
        let hole = iw > 0 && ih > 0;
        let ir = if hole { ir.min(iw / 2).min(ih / 2).max(0) } else { 0 };
        let (cx0, cy0, cx1, cy1) = self.clip;
        for py in y.max(cy0)..(y + h).min(cy1) {
            // the rows the hole fills edge to edge (past its corners): only what is beside it
            let through = hole && py >= iy + ir && py < iy + ih - ir;
            let mut px = x.max(cx0);
            let x1 = (x + w).min(cx1);
            while px < x1 {
                if through && px >= ix && px < ix + iw {
                    px = ix + iw;
                    continue;
                }
                let n = rr_cov(x, y, w, h, r, px, py).saturating_sub(if hole { rr_cov(ix, iy, iw, ih, ir, px, py) } else { 0 });
                if n > 0 {
                    self.blend(px, py, c, a * n / 16);
                }
                px += 1;
            }
        }
    }

    /// A box's shadow (box-shadow): the shape x, y, w, h rounded by r in colour c, a of 255 at
    /// its fullest; its edge faded smoothly from `blur` px inside it to blur px outside (half at
    /// the edge), each pixel by how far its centre is from the edge, as a browser's blur fades
    /// it. `under` is the box itself (x, y, w, h, r), put back over its shadow afterwards: its
    /// inside (all but its corners) is not drawn. Model: Canvas.shadow.
    pub fn shadow(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: u32, a: u32, blur: i32, under: (i32, i32, i32, i32, i32)) {
        if a == 0 || w <= 0 || h <= 0 {
            return;
        }
        if blur <= 0 {
            self.round_rect_a(x, y, w, h, r, c, a);
            return;
        }
        let a = a.min(255) as f64;
        let r = r.min(w / 2).min(h / 2).max(0) as f64;
        let (hx, hy) = (w as f64 / 2.0, h as f64 / 2.0);
        let (mx, my) = (x as f64 + hx, y as f64 + hy);
        let b = blur as f64;
        let (ux, uy, uw, uh, ur) = under;
        let ur = ur.min(uw / 2).min(uh / 2).max(0);
        let (cx0, cy0, cx1, cy1) = self.clip;
        let (x0, y0, x1, y1) = ((x - blur).max(cx0), (y - blur).max(cy0), (x + w + blur).min(cx1), (y + h + blur).min(cy1));
        let sw = scr_w();
        for yy in y0..y1 {
            let dy = ((yy as f64 + 0.5) - my).abs() - (hy - r);
            // the part of this row inside the box, put back afterwards: not drawn
            let (s0, s1) = if yy >= uy && yy < uy + uh {
                if yy < uy + ur || yy >= uy + uh - ur {
                    (ux + ur, ux + uw - ur)
                } else {
                    (ux, ux + uw)
                }
            } else {
                (x1, x1)
            };
            for xx in (x0..x1.min(s0)).chain(x0.max(s1)..x1) {
                let dx = ((xx as f64 + 0.5) - mx).abs() - (hx - r);
                // how far the pixel's centre is outside the shape's edge (less than 0 inside it)
                let out = if dx > 0.0 && dy > 0.0 { (dx * dx + dy * dy).sqrt() } else { dx.max(dy).max(0.0) };
                let d = out + dx.max(dy).min(0.0) - r;
                let t = ((d + b) / (2.0 * b)).clamp(0.0, 1.0);
                let al = (a * (1.0 - t * t * (3.0 - 2.0 * t)) + 0.5) as u32;
                if al == 0 {
                    continue;
                }
                let i = (yy * sw + xx) as usize;
                self.px[i] = mix(self.px[i], c, al);
            }
        }
    }

    /// A box's inner shadow (box-shadow inset): over its padding box (x, y, w, h rounded by r),
    /// colour c (a of 255) everywhere but a hole (hx, hy, hw, hh rounded by hr: the padding box
    /// moved by the shadow's offset and shrunk by its spread), the hole's edge faded smoothly
    /// over `blur` px each side as `shadow` fades its edge. Model: Canvas.inset_shadow.
    pub fn inset_shadow(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, hole: (i32, i32, i32, i32, i32), c: u32, a: u32, blur: i32) {
        if a == 0 || w <= 0 || h <= 0 {
            return;
        }
        let a = a.min(255) as f64;
        let r = r.min(w / 2).min(h / 2).max(0) as f64;
        let (bhx, bhy) = (w as f64 / 2.0, h as f64 / 2.0);
        let (bmx, bmy) = (x as f64 + bhx, y as f64 + bhy);
        let (hx, hy, hw, hh, hr) = hole;
        let open = hw > 0 && hh > 0;
        let hr = hr.min(hw / 2).min(hh / 2).max(0);
        let (ohx, ohy) = (hw as f64 / 2.0, hh as f64 / 2.0);
        let (omx, omy) = (hx as f64 + ohx, hy as f64 + ohy);
        let hrf = hr as f64;
        let b = blur.max(0) as f64;
        // the hole's middle, deeper in than the fade reaches: nothing to draw there
        let m = blur.max(1);
        let (cx0, cy0, cx1, cy1) = self.clip;
        let (x0, y0, x1, y1) = (x.max(cx0), y.max(cy0), (x + w).min(cx1), (y + h).min(cy1));
        let sw = scr_w();
        for yy in y0..y1 {
            let (s0, s1) = if open && yy >= hy + hr + m && yy < hy + hh - hr - m { (hx + hr + m, hx + hw - hr - m) } else { (x1, x1) };
            let py = yy as f64 + 0.5;
            let bdy = (py - bmy).abs() - (bhy - r);
            let ody = (py - omy).abs() - (ohy - hrf);
            for xx in (x0..x1.min(s0)).chain(x0.max(s1)..x1) {
                let pxc = xx as f64 + 0.5;
                // how much of the pixel the padding box covers (its round corners' edge)
                let bdx = (pxc - bmx).abs() - (bhx - r);
                let bout = if bdx > 0.0 && bdy > 0.0 { (bdx * bdx + bdy * bdy).sqrt() } else { bdx.max(bdy).max(0.0) };
                let bd = bout + bdx.max(bdy).min(0.0) - r;
                let cov = (0.5 - bd).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                // how far outside the hole's edge the pixel's centre is
                let s = if !open {
                    1.0
                } else {
                    let odx = (pxc - omx).abs() - (ohx - hrf);
                    let oout = if odx > 0.0 && ody > 0.0 { (odx * odx + ody * ody).sqrt() } else { odx.max(ody).max(0.0) };
                    let d = oout + odx.max(ody).min(0.0) - hrf;
                    if b > 0.0 {
                        let t = ((d + b) / (2.0 * b)).clamp(0.0, 1.0);
                        t * t * (3.0 - 2.0 * t)
                    } else {
                        (d + 0.5).clamp(0.0, 1.0)
                    }
                };
                let al = (a * s * cov + 0.5) as u32;
                if al == 0 {
                    continue;
                }
                let i = (yy * sw + xx) as usize;
                self.px[i] = mix(self.px[i], c, al);
            }
        }
    }

    /// A gradient over a box (x, y, w, h; its corners rounded by r), mixed into what is under it
    /// pixel by pixel: each pixel's place along it (from its centre), its colour there between
    /// the stops around it (premultiplied, as a browser mixes them). Model: Canvas.gradient.
    pub fn gradient(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, g: &GradPaint) {
        if w <= 0 || h <= 0 || g.stops.len() < 2 {
            return;
        }
        let rr = r.min(w / 2).min(h / 2).max(0) as f64;
        let (hx, hy) = (w as f64 / 2.0, h as f64 / 2.0);
        let (cx0, cy0, cx1, cy1) = self.clip;
        let (x0, y0, x1, y1) = (x.max(cx0), y.max(cy0), (x + w).min(cx1), (y + h).min(cy1));
        let sw = scr_w();
        // one straight down (or up) is one colour a row, one across one colour a column: worked
        // out once for each, exactly as for each pixel
        let across = !g.radial && g.cos == 0.0;
        let down = !g.radial && g.sin == 0.0 && !across;
        let col_of: Vec<[f64; 4]> = if across { (x0..x1).map(|xx| g.at((((xx - x) as f64 + 0.5 - hx) * g.sin - (0.5 - hy) * g.cos) / g.len + 0.5)).collect() } else { Vec::new() };
        for yy in y0..y1 {
            let py = (yy - y) as f64 + 0.5;
            let bdy = (py - hy).abs() - (hy - rr);
            let row = if down { g.at(((0.5 - hx) * g.sin - (py - hy) * g.cos) / g.len + 0.5) } else { [0.0; 4] };
            if down && row[3] <= 0.0 {
                continue;
            }
            for xx in x0..x1 {
                let px = (xx - x) as f64 + 0.5;
                // how much of the pixel the box covers (its rounded corners' edge)
                let cov = if rr > 0.0 {
                    let bdx = (px - hx).abs() - (hx - rr);
                    if bdx > 0.0 && bdy > 0.0 {
                        (0.5 - ((bdx * bdx + bdy * bdy).sqrt() - rr)).clamp(0.0, 1.0)
                    } else {
                        1.0
                    }
                } else {
                    1.0
                };
                if cov <= 0.0 {
                    continue;
                }
                let c = if down {
                    row
                } else if across {
                    col_of[(xx - x0) as usize]
                } else if g.radial {
                    let dx = (px - g.cx) / g.rx;
                    let dy = (py - g.cy) / g.ry;
                    g.at((dx * dx + dy * dy).sqrt())
                } else {
                    g.at(((px - hx) * g.sin - (py - hy) * g.cos) / g.len + 0.5)
                };
                let a = c[3];
                if a <= 0.0 {
                    continue;
                }
                // dithered as a browser dithers every gradient (no bands in a slow one), over
                // what is under it
                let d = dither(xx - x, yy - y);
                let i = (yy * sw + xx) as usize;
                let under = self.px[i];
                let mut out = 0u32;
                for (k, sh) in [16u32, 8, 0].iter().enumerate() {
                    let u = ((under >> sh) & 255) as f64;
                    let s = (c[k] + d).clamp(0.0, a * 255.0);
                    out |= (((u + (s - u * a) * cov + 0.5).floor() as i64).clamp(0, 255) as u32) << sh;
                }
                self.px[i] = out;
            }
        }
    }

    /// A gradient in tiles over a box (corners rounded by r), each pixel coloured by where its
    /// centre falls in its tile: the tile tw by th, the grid of tiles starting at (ox, oy) (the
    /// screen's px, in fractions), one tile to the next `rep` apart across and down (with how many
    /// there are: None as many as it takes; no step at all: one tile), as a browser draws a
    /// gradient background-size makes a tile of. Dithered and mixed in as `gradient`.
    /// Model: Canvas.gradient_tiles.
    #[allow(clippy::too_many_arguments)]
    pub fn gradient_tiles(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, g: &GradPaint, tile: (f64, f64, f64, f64), rep: (Option<(f64, Option<i64>)>, Option<(f64, Option<i64>)>)) {
        let (ox, oy, tw, th) = tile;
        if w <= 0 || h <= 0 || g.stops.len() < 2 || !(tw > 0.0 && th > 0.0) {
            return;
        }
        let rr = r.min(w / 2).min(h / 2).max(0) as f64;
        let (hx, hy) = (w as f64 / 2.0, h as f64 / 2.0);
        let (cx0, cy0, cx1, cy1) = self.clip;
        let (x0, y0, x1, y1) = (x.max(cx0), y.max(cy0), (x + w).min(cx1), (y + h).min(cy1));
        let sw = scr_w();
        // where a pixel's centre is in its tile along one axis, if it is in one
        let inside = |f: f64, size: f64, step: Option<(f64, Option<i64>)>| -> Option<f64> {
            match step {
                None => {
                    if f >= 0.0 && f < size {
                        Some(f)
                    } else {
                        None
                    }
                }
                Some((p, n)) => {
                    let k = (f / p).floor();
                    if let Some(n) = n {
                        if k < 0.0 || k >= n as f64 {
                            return None;
                        }
                    }
                    let u = f - k * p;
                    if u < size {
                        Some(u)
                    } else {
                        None
                    }
                }
            }
        };
        let (thx, thy) = (tw / 2.0, th / 2.0);
        for yy in y0..y1 {
            let py = (yy - y) as f64 + 0.5;
            let Some(v) = inside(yy as f64 + 0.5 - oy, th, rep.1) else { continue };
            let bdy = (py - hy).abs() - (hy - rr);
            for xx in x0..x1 {
                let Some(u) = inside(xx as f64 + 0.5 - ox, tw, rep.0) else { continue };
                let px = (xx - x) as f64 + 0.5;
                let cov = if rr > 0.0 {
                    let bdx = (px - hx).abs() - (hx - rr);
                    if bdx > 0.0 && bdy > 0.0 {
                        (0.5 - ((bdx * bdx + bdy * bdy).sqrt() - rr)).clamp(0.0, 1.0)
                    } else {
                        1.0
                    }
                } else {
                    1.0
                };
                if cov <= 0.0 {
                    continue;
                }
                let c = if g.radial {
                    let dx = (u - g.cx) / g.rx;
                    let dy = (v - g.cy) / g.ry;
                    g.at((dx * dx + dy * dy).sqrt())
                } else {
                    g.at(((u - thx) * g.sin - (v - thy) * g.cos) / g.len + 0.5)
                };
                let a = c[3];
                if a <= 0.0 {
                    continue;
                }
                let d = dither(xx - x, yy - y);
                let i = (yy * sw + xx) as usize;
                let under = self.px[i];
                let mut out = 0u32;
                for (k, sh) in [16u32, 8, 0].iter().enumerate() {
                    let uu = ((under >> sh) & 255) as f64;
                    let s = (c[k] + d).clamp(0.0, a * 255.0);
                    out |= (((uu + (s - uu * a) * cov + 0.5).floor() as i64).clamp(0, 255) as u32) << sh;
                }
                self.px[i] = out;
            }
        }
    }

    /// A gradient layer that repeats, drawn as Chrome draws one: the tile painted once into a
    /// picture of whole pixels (its size on the screen, in 64ths of a pixel, rounded up), the
    /// colours taken at that picture's pixel centres and kept to 8 bits, then laid over the
    /// painting area (x, y, w, h, corner radius r) at the tile's exact place and size, each
    /// screen pixel mixed from the four picture pixels about its centre (bilinear, wrapping
    /// round the tile). A 1px line in a 41.6px tile so comes out one pixel wide, shared between
    /// two pixels by where it falls. tile: (left, top, width, height) of the first tile on the
    /// screen; rep: each axis's period and tile count (None: that axis does not repeat, its one
    /// tile between the whole pixels nearest its edges). Model: Canvas.gradient_bitmap.
    #[allow(clippy::too_many_arguments)]
    pub fn gradient_bitmap(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, g: &GradPaint, tile: (f64, f64, f64, f64), rep: (Option<(f64, Option<i64>)>, Option<(f64, Option<i64>)>)) {
        let (ox, oy, tw, th) = tile;
        if w <= 0 || h <= 0 || g.stops.len() < 2 || !(tw > 0.0 && th > 0.0) {
            return;
        }
        // lengths in 64ths of a pixel, as a browser lays them out
        let lu = |v: f64| (v * 64.0 + 1e-6).floor() / 64.0;
        let (tw, th) = (lu(tw), lu(th));
        let (pw, ph) = (rep.0.map(|p| lu(p.0)).unwrap_or(tw), rep.1.map(|p| lu(p.0)).unwrap_or(th));
        if !(tw > 0.0 && th > 0.0 && pw > 0.0 && ph > 0.0) {
            return;
        }
        let (bw, bh) = ((pw - 1e-9).ceil() as i64, (ph - 1e-9).ceil() as i64);
        if bw <= 0 || bh <= 0 || bw * bh > 4_194_304 {
            return;
        }
        let (bw, bh) = (bw as i32, bh as i32);
        let (kx, ky) = (bw as f64 / pw, bh as f64 / ph);
        // the picture: premultiplied texels, 8 bits a channel (nothing in the room between tiles)
        let mut tex = vec![[0f64; 4]; (bw * bh) as usize];
        let (thx, thy) = (tw / 2.0, th / 2.0);
        for j in 0..bh {
            let v = (j as f64 + 0.5) / ky;
            if v >= th {
                continue;
            }
            for i in 0..bw {
                let u = (i as f64 + 0.5) / kx;
                if u >= tw {
                    continue;
                }
                let c = if g.radial {
                    let dx = (u - g.cx) / g.rx;
                    let dy = (v - g.cy) / g.ry;
                    g.at((dx * dx + dy * dy).sqrt())
                } else {
                    g.at(((u - thx) * g.sin - (v - thy) * g.cos) / g.len + 0.5)
                };
                let a = c[3];
                if a <= 0.0 {
                    continue;
                }
                let d = dither(i, j);
                let a8 = (a * 255.0 + 0.5).floor().clamp(0.0, 255.0);
                let t = &mut tex[(j * bw + i) as usize];
                for k in 0..3 {
                    t[k] = ((c[k] + d).clamp(0.0, a * 255.0) + 0.5).floor().min(a8);
                }
                t[3] = a8;
            }
        }
        let rr = r.min(w / 2).min(h / 2).max(0) as f64;
        let (hx, hy) = (w as f64 / 2.0, h as f64 / 2.0);
        let (cx0, cy0, cx1, cy1) = self.clip;
        let (mut x0, mut y0, mut x1, mut y1) = (x.max(cx0), y.max(cy0), (x + w).min(cx1), (y + h).min(cy1));
        // an axis that does not repeat: its one tile from the whole pixel nearest its start (where
        // it starts inside the area) to the one nearest its end
        let one = |o: f64, size: f64, lo: i32| -> (f64, i32, i32) {
            let o2 = if o > lo as f64 { (o + 0.5).floor() } else { o };
            (o2, (o + 0.5).floor() as i32, (o + size + 0.5).floor() as i32)
        };
        let (mut sx, mut sy) = (ox, oy);
        if rep.0.is_none() {
            let (o2, a, e) = one(ox, tw, x);
            sx = o2;
            x0 = x0.max(a);
            x1 = x1.min(e);
        }
        if rep.1.is_none() {
            let (o2, a, e) = one(oy, th, y);
            sy = o2;
            y0 = y0.max(a);
            y1 = y1.min(e);
        }
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        // where a pixel's centre falls in the picture along one axis (None: outside the tiles a
        // counted repeat lays down): the two texels about it and the second one's weight
        let at = |f: f64, period: f64, k_n: Option<i64>, k: f64, n: i32| -> Option<(usize, usize, f64)> {
            let t = (f / period).floor();
            if let Some(cnt) = k_n {
                if t < 0.0 || t >= cnt as f64 {
                    return None;
                }
            }
            let s = (f - t * period) * k - 0.5;
            let i0 = s.floor();
            let fr = s - i0;
            let a = (i0 as i64).rem_euclid(n as i64) as usize;
            let b = (i0 as i64 + 1).rem_euclid(n as i64) as usize;
            Some((a, b, fr))
        };
        // the picture's columns and rows with anything in them: a pixel whose four picture pixels
        // are all empty is left as it is (a grid's tile is mostly empty: only its lines are drawn)
        let col_any: Vec<bool> = (0..bw).map(|i| (0..bh).any(|j| tex[(j * bw + i) as usize][3] > 0.0)).collect();
        let row_any: Vec<bool> = (0..bh).map(|j| (0..bw).any(|i| tex[(j * bw + i) as usize][3] > 0.0)).collect();
        let cols: Vec<(i32, usize, usize, f64)> = (x0..x1)
            .filter_map(|xx| at(xx as f64 + 0.5 - sx, pw, rep.0.and_then(|p| p.1), kx, bw).map(|(a, b, f)| (xx, a, b, f)))
            .filter(|&(_, a, b, _)| col_any[a] || col_any[b])
            .collect();
        let sw = scr_w();
        for yy in y0..y1 {
            let Some((ja, jb, fy)) = at(yy as f64 + 0.5 - sy, ph, rep.1.and_then(|p| p.1), ky, bh) else { continue };
            if !(row_any[ja] || row_any[jb]) {
                continue;
            }
            let py = (yy - y) as f64 + 0.5;
            let bdy = (py - hy).abs() - (hy - rr);
            let (ra, rb) = ((ja as i32 * bw) as usize, (jb as i32 * bw) as usize);
            for &(xx, ia, ib, fx) in cols.iter() {
                let px = (xx - x) as f64 + 0.5;
                let cov = if rr > 0.0 {
                    let bdx = (px - hx).abs() - (hx - rr);
                    if bdx > 0.0 && bdy > 0.0 {
                        (0.5 - ((bdx * bdx + bdy * bdy).sqrt() - rr)).clamp(0.0, 1.0)
                    } else {
                        1.0
                    }
                } else {
                    1.0
                };
                if cov <= 0.0 {
                    continue;
                }
                let (t00, t10, t01, t11) = (tex[ra + ia], tex[ra + ib], tex[rb + ia], tex[rb + ib]);
                let mut c = [0f64; 4];
                for (k, ck) in c.iter_mut().enumerate() {
                    let top = t00[k] + (t10[k] - t00[k]) * fx;
                    let bot = t01[k] + (t11[k] - t01[k]) * fx;
                    *ck = top + (bot - top) * fy;
                }
                let a = c[3] / 255.0;
                if a <= 0.0 {
                    continue;
                }
                let i = (yy * sw + xx) as usize;
                let under = self.px[i];
                let mut out = 0u32;
                for (k, sh) in [16u32, 8, 0].iter().enumerate() {
                    let uu = ((under >> sh) & 255) as f64;
                    out |= (((uu + (c[k] - uu * a) * cov + 0.5).floor() as i64).clamp(0, 255) as u32) << sh;
                }
                self.px[i] = out;
            }
        }
    }

    /// What is inside a box (w by h at x, y; nothing off the canvas), to be put back by
    /// `inside_back` once its shadows are drawn: a box's shadow shows only outside it.
    /// Model: Canvas.region_keep.
    pub fn region_keep(&self, x: i32, y: i32, w: i32, h: i32) -> Vec<u32> {
        let sw = scr_w();
        let sh = if sw > 0 { self.px.len() as i32 / sw } else { 0 };
        let mut out = Vec::with_capacity((w.max(0) * h.max(0)) as usize);
        for yy in y..y + h {
            for xx in x..x + w {
                out.push(if xx < 0 || yy < 0 || xx >= sw || yy >= sh { 0 } else { self.px[(yy * sw + xx) as usize] });
            }
        }
        out
    }

    /// What `region_keep` kept, put back inside the box rounded by r (mixed along its round
    /// corners' edge, as round_rect covers them). Model: Canvas.inside_back.
    pub fn inside_back(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, keep: &[u32]) {
        if w <= 0 || h <= 0 || keep.len() != (w * h) as usize {
            return;
        }
        let r = r.min(w / 2).min(h / 2).max(0);
        // how much of each corner pixel the round covers, of 16
        let rr = (8 * r) * (8 * r);
        let mut cov = vec![16u32; (r * r) as usize];
        for py in 0..r {
            for px in 0..r {
                let mut n = 0u32;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let dx = 8 * r - (8 * px + 2 * sx + 1);
                        let dy = 8 * r - (8 * py + 2 * sy + 1);
                        if dx * dx + dy * dy <= rr {
                            n += 1;
                        }
                    }
                }
                cov[(py * r + px) as usize] = n;
            }
        }
        let (cx0, cy0, cx1, cy1) = self.clip;
        let sw = scr_w();
        for yy in 0..h {
            let cy = if yy < r { Some(yy) } else if yy >= h - r { Some(h - 1 - yy) } else { None };
            for xx in 0..w {
                let (gx, gy) = (x + xx, y + yy);
                if gx < cx0 || gy < cy0 || gx >= cx1 || gy >= cy1 {
                    continue;
                }
                let cxp = if xx < r { Some(xx) } else if xx >= w - r { Some(w - 1 - xx) } else { None };
                let n = match (cxp, cy) {
                    (Some(a), Some(b)) => cov[(b * r + a) as usize],
                    _ => 16,
                };
                if n == 0 {
                    continue;
                }
                let i = (gy * sw + gx) as usize;
                let k = keep[(yy * w + xx) as usize];
                self.px[i] = if n >= 16 { k } else { mix(self.px[i], k, n * 255 / 16) };
            }
        }
    }

    /// A dashed or dotted border side: w by h at x, y, its pieces along its length (across
    /// when `along_x`) as a browser spaces them: dotted, pieces as long as the line is thick
    /// with gaps as long; dashed, three times its thickness with gaps of two (from 3 px thick:
    /// two and one). Model: Canvas.dashes.
    pub fn dashes(&mut self, x: i32, y: i32, w: i32, h: i32, along_x: bool, dotted: bool, c: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let (len, t) = if along_x { (w, h) } else { (h, w) };
        let t = t.max(1);
        let (on, off) = if dotted {
            (t, t)
        } else if t < 3 {
            (3 * t, 2 * t)
        } else {
            (2 * t, t)
        };
        let mut p = 0;
        while p < len {
            let l = on.min(len - p);
            if along_x {
                self.fill(x + p, y, l, h, c);
            } else {
                self.fill(x, y + p, w, l, c);
            }
            p += on + off;
        }
    }

    /// What is at the four corners of a box rounded by r (r by r px each, corner by corner), to
    /// be handed to `corners_back` once the box's content is drawn. Model: Canvas.corners_keep.
    pub fn corners_keep(&self, x: i32, y: i32, w: i32, h: i32, r: i32) -> Vec<u32> {
        let r = r.min(w / 2).min(h / 2);
        let mut out = Vec::new();
        if r <= 0 {
            return out;
        }
        let sw = scr_w();
        let sh = if sw > 0 { self.px.len() as i32 / sw } else { 0 };
        let at = |xx: i32, yy: i32| -> u32 {
            if xx < 0 || yy < 0 || xx >= sw || yy >= sh {
                0
            } else {
                self.px[(yy * sw + xx) as usize]
            }
        };
        for py in 0..r {
            for px in 0..r {
                out.push(at(x + px, y + py));
                out.push(at(x + w - 1 - px, y + py));
                out.push(at(x + px, y + h - 1 - py));
                out.push(at(x + w - 1 - px, y + h - 1 - py));
            }
        }
        out
    }

    /// The content of a box clipped to its round corners: what `corners_keep` kept is put back
    /// outside the round and mixed along its edge (the sampling round_rect draws with).
    /// Model: Canvas.corners_back.
    pub fn corners_back(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, keep: &[u32]) {
        let r = r.min(w / 2).min(h / 2);
        if r <= 0 || keep.len() != (4 * r * r) as usize {
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.clip;
        let sw = scr_w();
        let rr = (8 * r) * (8 * r);
        let mut k = 0usize;
        for py in 0..r {
            for px in 0..r {
                let mut n: i32 = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let dx = 8 * r - (8 * px + 2 * sx + 1);
                        let dy = 8 * r - (8 * py + 2 * sy + 1);
                        if dx * dx + dy * dy <= rr {
                            n += 1;
                        }
                    }
                }
                if n < 16 {
                    let a = (n * 255 / 16) as u32;
                    let at = [(x + px, y + py), (x + w - 1 - px, y + py), (x + px, y + h - 1 - py), (x + w - 1 - px, y + h - 1 - py)];
                    for (i, (xx, yy)) in at.iter().enumerate() {
                        if *xx >= cx0 && *yy >= cy0 && *xx < cx1 && *yy < cy1 {
                            let j = (*yy * sw + *xx) as usize;
                            self.px[j] = mix(keep[k + i], self.px[j], a);
                        }
                    }
                }
                k += 4;
            }
        }
    }

    /// A rounded rectangle filled with a two-stop linear gradient (top to bottom, or left to
    /// right), corners antialiased as round_rect. Model: Canvas.round_rect_grad.
    pub fn round_rect_grad(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c1: u32, c2: u32, vertical: bool) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2).max(0);
        let n = if vertical { h } else { w };
        for py in 0..h {
            let (x0, x1) = if py < r || py >= h - r { (r, w - r) } else { (0, w) };
            if vertical {
                self.fill(x + x0, y + py, x1 - x0, 1, lerp_c(c1, c2, py, n));
            } else {
                for px in x0..x1 {
                    self.fill(x + px, y + py, 1, 1, lerp_c(c1, c2, px, n));
                }
            }
        }
        if r == 0 {
            return;
        }
        let rr = (8 * r) * (8 * r);
        for py in 0..r {
            for px in 0..r {
                let mut cov: i32 = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let dx = 8 * r - (8 * px + 2 * sx + 1);
                        let dy = 8 * r - (8 * py + 2 * sy + 1);
                        if dx * dx + dy * dy <= rr {
                            cov += 1;
                        }
                    }
                }
                if cov == 0 {
                    continue;
                }
                let a = (cov * 255 / 16) as u32;
                for (qx, qy) in [(px, py), (w - 1 - px, py), (px, h - 1 - py), (w - 1 - px, h - 1 - py)] {
                    let c = lerp_c(c1, c2, if vertical { qy } else { qx }, n);
                    self.blend(x + qx, y + qy, c, a);
                }
            }
        }
    }

    /// frame() with a gradient inside.
    pub fn frame_grad(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: u32, c1: u32, c2: u32, vertical: bool) {
        self.round_rect(x, y, w, h, r, c);
        self.round_rect_grad(x + 2, y + 2, w - 4, h - 4, (r - 2).max(0), c1, c2, vertical);
    }

    /// A rounded outline 2 px wide: the outer shape in c, the inner in `inner`.
    pub fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: u32, inner: u32) {
        self.round_rect(x, y, w, h, r, c);
        self.round_rect(x + 2, y + 2, w - 4, h - 4, (r - 2).max(0), inner);
    }

    /// Text in a style (TrueType when fonts are present), line box top at y.
    pub fn text(&mut self, s: &str, x: i32, y: i32, st: Style, c: u32) -> i32 {
        crate::text::draw(self, s, x, y, st, c)
    }

    /// text with letter-spacing (64ths of a pixel) after every character
    pub fn text_ls(&mut self, s: &str, x: i32, y: i32, st: Style, c: u32, ls64: i32) -> i32 {
        crate::text::draw_ls(self, s, x, y, st, c, ls64)
    }

    /// text_ls in a see-through colour: alpha of 255 as solid, over what is drawn already
    #[allow(clippy::too_many_arguments)]
    pub fn text_ls_a(&mut self, s: &str, x: i32, y: i32, st: Style, c: u32, ls64: i32, alpha: u32) -> i32 {
        crate::text::draw_ls_a(self, s, x, y, st, c, ls64, alpha)
    }

    /// The kernel's ASCII atlas, used only when no TrueType fonts are found.
    pub fn text_atlas(&mut self, s: &str, x: i32, y: i32, f: &Font, c: u32) -> i32 {
        let mut pen = x;
        for ch in chars(s) {
            let g = f.glyph(ch);
            let gw = g.w as i32;
            let gh = g.h as i32;
            let gx = pen + g.xoff as i32;
            let gy = y + g.yoff as i32;
            for row in 0..gh {
                let base = g.off as usize + (row * gw) as usize;
                for col in 0..gw {
                    let a = f.data[base + col as usize] as u32;
                    if a != 0 {
                        self.blend(gx + col, gy + row, c, a);
                    }
                }
            }
            pen += g.adv as i32;
        }
        pen - x
    }

    /// RGB PNG with stored (uncompressed) deflate blocks: no compressor needed.
    pub fn png(&self) -> Vec<u8> {
        let mut raw: Vec<u8> = Vec::with_capacity(((scr_w() * 3 + 1) * scr_h()) as usize);
        for yy in 0..scr_h() {
            raw.push(0);
            for xx in 0..scr_w() {
                let v = self.px[(yy * scr_w() + xx) as usize];
                raw.push(((v >> 16) & 0xFF) as u8);
                raw.push(((v >> 8) & 0xFF) as u8);
                raw.push((v & 0xFF) as u8);
            }
        }
        let mut z: Vec<u8> = vec![0x78, 0x01];
        let mut i = 0usize;
        while i < raw.len() {
            let n = (raw.len() - i).min(65535);
            let last = i + n >= raw.len();
            z.push(if last { 1 } else { 0 });
            z.push((n & 0xFF) as u8);
            z.push((n >> 8) as u8);
            z.push((!n & 0xFF) as u8);
            z.push(((!n >> 8) & 0xFF) as u8);
            z.extend_from_slice(&raw[i..i + n]);
            i += n;
        }
        z.extend_from_slice(&adler32(&raw).to_be_bytes());
        let mut ihdr: Vec<u8> = Vec::new();
        ihdr.extend_from_slice(&(scr_w() as u32).to_be_bytes());
        ihdr.extend_from_slice(&(scr_h() as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut out: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }
}

/// An RGBA PNG of a picture given as rows of 0xAARRGGBB (stored blocks, as png() writes).
pub fn png_rgba(w: usize, h: usize, px: &[u32]) -> Vec<u8> {
    let mut raw: Vec<u8> = Vec::with_capacity((w * 4 + 1) * h);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let v = px.get(y * w + x).copied().unwrap_or(0);
            raw.extend_from_slice(&[(v >> 16) as u8, (v >> 8) as u8, v as u8, (v >> 24) as u8]);
        }
    }
    let mut z: Vec<u8> = vec![0x78, 0x01];
    let mut i = 0usize;
    while i < raw.len() {
        let n = (raw.len() - i).min(65535);
        z.push(if i + n >= raw.len() { 1 } else { 0 });
        z.extend_from_slice(&[(n & 0xFF) as u8, (n >> 8) as u8, (!n & 0xFF) as u8, ((!n >> 8) & 0xFF) as u8]);
        z.extend_from_slice(&raw[i..i + n]);
        i += n;
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut ihdr: Vec<u8> = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, t: &[u8; 4], d: &[u8]) {
    out.extend_from_slice(&(d.len() as u32).to_be_bytes());
    let mut c: Vec<u8> = Vec::with_capacity(4 + d.len());
    c.extend_from_slice(t);
    c.extend_from_slice(d);
    out.extend_from_slice(&c);
    out.extend_from_slice(&crc32(&c).to_be_bytes());
}

pub fn crc32(d: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for n in 0..256u32 {
        let mut c = n;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        table[n as usize] = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in d {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

pub fn adler32(d: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &x in d {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// Text as font codes: ASCII as is, anything else one '?' per character.
pub fn chars(s: &str) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(s.len());
    for c in s.chars() {
        if c == '\r' || c == '\n' || c == '\t' {
            continue;
        }
        let u = c as u32;
        out.push(if (0x20..0x7F).contains(&u) { u as u8 } else { b'?' });
    }
    out
}

/// Colour i of n along a two-stop gradient (integer, rounded; model: lerp_c).
pub fn lerp_c(c1: u32, c2: u32, i: i32, n: i32) -> u32 {
    if n <= 1 {
        return c1;
    }
    let d = n - 1;
    let t = i.max(0).min(d);
    let ch = |s: u32| -> u32 {
        let a = ((c1 >> s) & 255) as i32;
        let b = ((c2 >> s) & 255) as i32;
        ((a * (d - t) + b * t + d / 2) / d) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

pub fn text_w(s: &str, st: Style) -> i32 {
    crate::text::width(s, st)
}

pub fn ellipsize(s: &str, f: Style, w: i32) -> String {
    if text_w(s, f) <= w {
        return s.to_string();
    }
    let dots = text_w("...", f);
    let mut out = String::new();
    for c in s.chars() {
        let mut cand = out.clone();
        cand.push(c);
        if text_w(&cand, f) + dots > w {
            break;
        }
        out.push(c);
    }
    out.push_str("...");
    out
}

/// Greedy word wrap on spaces; a word wider than the line is cut by characters.
pub fn wrap(s: &str, f: Style, w: i32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word0 in para.split(' ') {
            let cand = if line.is_empty() { word0.to_string() } else { format!("{} {}", line, word0) };
            if text_w(&cand, f) <= w {
                line = cand;
                continue;
            }
            if !line.is_empty() {
                lines.push(line.clone());
            }
            let mut word: Vec<char> = word0.chars().collect();
            loop {
                let ws: String = word.iter().collect();
                if !(text_w(&ws, f) > w && word.len() > 1) {
                    break;
                }
                let mut cut = 1usize;
                while cut < word.len() {
                    let next: String = word[..cut + 1].iter().collect();
                    if text_w(&next, f) <= w {
                        cut += 1;
                    } else {
                        break;
                    }
                }
                lines.push(word[..cut].iter().collect());
                word = word[cut..].to_vec();
            }
            line = word.iter().collect();
        }
        lines.push(line);
    }
    lines
}

/// How much of pixel (px, py) a rounded box (x, y, w, h, r; r already fitted to it) covers, in
/// sixteenths: all of it off its corners, its corners counted on four by four points as
/// round_rect counts them. Model: rr_cov.
fn rr_cov(x: i32, y: i32, w: i32, h: i32, r: i32, px: i32, py: i32) -> u32 {
    if px < x || py < y || px >= x + w || py >= y + h {
        return 0;
    }
    if r <= 0 {
        return 16;
    }
    let qx = if px < x + r { px - x } else if px >= x + w - r { x + w - 1 - px } else { return 16 };
    let qy = if py < y + r { py - y } else if py >= y + h - r { y + h - 1 - py } else { return 16 };
    let rr = (8 * r) * (8 * r);
    let mut n = 0;
    for sy in 0..4 {
        for sx in 0..4 {
            let dx = 8 * r - (8 * qx + 2 * sx + 1);
            let dy = 8 * r - (8 * qy + 2 * sy + 1);
            if dx * dx + dy * dy <= rr {
                n += 1;
            }
        }
    }
    n
}
