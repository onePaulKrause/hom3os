//! AES-128 and AES-256 (FIPS 197) in GCM (SP 800-38D): the cipher every TLS 1.3 server has.
//! No tables indexed by secret bytes: four blocks at a time are cut into eight bit planes (one
//! u64 each), and the S-box is worked out as GF(2^8) inversion plus the affine map on those
//! planes; GHASH multiplies by shifts and masks. So the time taken is the same for every key.

/// Bit plane i holds bit i of each of the 64 bytes (byte j at bit j).
fn slice(b: &[u8; 64]) -> [u64; 8] {
    let mut p = [0u64; 8];
    for j in 0..64 {
        let v = b[j] as u64;
        for (i, pl) in p.iter_mut().enumerate() {
            *pl |= ((v >> i) & 1) << j;
        }
    }
    p
}

fn unslice(p: &[u64; 8]) -> [u8; 64] {
    let mut b = [0u8; 64];
    for (j, out) in b.iter_mut().enumerate() {
        let mut v = 0u8;
        for (i, pl) in p.iter().enumerate() {
            v |= (((pl >> j) & 1) as u8) << i;
        }
        *out = v;
    }
    b
}

fn reduce(t: &mut [u64; 15]) {
    // x^8 = x^4 + x^3 + x + 1
    for k in (8..15).rev() {
        let v = t[k];
        t[k - 4] ^= v;
        t[k - 5] ^= v;
        t[k - 7] ^= v;
        t[k - 8] ^= v;
    }
}

fn gf_mul(a: &[u64; 8], b: &[u64; 8]) -> [u64; 8] {
    let mut t = [0u64; 15];
    for i in 0..8 {
        for j in 0..8 {
            t[i + j] ^= a[i] & b[j];
        }
    }
    reduce(&mut t);
    let mut o = [0u64; 8];
    o.copy_from_slice(&t[..8]);
    o
}

fn gf_sq(a: &[u64; 8]) -> [u64; 8] {
    let mut t = [0u64; 15];
    for i in 0..8 {
        t[2 * i] = a[i];
    }
    reduce(&mut t);
    let mut o = [0u64; 8];
    o.copy_from_slice(&t[..8]);
    o
}

fn sub_bytes(p: &mut [u64; 8]) {
    // a^254 (the inverse, 0 for 0): a^2, a^3, a^12, a^15, a^14, a^240, a^254
    let a = *p;
    let a2 = gf_sq(&a);
    let a3 = gf_mul(&a2, &a);
    let a12 = gf_sq(&gf_sq(&a3));
    let a15 = gf_mul(&a12, &a3);
    let a14 = gf_mul(&a12, &a2);
    let a240 = gf_sq(&gf_sq(&gf_sq(&gf_sq(&a15))));
    let inv = gf_mul(&a240, &a14);
    // affine: b'i = bi ^ b(i+4) ^ b(i+5) ^ b(i+6) ^ b(i+7) ^ c_i, c = 0x63
    for i in 0..8 {
        let mut v = inv[i] ^ inv[(i + 4) % 8] ^ inv[(i + 5) % 8] ^ inv[(i + 6) % 8] ^ inv[(i + 7) % 8];
        if (0x63 >> i) & 1 == 1 {
            v = !v;
        }
        p[i] = v;
    }
}

const LANES: u64 = 0x0001_0001_0001_0001;

fn shift_rows(p: &mut [u64; 8]) {
    // byte k of a block is column k/4, row k%4: row r takes the column r further on (mod 4),
    // which within each 16-bit lane is a rotation right by 4r of that row's bits
    let row0 = 0x1111_1111_1111_1111u64;
    for x in p.iter_mut() {
        let v = *x;
        let mut out = v & row0;
        for r in 1..4u32 {
            let s = 4 * r;
            let bits = v & (row0 << r);
            let low = ((1u64 << (16 - s)) - 1) * LANES;
            let high = (0xffffu64 ^ ((1u64 << (16 - s)) - 1)) * LANES;
            out |= ((bits >> s) & low) | ((bits << (16 - s)) & high);
        }
        *x = out;
    }
}

fn rot_rows(x: u64, n: u32) -> u64 {
    // within each 4-bit column: bit r takes bit r + n (mod 4)
    match n {
        1 => ((x >> 1) & 0x7777_7777_7777_7777) | ((x << 3) & 0x8888_8888_8888_8888),
        2 => ((x >> 2) & 0x3333_3333_3333_3333) | ((x << 2) & 0xcccc_cccc_cccc_cccc),
        _ => ((x >> 3) & 0x1111_1111_1111_1111) | ((x << 1) & 0xeeee_eeee_eeee_eeee),
    }
}

fn mix_columns(p: &mut [u64; 8]) {
    // s'r = 2(sr ^ s(r+1)) ^ s(r+1) ^ s(r+2) ^ s(r+3)
    let mut r1 = [0u64; 8];
    let mut t = [0u64; 8];
    for i in 0..8 {
        r1[i] = rot_rows(p[i], 1);
        t[i] = p[i] ^ r1[i];
    }
    let xt = [t[7], t[0] ^ t[7], t[1], t[2] ^ t[7], t[3] ^ t[7], t[4], t[5], t[6]];
    for i in 0..8 {
        p[i] = xt[i] ^ r1[i] ^ rot_rows(p[i], 2) ^ rot_rows(p[i], 3);
    }
}

fn sub_word(w: [u8; 4]) -> [u8; 4] {
    let mut b = [0u8; 64];
    b[..4].copy_from_slice(&w);
    let mut p = slice(&b);
    sub_bytes(&mut p);
    let o = unslice(&p);
    [o[0], o[1], o[2], o[3]]
}

pub struct Aes {
    rk: Vec<[u64; 8]>,
}

impl Aes {
    /// A 16- or 32-byte key.
    pub fn new(key: &[u8]) -> Option<Aes> {
        let nk = key.len() / 4;
        if key.len() != 16 && key.len() != 32 {
            return None;
        }
        let nr = nk + 6;
        let total = 4 * (nr + 1);
        let mut w: Vec<[u8; 4]> = Vec::with_capacity(total);
        for i in 0..nk {
            w.push([key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]]);
        }
        let mut rcon = 1u8;
        for i in nk..total {
            let mut t = w[i - 1];
            if i % nk == 0 {
                t = sub_word([t[1], t[2], t[3], t[0]]);
                t[0] ^= rcon;
                rcon = (rcon << 1) ^ (if rcon & 0x80 != 0 { 0x1b } else { 0 });
            } else if nk > 6 && i % nk == 4 {
                t = sub_word(t);
            }
            let p = w[i - nk];
            w.push([p[0] ^ t[0], p[1] ^ t[1], p[2] ^ t[2], p[3] ^ t[3]]);
        }
        let mut rk = Vec::with_capacity(nr + 1);
        for r in 0..=nr {
            let mut b = [0u8; 64];
            for blk in 0..4 {
                for c in 0..4 {
                    b[blk * 16 + 4 * c..blk * 16 + 4 * c + 4].copy_from_slice(&w[4 * r + c]);
                }
            }
            rk.push(slice(&b));
        }
        Some(Aes { rk })
    }

    /// Four blocks at once, in place.
    pub fn encrypt4(&self, data: &mut [u8; 64]) {
        let mut p = slice(data);
        let nr = self.rk.len() - 1;
        for i in 0..8 {
            p[i] ^= self.rk[0][i];
        }
        for r in 1..=nr {
            sub_bytes(&mut p);
            shift_rows(&mut p);
            if r != nr {
                mix_columns(&mut p);
            }
            for i in 0..8 {
                p[i] ^= self.rk[r][i];
            }
        }
        *data = unslice(&p);
    }

    pub fn encrypt_block(&self, b: &[u8; 16]) -> [u8; 16] {
        let mut d = [0u8; 64];
        d[..16].copy_from_slice(b);
        self.encrypt4(&mut d);
        let mut o = [0u8; 16];
        o.copy_from_slice(&d[..16]);
        o
    }
}

const R: u128 = 0xe1u128 << 120;

/// Multiply in GCM's field (blocks read big-endian, bit 0 the leftmost), by shifts and masks.
fn gmul(x: u128, h: u128) -> u128 {
    let mut z = 0u128;
    let mut v = h;
    for i in 0..128 {
        let bit = (x >> (127 - i)) & 1;
        z ^= v & 0u128.wrapping_sub(bit);
        let lsb = v & 1;
        v = (v >> 1) ^ (R & 0u128.wrapping_sub(lsb));
    }
    z
}

fn be128(b: &[u8]) -> u128 {
    let mut x = [0u8; 16];
    x[..b.len()].copy_from_slice(b);
    u128::from_be_bytes(x)
}

pub struct Gcm {
    aes: Aes,
    h: u128,
}

// keys are zeroed as they go: nothing of a session's keys stays behind in freed memory
impl Drop for Aes {
    fn drop(&mut self) {
        for r in self.rk.iter_mut() {
            *r = [0; 8];
        }
        std::hint::black_box(&self.rk);
    }
}

impl Drop for Gcm {
    fn drop(&mut self) {
        self.h = 0;
        std::hint::black_box(&self.h);
    }
}

impl Gcm {
    pub fn new(key: &[u8]) -> Option<Gcm> {
        let aes = Aes::new(key)?;
        let h = u128::from_be_bytes(aes.encrypt_block(&[0u8; 16]));
        Some(Gcm { aes, h })
    }

    fn ghash(&self, aad: &[u8], ct: &[u8]) -> u128 {
        let mut y = 0u128;
        for c in aad.chunks(16) {
            y = gmul(y ^ be128(c), self.h);
        }
        for c in ct.chunks(16) {
            y = gmul(y ^ be128(c), self.h);
        }
        let lens = ((aad.len() as u128 * 8) << 64) | (ct.len() as u128 * 8);
        gmul(y ^ lens, self.h)
    }

    /// Counter mode from block 2 (block 1 masks the tag).
    fn ctr(&self, nonce: &[u8; 12], data: &mut [u8]) {
        let mut counter = 2u32;
        for chunk in data.chunks_mut(64) {
            let mut ks = [0u8; 64];
            for b in 0..4 {
                ks[16 * b..16 * b + 12].copy_from_slice(nonce);
                ks[16 * b + 12..16 * b + 16].copy_from_slice(&counter.wrapping_add(b as u32).to_be_bytes());
            }
            self.aes.encrypt4(&mut ks);
            for (d, k) in chunk.iter_mut().zip(ks.iter()) {
                *d ^= *k;
            }
            counter = counter.wrapping_add(4);
        }
    }

    fn tag_mask(&self, nonce: &[u8; 12]) -> u128 {
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(nonce);
        j0[15] = 1;
        u128::from_be_bytes(self.aes.encrypt_block(&j0))
    }

    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
        self.ctr(nonce, data);
        (self.ghash(aad, data) ^ self.tag_mask(nonce)).to_be_bytes()
    }

    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], want: &[u8]) -> bool {
        let t = (self.ghash(aad, data) ^ self.tag_mask(nonce)).to_be_bytes();
        if !crate::sha2::ct_eq(&t, want) {
            return false;
        }
        self.ctr(nonce, data);
        true
    }
}
