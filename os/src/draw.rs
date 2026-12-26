//! Drawing straight into a framebuffer: rectangles, lines, text (font.rs) and
//! HOM3's mark. No allocation.

use crate::font::{self, Font};

pub struct Canvas {
    pub fb: *mut u32,
    pub w: usize,
    pub h: usize,
    pub stride: usize, // in pixels
}

pub const BG: u32 = 0x0010_1014;

impl Canvas {
    /// Alpha byte forced opaque: the VOP scans XRGB8888 with the ARGB8888
    /// window format, and x8r8g8b8 simple-framebuffers ignore the byte.
    #[inline]
    pub fn px(&self, x: usize, y: usize, c: u32) {
        if x < self.w && y < self.h {
            unsafe { core::ptr::write_volatile(self.fb.add(y * self.stride + x), c | 0xFF00_0000) }
        }
    }

    pub fn clear(&self, c: u32) {
        for y in 0..self.h {
            for x in 0..self.w {
                self.px(x, y, c);
            }
        }
    }

    pub fn rect(&self, x: usize, y: usize, w: usize, h: usize, c: u32) {
        for yy in y..(y + h).min(self.h) {
            for xx in x..(x + w).min(self.w) {
                self.px(xx, yy, c);
            }
        }
    }

    pub fn frame_rect(&self, x: usize, y: usize, w: usize, h: usize, c: u32) {
        for xx in x..(x + w).min(self.w) {
            self.px(xx, y, c);
            self.px(xx, (y + h).saturating_sub(1), c);
        }
        for yy in y..(y + h).min(self.h) {
            self.px(x, yy, c);
            self.px((x + w).saturating_sub(1), yy, c);
        }
    }

    pub fn px_get(&self, x: usize, y: usize) -> u32 {
        if x < self.w && y < self.h {
            unsafe { core::ptr::read_volatile(self.fb.add(y * self.stride + x)) }
        } else {
            0
        }
    }

    /// Alpha-blend `c` over the pixel at (x, y) with coverage `a` (0..255).
    pub fn blend(&self, x: usize, y: usize, c: u32, a: u8) {
        if x >= self.w || y >= self.h || a == 0 {
            return;
        }
        if a == 255 {
            self.px(x, y, c);
            return;
        }
        let d = self.px_get(x, y);
        let a = a as u32;
        let ia = 255 - a;
        let ch = |sh: u32| (((c >> sh) & 0xFF) * a + ((d >> sh) & 0xFF) * ia) / 255;
        let out = 0xFF00_0000 | (ch(16) << 16) | (ch(8) << 8) | ch(0);
        unsafe { core::ptr::write_volatile(self.fb.add(y * self.stride + x), out) }
    }

    /// Proportional anti-aliased text; (x, y) is the top-left of the line box.
    /// Returns the advance in pixels.
    pub fn text_font(&self, s: &str, x: usize, y: usize, f: &Font, c: u32) -> usize {
        let mut pen = x as i64;
        for &b in s.as_bytes() {
            let g = f.glyph(b);
            let gx = pen + g.xoff as i64;
            let gy = y as i64 + g.yoff as i64;
            let (w, h) = (g.w as usize, g.h as usize);
            for row in 0..h {
                for col in 0..w {
                    let a = f.data[g.off as usize + row * w + col];
                    let px = gx + col as i64;
                    let py = gy + row as i64;
                    if px >= 0 && py >= 0 {
                        self.blend(px as usize, py as usize, c, a);
                    }
                }
            }
            pen += g.adv as i64;
        }
        (pen - x as i64).max(0) as usize
    }

}

/// Render the parity UI: header, tab strip, status. Pure data-in, pixels-out.
pub fn text_w_font(s: &str, f: &Font) -> usize {
    s.as_bytes().iter().map(|&b| f.glyph(b).adv as usize).sum()
}

#[derive(Clone, Copy)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

const NO_RECT: Rect = Rect { x: 0, y: 0, w: 0, h: 0 };

struct UiLayout {
    pad: usize,
    tab_y: usize,
    tab_h: usize,
}

fn ui_layout(cv: &Canvas) -> UiLayout {
    let pad = (cv.w / 40).max(8);
    let title_y = pad;
    let sep_y = title_y + font::TITLE.line_h as usize + pad / 2;
    let tab_y = sep_y + pad;
    let tab_h = font::UI.line_h as usize + pad / 2;
    UiLayout { pad, tab_y, tab_h }
}

/// Tab rectangles (shared by the renderer and the touch hit-test).
pub fn tab_rects(cv: &Canvas, tabs: &[&str]) -> ([Rect; 8], usize) {
    let l = ui_layout(cv);
    let mut out = [NO_RECT; 8];
    let mut x = l.pad;
    let mut n = 0;
    for t in tabs.iter().take(8) {
        let w = text_w_font(t, &font::UI) + l.pad;
        out[n] = Rect { x, y: l.tab_y, w, h: l.tab_h };
        x += w + l.pad / 2;
        n += 1;
    }
    (out, n)
}

/// Tab under a panel point, same rectangles as render_ui, with finger slop.
pub fn tab_at(cv: &Canvas, tabs: &[&str], x: usize, y: usize) -> Option<usize> {
    let (rects, n) = tab_rects(cv, tabs);
    let slop = ui_layout(cv).pad;
    for (i, r) in rects.iter().enumerate().take(n) {
        if x + slop >= r.x && x < r.x + r.w + slop && y + slop >= r.y && y < r.y + r.h + slop {
            return Some(i);
        }
    }
    None
}

/// HOM3 brand colour sampled from HOM3_256.png, and the mark itself
/// (256x256 alpha, assets/logo.alpha).
pub const BRAND: u32 = 0x003564B4;
pub const LOGO_W: usize = 256;
pub const LOGO_H: usize = 256;
pub static LOGO: &[u8] = include_bytes!("../assets/logo.alpha");

/// Draw the mark with its top-left at (x, y), each logo pixel `scale` screen
/// pixels (nearest); `shrink` > 1 samples every n-th pixel for small copies.
pub fn logo(cv: &Canvas, x: usize, y: usize, scale: usize, shrink: usize, c: u32) {
    let s = scale.max(1);
    let k = shrink.max(1);
    let (w, h) = (LOGO_W / k, LOGO_H / k);
    for ly in 0..h {
        for lx in 0..w {
            let a = LOGO[(ly * k) * LOGO_W + lx * k];
            if a == 0 {
                continue;
            }
            for dy in 0..s {
                for dx in 0..s {
                    cv.blend(x + lx * s + dx, y + ly * s + dy, c, a);
                }
            }
        }
    }
}

/// First light: dark background, the mark centred, the name under it.
pub fn boot_screen(cv: &Canvas) {
    cv.clear(BG);
    let scale = (cv.w.min(cv.h) / 2 / LOGO_W).max(1); // ~half the short side
    let lw = LOGO_W * scale;
    let x = (cv.w.saturating_sub(lw)) / 2;
    let y = (cv.h.saturating_sub(lw + font::TITLE.line_h as usize + 24)) / 2;
    logo(cv, x, y, scale, 1, BRAND);
    let s = "HOM3";
    let tw = text_w_font(s, &font::TITLE);
    cv.text_font(s, (cv.w.saturating_sub(tw)) / 2, y + lw + 24, &font::TITLE, BRAND);
}
