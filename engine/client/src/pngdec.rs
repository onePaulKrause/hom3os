//! PNG decoder: 8-bit grey/RGB/grey+alpha/RGBA, palette 1/2/4/8-bit with tRNS, 16-bit
//! reduced to 8, non-interlaced. Returns (w, h, RGBA bytes).
//! Line-for-line port of model/png_model.py, which matches Pillow pixel for pixel.

use crate::inflate::zlib_decompress;

pub const MAX_SIDE: usize = 4096;

fn e<T>(m: &str) -> Result<T, String> {
    Err(m.to_string())
}

fn u32be(d: &[u8], o: usize) -> u32 {
    ((d[o] as u32) << 24) | ((d[o + 1] as u32) << 16) | ((d[o + 2] as u32) << 8) | d[o + 3] as u32
}

fn paeth(a: i32, b: i32, c: i32) -> i32 {
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        return a;
    }
    if pb <= pc {
        return b;
    }
    c
}

pub fn decode(d: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    if d.len() < 8 || d[..8] != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return e("not a PNG");
    }
    let mut pos = 8usize;
    let (mut w, mut h, mut depth, mut ctype, mut inter) = (0usize, 0usize, 0u8, 0u8, 0u8);
    let mut pal: Vec<u8> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    let mut seen_ihdr = false;
    while pos + 8 <= d.len() {
        let ln = u32be(d, pos) as usize;
        let typ = [d[pos + 4], d[pos + 5], d[pos + 6], d[pos + 7]];
        if pos + 12 + ln > d.len() {
            return e("chunk past the end");
        }
        let body = &d[pos + 8..pos + 8 + ln];
        pos += 12 + ln;
        if &typ == b"IHDR" {
            if ln != 13 {
                return e("bad IHDR");
            }
            w = u32be(body, 0) as usize;
            h = u32be(body, 4) as usize;
            depth = body[8];
            ctype = body[9];
            inter = body[12];
            seen_ihdr = true;
        } else if &typ == b"PLTE" {
            pal = body.to_vec();
        } else if &typ == b"tRNS" {
            trns = body.to_vec();
        } else if &typ == b"IDAT" {
            idat.extend_from_slice(body);
        } else if &typ == b"IEND" {
            break;
        }
    }
    if !seen_ihdr || w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return e("bad size");
    }
    if inter != 0 {
        return e("interlaced PNG");
    }
    let chans: usize = match ctype {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return e("unsupported colour type or depth"),
    };
    if !matches!(depth, 1 | 2 | 4 | 8 | 16) || (ctype != 3 && ctype != 0 && depth < 8) || (ctype == 3 && depth == 16) {
        return e("unsupported colour type or depth");
    }
    let bits = chans * depth as usize;
    let stride = (w * bits + 7) / 8;
    let bpp = (bits / 8).max(1);
    let raw = zlib_decompress(&idat, (stride + 1) * h)?;
    if raw.len() < (stride + 1) * h {
        return e("image data too short");
    }
    let mut cur: Vec<u8> = vec![0; stride];
    let mut prev: Vec<u8> = vec![0; stride];
    let mut out: Vec<u8> = vec![0; w * h * 4];
    for y in 0..h {
        let f = raw[y * (stride + 1)];
        let row = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        for i in 0..stride {
            let x = row[i] as i32;
            let a = if i >= bpp { cur[i - bpp] as i32 } else { 0 };
            let b = prev[i] as i32;
            let c = if i >= bpp { prev[i - bpp] as i32 } else { 0 };
            let v = match f {
                0 => x,
                1 => x + a,
                2 => x + b,
                3 => x + ((a + b) >> 1),
                4 => x + paeth(a, b, c),
                _ => return e("bad filter"),
            };
            cur[i] = (v & 0xFF) as u8;
        }
        for x in 0..w {
            let o = (y * w + x) * 4;
            let mut s = [0u8; 4];
            if depth == 16 {
                for k in 0..chans {
                    s[k] = cur[x * chans * 2 + 2 * k];
                }
            } else if depth == 8 {
                for k in 0..chans {
                    s[k] = cur[x * chans + k];
                }
            } else {
                let bitpos = x * depth as usize;
                let byte = cur[bitpos >> 3] as u32;
                let shift = 8 - depth as u32 - (bitpos & 7) as u32;
                s[0] = ((byte >> shift) & ((1u32 << depth) - 1)) as u8;
            }
            match ctype {
                0 => {
                    let g: u8 = if depth >= 8 { s[0] } else { ((s[0] as u32 * 255) / ((1u32 << depth) - 1)) as u8 };
                    let mut al: u8 = 255;
                    if trns.len() >= 2 {
                        let tv = ((trns[0] as u32) << 8) | trns[1] as u32;
                        let raw_v: u32 = if depth < 16 { s[0] as u32 } else { ((cur[x * 2] as u32) << 8) | cur[x * 2 + 1] as u32 };
                        if raw_v == tv {
                            al = 0;
                        }
                    }
                    out[o] = g;
                    out[o + 1] = g;
                    out[o + 2] = g;
                    out[o + 3] = al;
                }
                2 => {
                    out[o] = s[0];
                    out[o + 1] = s[1];
                    out[o + 2] = s[2];
                    out[o + 3] = 255;
                }
                3 => {
                    let i = s[0] as usize;
                    if 3 * i + 2 >= pal.len() {
                        return e("palette index out of range");
                    }
                    let al = if i < trns.len() { trns[i] } else { 255 };
                    out[o] = pal[3 * i];
                    out[o + 1] = pal[3 * i + 1];
                    out[o + 2] = pal[3 * i + 2];
                    out[o + 3] = al;
                }
                4 => {
                    out[o] = s[0];
                    out[o + 1] = s[0];
                    out[o + 2] = s[0];
                    out[o + 3] = s[1];
                }
                _ => {
                    out[o] = s[0];
                    out[o + 1] = s[1];
                    out[o + 2] = s[2];
                    out[o + 3] = s[3];
                }
            }
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    Ok((w, h, out))
}
