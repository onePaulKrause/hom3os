//! DEFLATE / zlib decoder (RFC 1950/1951). Its Huffman decoding is modelled on puff.c
//! (Copyright (C) 2002-2013 Mark Adler, zlib licence: THIRD_PARTY_NOTICES.md). This is an
//! altered version, rewritten in Rust, not the original.
//! Line-for-line port of model/inflate_model.py, which matches Python's zlib.
//! Every read is bounds-checked; damaged data gives an error, never a crash.

pub const MAXBITS: usize = 15;
const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289,
    16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn e<T>(m: &str) -> Result<T, String> {
    Err(m.to_string())
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    buf: u64,
    cnt: u32,
}

impl<'a> Bits<'a> {
    fn need(&mut self, n: u32) -> Result<u32, String> {
        let mut v: u64 = self.buf;
        while self.cnt < n {
            if self.pos >= self.d.len() {
                return e("out of input");
            }
            v |= (self.d[self.pos] as u64) << self.cnt;
            self.pos += 1;
            self.cnt += 8;
        }
        self.buf = v >> n;
        self.cnt -= n;
        Ok((v & ((1u64 << n) - 1)) as u32)
    }
}

struct Huff {
    count: [u16; MAXBITS + 1],
    symbol: Vec<u16>,
}

impl Huff {
    fn new(lengths: &[u8]) -> Result<Huff, String> {
        let mut count = [0u16; MAXBITS + 1];
        for &l in lengths.iter() {
            if l as usize > MAXBITS {
                return e("code length too long");
            }
            count[l as usize] += 1;
        }
        if count[0] as usize == lengths.len() {
            return Ok(Huff { count, symbol: Vec::new() });
        }
        let mut left: i32 = 1;
        for len in 1..MAXBITS + 1 {
            left = left * 2 - count[len] as i32;
            if left < 0 {
                return e("over-subscribed code");
            }
        }
        let mut offs = [0u16; MAXBITS + 1];
        for len in 1..MAXBITS {
            offs[len + 1] = offs[len] + count[len];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[offs[l as usize] as usize] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Ok(Huff { count, symbol })
    }

    fn decode(&self, b: &mut Bits) -> Result<usize, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..MAXBITS + 1 {
            code |= b.need(1)? as i32;
            let count = self.count[len] as i32;
            if code - count < first {
                return match self.symbol.get((index + (code - first)) as usize) {
                    Some(s) => Ok(*s as usize),
                    None => e("bad code"),
                };
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        e("bad code")
    }
}

fn fixed() -> Result<(Huff, Huff), String> {
    let mut ll: Vec<u8> = Vec::with_capacity(288);
    ll.extend(std::iter::repeat(8u8).take(144));
    ll.extend(std::iter::repeat(9u8).take(112));
    ll.extend(std::iter::repeat(7u8).take(24));
    ll.extend(std::iter::repeat(8u8).take(8));
    Ok((Huff::new(&ll)?, Huff::new(&[5u8; 30])?))
}

fn codes(b: &mut Bits, out: &mut Vec<u8>, lit: &Huff, dist: &Huff, limit: usize) -> Result<(), String> {
    loop {
        let sym = lit.decode(b)?;
        if sym < 256 {
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else {
            let s = sym - 257;
            if s >= 29 {
                return e("bad length symbol");
            }
            let ln = LEN_BASE[s] as usize + b.need(LEN_EXTRA[s] as u32)? as usize;
            let ds = dist.decode(b)?;
            if ds >= 30 {
                return e("bad distance symbol");
            }
            let d = DIST_BASE[ds] as usize + b.need(DIST_EXTRA[ds] as u32)? as usize;
            if d > out.len() {
                return e("distance too far back");
            }
            let start = out.len() - d;
            for i in 0..ln {
                let v = out[start + i];
                out.push(v);
            }
        }
        if out.len() > limit {
            return e("output too large");
        }
    }
}

fn dynamic(b: &mut Bits) -> Result<(Huff, Huff), String> {
    let nlen = b.need(5)? as usize + 257;
    let ndist = b.need(5)? as usize + 1;
    let ncode = b.need(4)? as usize + 4;
    if nlen > 286 || ndist > 30 {
        return e("bad counts");
    }
    let mut lengths = [0u8; 19];
    for i in 0..ncode {
        lengths[CL_ORDER[i]] = b.need(3)? as u8;
    }
    let lencode = Huff::new(&lengths)?;
    let mut lens: Vec<u8> = Vec::with_capacity(nlen + ndist);
    while lens.len() < nlen + ndist {
        let sym = lencode.decode(b)?;
        if sym < 16 {
            lens.push(sym as u8);
        } else {
            let (prev, rep): (u8, usize) = if sym == 16 {
                match lens.last() {
                    Some(p) => (*p, 3 + b.need(2)? as usize),
                    None => return e("repeat with no first length"),
                }
            } else if sym == 17 {
                (0, 3 + b.need(3)? as usize)
            } else {
                (0, 11 + b.need(7)? as usize)
            };
            if lens.len() + rep > nlen + ndist {
                return e("too many lengths");
            }
            for _ in 0..rep {
                lens.push(prev);
            }
        }
    }
    if lens[256] == 0 {
        return e("no end-of-block code");
    }
    Ok((Huff::new(&lens[..nlen])?, Huff::new(&lens[nlen..])?))
}

/// Raw DEFLATE from data[pos..]: (output, position after the last block).
pub fn inflate(data: &[u8], pos: usize, limit: usize) -> Result<(Vec<u8>, usize), String> {
    let mut b = Bits { d: data, pos, buf: 0, cnt: 0 };
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = b.need(1)?;
        let typ = b.need(2)?;
        if typ == 0 {
            b.buf = 0;
            b.cnt = 0;
            if b.pos + 4 > data.len() {
                return e("out of input");
            }
            let ln = data[b.pos] as usize | ((data[b.pos + 1] as usize) << 8);
            let nl = data[b.pos + 2] as usize | ((data[b.pos + 3] as usize) << 8);
            if ln != (!nl & 0xFFFF) {
                return e("stored length mismatch");
            }
            b.pos += 4;
            if b.pos + ln > data.len() {
                return e("out of input");
            }
            out.extend_from_slice(&data[b.pos..b.pos + ln]);
            b.pos += ln;
        } else if typ == 1 {
            let (lit, dist) = fixed()?;
            codes(&mut b, &mut out, &lit, &dist, limit)?;
        } else if typ == 2 {
            let (lit, dist) = dynamic(&mut b)?;
            codes(&mut b, &mut out, &lit, &dist, limit)?;
        } else {
            return e("bad block type");
        }
        if out.len() > limit {
            return e("output too large");
        }
        if last != 0 {
            return Ok((out, b.pos));
        }
    }
}

pub fn adler32(d: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &x in d.iter() {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// A zlib stream (as in PNG), checksum verified.
pub fn zlib_decompress(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    if data.len() < 2 || (data[0] & 0x0F) != 8 || (((data[0] as u32) << 8) | data[1] as u32) % 31 != 0 || (data[1] & 0x20) != 0 {
        return e("not a zlib stream");
    }
    let (out, pos) = inflate(data, 2, limit)?;
    if pos + 4 > data.len() {
        return e("no checksum");
    }
    let want = ((data[pos] as u32) << 24) | ((data[pos + 1] as u32) << 16) | ((data[pos + 2] as u32) << 8) | data[pos + 3] as u32;
    if adler32(&out) != want {
        return e("checksum mismatch");
    }
    Ok(out)
}
