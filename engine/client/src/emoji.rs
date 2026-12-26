//! Colour emoji: CBLC/CBDT bitmap fonts (Noto Color Emoji), PNG glyphs scaled to the text
//! size with a box filter in premultiplied alpha. Line-for-line port of model/emoji_model.py.

use crate::pngdec;
use crate::ttf::Face;

/// Characters that draw nothing: variation selectors, the zero-width joiner, skin-tone modifiers.
pub fn zero_width(cp: u32) -> bool {
    cp == 0xFE0E || cp == 0xFE0F || cp == 0x200D || (0x1F3FB..0x1F400).contains(&cp)
}

/// Characters shown as colour emoji by default (Unicode Emoji_Presentation).
const EMOJI_DEFAULT: [(u32, u32); 75] = [
    (0x231A, 0x231B), (0x23E9, 0x23EC), (0x23F0, 0x23F0), (0x23F3, 0x23F3), (0x25FD, 0x25FE),
    (0x2614, 0x2615), (0x2648, 0x2653), (0x267F, 0x267F), (0x2693, 0x2693), (0x26A1, 0x26A1),
    (0x26AA, 0x26AB), (0x26BD, 0x26BE), (0x26C4, 0x26C5), (0x26CE, 0x26CE), (0x26D4, 0x26D4),
    (0x26EA, 0x26EA), (0x26F2, 0x26F3), (0x26F5, 0x26F5), (0x26FA, 0x26FA), (0x26FD, 0x26FD),
    (0x2705, 0x2705), (0x270A, 0x270B), (0x2728, 0x2728), (0x274C, 0x274C), (0x274E, 0x274E),
    (0x2753, 0x2755), (0x2757, 0x2757), (0x2795, 0x2797), (0x27B0, 0x27B0), (0x27BF, 0x27BF),
    (0x2B1B, 0x2B1C), (0x2B50, 0x2B50), (0x2B55, 0x2B55), (0x1F004, 0x1F004), (0x1F0CF, 0x1F0CF),
    (0x1F18E, 0x1F18E), (0x1F191, 0x1F19A), (0x1F1E6, 0x1F1FF), (0x1F201, 0x1F201), (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F), (0x1F232, 0x1F236), (0x1F238, 0x1F23A), (0x1F250, 0x1F251), (0x1F300, 0x1F320),
    (0x1F32D, 0x1F335), (0x1F337, 0x1F37C), (0x1F37E, 0x1F393), (0x1F3A0, 0x1F3CA), (0x1F3CF, 0x1F3D3),
    (0x1F3E0, 0x1F3F0), (0x1F3F4, 0x1F3F4), (0x1F3F8, 0x1F43E), (0x1F440, 0x1F440), (0x1F442, 0x1F4FC),
    (0x1F4FF, 0x1F53D), (0x1F54B, 0x1F54E), (0x1F550, 0x1F567), (0x1F57A, 0x1F57A), (0x1F595, 0x1F596),
    (0x1F5A4, 0x1F5A4), (0x1F5FB, 0x1F64F), (0x1F680, 0x1F6C5), (0x1F6CC, 0x1F6CC), (0x1F6D0, 0x1F6D2),
    (0x1F6D5, 0x1F6D7), (0x1F6DC, 0x1F6DF), (0x1F6EB, 0x1F6EC), (0x1F6F4, 0x1F6FC), (0x1F7E0, 0x1F7EB),
    (0x1F7F0, 0x1F7F0), (0x1F90C, 0x1F93A), (0x1F93C, 0x1F945), (0x1F947, 0x1F9FF), (0x1FA70, 0x1FAFF),
];

pub fn emoji_default(cp: u32) -> bool {
    // the ranges are in order and apart: only the last one starting at or before cp can hold
    // it (a page's text is measured character by character, many times a layout)
    let i = EMOJI_DEFAULT.partition_point(|(a, _)| *a <= cp);
    i > 0 && cp <= EMOJI_DEFAULT[i - 1].1
}

/// Straight RGBA scaled to w x h by averaging each output pixel's source box, as
/// premultiplied RGBA (model: emoji_model.box_scale).
pub fn box_scale(rgba: &[u8], sw: usize, sh: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out: Vec<u8> = vec![0; w * h * 4];
    for oy in 0..h {
        let y0 = oy * sh / h;
        let y1 = (y0 + 1).max((oy + 1) * sh / h);
        for ox in 0..w {
            let x0 = ox * sw / w;
            let x1 = (x0 + 1).max((ox + 1) * sw / w);
            let (mut sr, mut sg, mut sb, mut sa, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let i = (yy * sw + xx) * 4;
                    let a = rgba[i + 3] as u32;
                    sr += rgba[i] as u32 * a / 255;
                    sg += rgba[i + 1] as u32 * a / 255;
                    sb += rgba[i + 2] as u32 * a / 255;
                    sa += a;
                    n += 1;
                }
            }
            let o = (oy * w + ox) * 4;
            out[o] = (sr / n) as u8;
            out[o + 1] = (sg / n) as u8;
            out[o + 2] = (sb / n) as u8;
            out[o + 3] = (sa / n) as u8;
        }
    }
    out
}

fn floordiv(a: i64, b: i64) -> i64 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    }
}

fn i8v(v: u8) -> i64 {
    v as i8 as i64
}

struct Sub {
    first: u32,
    last: u32,
    ifmt: u16,
    imgfmt: u16,
    dataoff: usize,
    offs: usize,
}

pub struct Emoji {
    pub face: Face,
    cbdt: usize,
    pub ppem: i64,
    subs: Vec<Sub>,
}

/// A rendered emoji: premultiplied RGBA rows, placed at (pen + left, baseline + top).
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub left: i64,
    pub top: i64,
    pub adv: i64,
    pub px: Vec<u8>,
}

impl Emoji {
    pub fn new(face: Face) -> Result<Emoji, String> {
        let (cblc, _) = face.table(b"CBLC").ok_or_else(|| "no CBLC table".to_string())?;
        let (cbdt, _) = face.table(b"CBDT").ok_or_else(|| "no CBDT table".to_string())?;
        let r = |x: Result<u32, crate::ttf::FontError>| x.map_err(|e| e.0);
        let n = r(face.u32(cblc + 4))? as usize;
        let mut best: Option<(i64, usize)> = None;
        for i in 0..n {
            let rec = cblc + 8 + 48 * i;
            let ppem = face.u8(rec + 44).map_err(|e| e.0)? as i64;
            let better = match best {
                None => true,
                Some((p, _)) => ppem > p,
            };
            if better {
                best = Some((ppem, rec));
            }
        }
        let (ppem, rec) = best.ok_or_else(|| "no bitmap strikes".to_string())?;
        let arr = cblc + r(face.u32(rec))? as usize;
        let nsub = r(face.u32(rec + 8))? as usize;
        let mut subs: Vec<Sub> = Vec::with_capacity(nsub);
        for i in 0..nsub {
            let en = arr + 8 * i;
            let first = face.u16(en).map_err(|e| e.0)? as u32;
            let last = face.u16(en + 2).map_err(|e| e.0)? as u32;
            let add = r(face.u32(en + 4))? as usize;
            let sub = arr + add;
            subs.push(Sub {
                first,
                last,
                ifmt: face.u16(sub).map_err(|e| e.0)?,
                imgfmt: face.u16(sub + 2).map_err(|e| e.0)?,
                dataoff: r(face.u32(sub + 4))? as usize,
                offs: sub + 8,
            });
        }
        Ok(Emoji { face, cbdt, ppem, subs })
    }

    /// (image format, offset, length) of a glyph's data in CBDT.
    fn locate(&self, gid: u32) -> Option<(u16, usize, usize)> {
        let f = &self.face;
        for s in self.subs.iter() {
            if s.first <= gid && gid <= s.last {
                let i = (gid - s.first) as usize;
                let (a, b) = if s.ifmt == 1 {
                    (f.u32(s.offs + 4 * i).ok()? as usize, f.u32(s.offs + 4 * i + 4).ok()? as usize)
                } else if s.ifmt == 3 {
                    (f.u16(s.offs + 2 * i).ok()? as usize, f.u16(s.offs + 2 * i + 2).ok()? as usize)
                } else {
                    return None;
                };
                if b <= a {
                    return None;
                }
                return Some((s.imgfmt, self.cbdt + s.dataoff + a, b - a));
            }
        }
        None
    }

    /// ((bearing x, bearing y, advance), PNG bytes).
    fn png(&self, gid: u32) -> Option<((i64, i64, i64), &[u8])> {
        let (fmt, o, ln) = self.locate(gid)?;
        let f = &self.face;
        let (bx, by, adv, dlen, p) = if fmt == 17 {
            (i8v(f.u8(o + 2).ok()?), i8v(f.u8(o + 3).ok()?), f.u8(o + 4).ok()? as i64, f.u32(o + 5).ok()? as usize, o + 9)
        } else if fmt == 18 {
            (i8v(f.u8(o + 2).ok()?), i8v(f.u8(o + 3).ok()?), f.u8(o + 4).ok()? as i64, f.u32(o + 8).ok()? as usize, o + 12)
        } else {
            return None;
        };
        if p + dlen > o + ln {
            return None;
        }
        let bytes = f.slice(p, dlen).ok()?;
        Some(((bx, by, adv), bytes))
    }

    /// The emoji for a glyph at `size` pixels, or None.
    pub fn render(&self, gid: u32, size: u32) -> Option<Image> {
        let ((bx, by, adv), png) = self.png(gid)?;
        let (sw, sh, rgba) = pngdec::decode(png).ok()?;
        let pp = self.ppem;
        let size = size as i64;
        let w = ((sw as i64 * size * 2 + pp) / (2 * pp)).max(1) as usize;
        let h = ((sh as i64 * size * 2 + pp) / (2 * pp)).max(1) as usize;
        let left = floordiv(bx * size * 2 + pp, 2 * pp);
        let top = -floordiv(by * size * 2 + pp, 2 * pp);
        let advance = floordiv(adv * size * 2 + pp, 2 * pp);
        let out = box_scale(&rgba, sw, sh, w, h);
        Some(Image { w, h, left, top, adv: advance, px: out })
    }
}
