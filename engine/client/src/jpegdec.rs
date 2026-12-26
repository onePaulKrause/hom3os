//! Baseline JPEG decoder: sequential Huffman (SOF0/SOF1), 8-bit, 1 or 3 components (any
//! sampling factors, interleaved scan), restart intervals, fixed-point IDCT, integer YCbCr to
//! RGB with libjpeg's triangle chroma upsampling for 4:2:2 and 4:2:0 (its sums and rounding as
//! in the Independent JPEG Group's jdsample.c: THIRD_PARTY_NOTICES.md). Progressive, arithmetic,
//! 12-bit and CMYK files are refused (the page shows the image's alt text).
//! Line-for-line port of model/jpeg_model.py (checked against Pillow there).

pub const MAX_SIDE: usize = 4096;
const ZZ: [usize; 64] = [0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63];
/// T[x][u] = round(4096 * 0.5 * C(u) * cos((2x + 1) u pi / 16)), C(0) = 1 / sqrt(2)
const T: [[i64; 8]; 8] = [
    [1448, 2009, 1892, 1703, 1448, 1138, 784, 400],
    [1448, 1703, 784, -400, -1448, -2009, -1892, -1138],
    [1448, 1138, -784, -2009, -1448, 400, 1892, 1703],
    [1448, 400, -1892, -1138, 1448, 1703, -784, -2009],
    [1448, -400, -1892, 1138, 1448, -1703, -784, 2009],
    [1448, -1138, -784, 2009, -1448, -400, 1892, -1703],
    [1448, -1703, 784, 400, -1448, 2009, -1892, 1138],
    [1448, -2009, 1892, -1703, 1448, -1138, 784, -400],
];

fn e<R>(m: &str) -> Result<R, String> {
    Err(m.to_string())
}

struct Huff {
    maxcode: [i32; 18],
    valptr: [i32; 17],
    mincode: [i32; 17],
    symbols: Vec<u8>,
}

impl Huff {
    fn new(counts: &[u8], symbols: Vec<u8>) -> Result<Huff, String> {
        let mut h = Huff { maxcode: [-1; 18], valptr: [0; 17], mincode: [0; 17], symbols };
        let mut code: i32 = 0;
        let mut k: i32 = 0;
        for ln in 1..17 {
            let n = counts[ln - 1] as i32;
            if n != 0 {
                h.valptr[ln] = k;
                h.mincode[ln] = code;
                code += n;
                k += n;
                h.maxcode[ln] = code - 1;
            }
            code <<= 1;
        }
        if k as usize > h.symbols.len() {
            return e("bad Huffman table");
        }
        Ok(h)
    }
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    buf: u64,
    cnt: u32,
    marker: bool,
}

impl<'a> Bits<'a> {
    fn fill(&mut self) {
        while self.cnt <= 24 {
            let mut b: u64 = 0;
            if !self.marker && self.pos < self.d.len() {
                b = self.d[self.pos] as u64;
                if b == 0xFF {
                    let nb = if self.pos + 1 < self.d.len() { self.d[self.pos + 1] } else { 0 };
                    if nb == 0 {
                        self.pos += 2;
                    } else {
                        self.marker = true; // a marker: feed zeros from here
                        b = 0;
                    }
                } else {
                    self.pos += 1;
                }
            }
            self.buf = ((self.buf << 8) | b) & 0xFFFF_FFFF;
            self.cnt += 8;
        }
    }

    fn bit(&mut self) -> i32 {
        if self.cnt == 0 {
            self.fill();
        }
        self.cnt -= 1;
        ((self.buf >> self.cnt) & 1) as i32
    }

    fn get(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        if self.cnt < n {
            self.fill();
        }
        self.cnt -= n;
        ((self.buf >> self.cnt) & ((1u64 << n) - 1)) as i32
    }

    fn decode(&mut self, h: &Huff) -> Result<u8, String> {
        let mut code: i32 = 0;
        for ln in 1..17 {
            code = (code << 1) | self.bit();
            if code <= h.maxcode[ln] {
                let i = (h.valptr[ln] + code - h.mincode[ln]) as usize;
                return match h.symbols.get(i) {
                    Some(s) => Ok(*s),
                    None => e("bad Huffman code"),
                };
            }
        }
        e("bad Huffman code")
    }

    /// After a restart interval: drop buffered bits and step over the RSTn marker.
    fn reset(&mut self) {
        self.buf = 0;
        self.cnt = 0;
        self.marker = false;
        while self.pos + 1 < self.d.len() && !(self.d[self.pos] == 0xFF && (0xD0..=0xD7).contains(&self.d[self.pos + 1])) {
            self.pos += 1;
        }
        if self.pos + 1 < self.d.len() {
            self.pos += 2;
        }
    }
}

fn extend(v: i32, s: u32) -> i32 {
    if v < (1 << (s - 1)) {
        v - (1 << s) + 1
    } else {
        v
    }
}

fn idct(coef: &[i32; 64], out: &mut [u8], ox: usize, oy: usize, stride: usize) {
    let mut tmp = [0i64; 64];
    for u in 0..8 {
        for y in 0..8 {
            let mut s: i64 = 0;
            for v in 0..8 {
                let f = coef[v * 8 + u] as i64;
                if f != 0 {
                    s += T[y][v] * f;
                }
            }
            tmp[y * 8 + u] = (s + 8) >> 4;
        }
    }
    for y in 0..8 {
        let row = (oy + y) * stride + ox;
        for x in 0..8 {
            let mut s: i64 = 0;
            for u in 0..8 {
                s += T[x][u] * tmp[y * 8 + u];
            }
            let v = ((s + (1 << 19)) >> 20) + 128;
            out[row + x] = v.max(0).min(255) as u8;
        }
    }
}

struct Comp {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    td: usize,
    ta: usize,
    pw: usize,
    ph: usize,
    plane: Vec<u8>,
    pred: i32,
}

fn be16(d: &[u8], o: usize) -> usize {
    ((d[o] as usize) << 8) | d[o + 1] as usize
}

pub fn decode(d: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    if d.len() < 4 || d[0] != 0xFF || d[1] != 0xD8 {
        return e("not a JPEG");
    }
    let mut pos = 2usize;
    let mut qt: [Option<Vec<i32>>; 4] = [None, None, None, None];
    let mut hts: Vec<((u8, u8), Huff)> = Vec::new();
    let mut comps: Option<Vec<Comp>> = None;
    let (mut w, mut h) = (0usize, 0usize);
    let mut restart = 0usize;
    let mut adobe: Option<u8> = None;
    while pos + 4 <= d.len() {
        if d[pos] != 0xFF {
            return e("marker expected");
        }
        while pos < d.len() && d[pos] == 0xFF {
            pos += 1;
        }
        if pos >= d.len() {
            break;
        }
        let m = d[pos];
        pos += 1;
        if m == 0xD9 {
            break;
        }
        if m == 0xD8 || m == 0x01 || (0xD0..=0xD7).contains(&m) {
            continue;
        }
        if pos + 2 > d.len() {
            return e("truncated");
        }
        let ln = be16(d, pos);
        if ln < 2 || pos + ln > d.len() {
            return e("bad segment length");
        }
        let seg = &d[pos + 2..pos + ln];
        pos += ln;
        if m == 0xDB {
            let mut i = 0usize;
            while i < seg.len() {
                let (pq, tq) = (seg[i] >> 4, (seg[i] & 15) as usize);
                i += 1;
                if tq > 3 {
                    return e("bad table id");
                }
                let t: Vec<i32> = if pq == 0 {
                    if i + 64 > seg.len() {
                        return e("short table");
                    }
                    let t: Vec<i32> = seg[i..i + 64].iter().map(|v| *v as i32).collect();
                    i += 64;
                    t
                } else {
                    if i + 128 > seg.len() {
                        return e("short table");
                    }
                    let t: Vec<i32> = (0..64).map(|k| ((seg[i + 2 * k] as i32) << 8) | seg[i + 2 * k + 1] as i32).collect();
                    i += 128;
                    t
                };
                qt[tq] = Some(t);
            }
        } else if m == 0xC0 || m == 0xC1 {
            if seg.len() < 6 || seg[0] != 8 {
                return e("only 8-bit baseline");
            }
            h = be16(seg, 1);
            w = be16(seg, 3);
            let nc = seg[5] as usize;
            if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || !(nc == 1 || nc == 3) || seg.len() < 6 + 3 * nc {
                return e("unsupported size or components");
            }
            let mut cs: Vec<Comp> = Vec::new();
            for c in 0..nc {
                let (cid, hv, tq) = (seg[6 + 3 * c], seg[7 + 3 * c], seg[8 + 3 * c] as usize);
                let (hs, vs) = ((hv >> 4) as usize, (hv & 15) as usize);
                if !(1..=4).contains(&hs) || !(1..=4).contains(&vs) || tq > 3 {
                    return e("bad sampling");
                }
                cs.push(Comp { id: cid, h: hs, v: vs, tq, td: 0, ta: 0, pw: 0, ph: 0, plane: Vec::new(), pred: 0 });
            }
            comps = Some(cs);
        } else if (0xC2..=0xCF).contains(&m) && m != 0xC4 && m != 0xC8 && m != 0xCC {
            return e("progressive or arithmetic JPEG");
        } else if m == 0xC4 {
            let mut i = 0usize;
            while i + 17 <= seg.len() {
                let (tc, th) = (seg[i] >> 4, seg[i] & 15);
                let counts: Vec<u8> = seg[i + 1..i + 17].to_vec();
                let n: usize = counts.iter().map(|c| *c as usize).sum();
                if i + 17 + n > seg.len() || tc > 1 || th > 3 {
                    return e("bad Huffman table");
                }
                let syms = seg[i + 17..i + 17 + n].to_vec();
                let ht = Huff::new(&counts, syms)?;
                hts.retain(|(k, _)| *k != (tc, th));
                hts.push(((tc, th), ht));
                i += 17 + n;
            }
        } else if m == 0xDD {
            if seg.len() >= 2 {
                restart = be16(seg, 0);
            }
        } else if m == 0xEE {
            if seg.len() >= 12 && &seg[..5] == b"Adobe" {
                adobe = Some(seg[11]);
            }
        } else if m == 0xDA {
            let mut cs = match comps.take() {
                Some(c) => c,
                None => return e("scan before frame"),
            };
            let ns = if seg.is_empty() { 0 } else { seg[0] as usize };
            if ns != cs.len() || seg.len() < 1 + 2 * ns {
                return e("non-interleaved scans are not supported");
            }
            for k in 0..ns {
                let (cid, t) = (seg[1 + 2 * k], seg[2 + 2 * k]);
                match cs.iter_mut().find(|c| c.id == cid) {
                    Some(c) => {
                        c.td = (t >> 4) as usize;
                        c.ta = (t & 15) as usize;
                    }
                    None => return e("unknown component"),
                }
            }
            return scan(d, pos, w, h, cs, &qt, &hts, restart, adobe);
        }
    }
    e("no image data")
}

fn table<'a>(hts: &'a [((u8, u8), Huff)], k: (u8, u8)) -> Option<&'a Huff> {
    hts.iter().find(|(kk, _)| *kk == k).map(|(_, h)| h)
}

#[allow(clippy::too_many_arguments)]
fn scan(
    d: &[u8],
    pos: usize,
    w: usize,
    h: usize,
    mut comps: Vec<Comp>,
    qt: &[Option<Vec<i32>>; 4],
    hts: &[((u8, u8), Huff)],
    restart: usize,
    adobe: Option<u8>,
) -> Result<(usize, usize, Vec<u8>), String> {
    let hmax = comps.iter().map(|c| c.h).max().unwrap_or(1);
    let vmax = comps.iter().map(|c| c.v).max().unwrap_or(1);
    let mcux = (w + 8 * hmax - 1) / (8 * hmax);
    let mcuy = (h + 8 * vmax - 1) / (8 * vmax);
    for c in comps.iter_mut() {
        if qt[c.tq].is_none() || table(hts, (0, c.td as u8)).is_none() || table(hts, (1, c.ta as u8)).is_none() {
            return e("missing table");
        }
        c.pw = mcux * c.h * 8;
        c.ph = mcuy * c.v * 8;
        c.plane = vec![0u8; c.pw * c.ph];
        c.pred = 0;
    }
    let mut b = Bits { d, pos, buf: 0, cnt: 0, marker: false };
    let mut n = 0usize;
    for my in 0..mcuy {
        for mx in 0..mcux {
            if restart != 0 && n != 0 && n % restart == 0 {
                b.reset();
                for c in comps.iter_mut() {
                    c.pred = 0;
                }
            }
            n += 1;
            for c in comps.iter_mut() {
                let q = match qt[c.tq].as_ref() {
                    Some(q) => q,
                    None => return e("missing table"),
                };
                let (dc, ac) = match (table(hts, (0, c.td as u8)), table(hts, (1, c.ta as u8))) {
                    (Some(dc), Some(ac)) => (dc, ac),
                    _ => return e("missing table"),
                };
                for by in 0..c.v {
                    for bx in 0..c.h {
                        let mut coef = [0i32; 64];
                        let t = b.decode(dc)? as u32;
                        if t > 11 {
                            return e("bad DC");
                        }
                        let diff = if t != 0 { extend(b.get(t), t) } else { 0 };
                        c.pred += diff;
                        coef[0] = c.pred * q[0];
                        let mut k = 1usize;
                        while k < 64 {
                            let rs = b.decode(ac)?;
                            let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
                            if s == 0 {
                                if r == 15 {
                                    k += 16;
                                    continue;
                                }
                                break;
                            }
                            k += r;
                            if k > 63 {
                                return e("bad AC run");
                            }
                            coef[ZZ[k]] = extend(b.get(s), s) * q[k];
                            k += 1;
                        }
                        let (pw, ox, oy) = (c.pw, (mx * c.h + bx) * 8, (my * c.v + by) * 8);
                        idct(&coef, &mut c.plane, ox, oy, pw);
                    }
                }
            }
        }
    }
    let mut out = vec![0u8; w * h * 4];
    if comps.len() == 1 {
        let (p, pw) = (&comps[0].plane, comps[0].pw);
        for y in 0..h {
            for x in 0..w {
                let v = p[y * pw + x];
                let o = (y * w + x) * 4;
                out[o] = v;
                out[o + 1] = v;
                out[o + 2] = v;
                out[o + 3] = 255;
            }
        }
        return Ok((w, h, out));
    }
    let rgb_direct = adobe == Some(0);
    let (c0, c1, c2) = (&comps[0], &comps[1], &comps[2]);
    let mut full: Vec<Vec<u8>> = Vec::new();
    for c in [c1, c2] {
        let cw = (w * c.h + hmax - 1) / hmax;
        let ch = (h * c.v + vmax - 1) / vmax;
        if c0.h == hmax && c0.v == vmax && c.h * 2 == hmax && c.v == vmax {
            full.push(up_h2v1(&c.plane, c.pw, cw, w, h));
        } else if c0.h == hmax && c0.v == vmax && c.h * 2 == hmax && c.v * 2 == vmax {
            full.push(up_h2v2(&c.plane, c.pw, cw, ch, w, h));
        } else {
            let mut fp = vec![0u8; w * h];
            for y in 0..h {
                for x in 0..w {
                    fp[y * w + x] = c.plane[((y * c.v) / vmax) * c.pw + (x * c.h) / hmax];
                }
            }
            full.push(fp);
        }
    }
    let (fcb, fcr) = (&full[0], &full[1]);
    for y in 0..h {
        for x in 0..w {
            let yy = c0.plane[((y * c0.v) / vmax) * c0.pw + (x * c0.h) / hmax] as i32;
            let cb = fcb[y * w + x] as i32;
            let cr = fcr[y * w + x] as i32;
            let o = (y * w + x) * 4;
            let (r, g, bl) = if rgb_direct {
                (yy, cb, cr)
            } else {
                (
                    yy + ((91881 * (cr - 128) + 32768) >> 16),
                    yy - ((22554 * (cb - 128) + 46802 * (cr - 128) + 32768) >> 16),
                    yy + ((116130 * (cb - 128) + 32768) >> 16),
                )
            };
            out[o] = r.max(0).min(255) as u8;
            out[o + 1] = g.max(0).min(255) as u8;
            out[o + 2] = bl.max(0).min(255) as u8;
            out[o + 3] = 255;
        }
    }
    Ok((w, h, out))
}

/// Horizontal 2x triangle filter over column sums (libjpeg h2v1 / h2v2).
#[allow(clippy::too_many_arguments)]
fn up_row(col: &[i32], cw: usize, out: &mut [u8], o: usize, w: usize, shift: u32, r_lo: i32, r_hi: i32, v2: bool) {
    let edge_lo = |v: i32| -> i32 { if v2 { (v * 4 + 8) >> 4 } else { v } };
    let edge_hi = |v: i32| -> i32 { if v2 { (v * 4 + 7) >> 4 } else { v } };
    let mut put = |i: usize, v: i32| {
        if i < w {
            out[o + i] = v as u8;
        }
    };
    if cw == 1 {
        for i in 0..w {
            put(i, edge_lo(col[0]));
        }
        return;
    }
    put(0, edge_lo(col[0]));
    put(1, (col[0] * 3 + col[1] + r_hi) >> shift);
    for i in 1..cw - 1 {
        put(2 * i, (col[i] * 3 + col[i - 1] + r_lo) >> shift);
        put(2 * i + 1, (col[i] * 3 + col[i + 1] + r_hi) >> shift);
    }
    let i = cw - 1;
    put(2 * i, (col[i] * 3 + col[i - 1] + r_lo) >> shift);
    put(2 * i + 1, edge_hi(col[i]));
}

fn up_h2v1(p: &[u8], pw: usize, cw: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let col: Vec<i32> = (0..cw).map(|i| p[y * pw + i] as i32).collect();
        up_row(&col, cw, &mut out, y * w, w, 2, 1, 2, false);
    }
    out
}

fn up_h2v2(p: &[u8], pw: usize, cw: usize, ch: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let iy = y / 2;
        let ny: i64 = if y % 2 == 0 { iy as i64 - 1 } else { iy as i64 + 1 };
        let ny = ny.max(0).min(ch as i64 - 1) as usize;
        let col: Vec<i32> = (0..cw).map(|i| p[iy * pw + i] as i32 * 3 + p[ny * pw + i] as i32).collect();
        up_row(&col, cw, &mut out, y * w, w, 4, 8, 7, true);
    }
    out
}
