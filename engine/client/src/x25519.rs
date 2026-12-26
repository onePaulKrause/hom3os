//! X25519 (RFC 7748): the key exchange of the engine's TLS. Field elements mod 2^255 - 19 in five
//! 51-bit limbs; the Montgomery ladder swaps by mask, so the time taken never depends on the key.

type Fe = [u64; 5];
const MASK: u64 = (1u64 << 51) - 1;

fn load8(b: &[u8], i: usize) -> u64 {
    let mut x = [0u8; 8];
    x.copy_from_slice(&b[i..i + 8]);
    u64::from_le_bytes(x)
}

fn from_bytes(b: &[u8; 32]) -> Fe {
    [
        load8(b, 0) & MASK,
        (load8(b, 6) >> 3) & MASK,
        (load8(b, 12) >> 6) & MASK,
        (load8(b, 19) >> 1) & MASK,
        (load8(b, 24) >> 12) & MASK,
    ]
}

fn carry(h: &mut Fe) {
    for i in 0..4 {
        h[i + 1] += h[i] >> 51;
        h[i] &= MASK;
    }
    h[0] += 19 * (h[4] >> 51);
    h[4] &= MASK;
    h[1] += h[0] >> 51;
    h[0] &= MASK;
}

const P_WORDS: [u64; 4] = [0xffff_ffff_ffff_ffed, 0xffff_ffff_ffff_ffff, 0xffff_ffff_ffff_ffff, 0x7fff_ffff_ffff_ffff];

fn to_bytes(h: &Fe) -> [u8; 32] {
    let mut t = *h;
    carry(&mut t);
    carry(&mut t);
    // the exact value as four 64-bit words (it is below 2^255 + 2^103, less than 2p)
    let mut w = [0u64; 4];
    let mut acc: u128 = 0;
    let mut bits = 0usize;
    let mut k = 0usize;
    for limb in t.iter() {
        acc += (*limb as u128) << bits;
        bits += 51;
        while bits >= 64 && k < 4 {
            w[k] = acc as u64;
            acc >>= 64;
            bits -= 64;
            k += 1;
        }
    }
    while k < 4 {
        w[k] = acc as u64;
        acc >>= 64;
        k += 1;
    }
    // subtract p where the value reaches it, by mask
    for _ in 0..2 {
        let mut d = [0u64; 4];
        let mut borrow = 0u64;
        for i in 0..4 {
            let (x, b1) = w[i].overflowing_sub(P_WORDS[i]);
            let (y, b2) = x.overflowing_sub(borrow);
            d[i] = y;
            borrow = (b1 | b2) as u64;
        }
        let m = 0u64.wrapping_sub(1 - borrow);
        for i in 0..4 {
            w[i] = (d[i] & m) | (w[i] & !m);
        }
    }
    let mut out = [0u8; 32];
    for i in 0..4 {
        out[8 * i..8 * i + 8].copy_from_slice(&w[i].to_le_bytes());
    }
    out
}

fn add(a: &Fe, b: &Fe) -> Fe {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3], a[4] + b[4]]
}

fn sub(a: &Fe, b: &Fe) -> Fe {
    // a + 2p - b keeps every limb positive
    let mut h = [
        a[0] + 0xfffffffffffda - b[0],
        a[1] + 0xffffffffffffe - b[1],
        a[2] + 0xffffffffffffe - b[2],
        a[3] + 0xffffffffffffe - b[3],
        a[4] + 0xffffffffffffe - b[4],
    ];
    carry(&mut h);
    h
}

fn mul(f: &Fe, g: &Fe) -> Fe {
    let (f0, f1, f2, f3, f4) = (f[0] as u128, f[1] as u128, f[2] as u128, f[3] as u128, f[4] as u128);
    let (g0, g1, g2, g3, g4) = (g[0] as u128, g[1] as u128, g[2] as u128, g[3] as u128, g[4] as u128);
    let (g1_19, g2_19, g3_19, g4_19) = (g1 * 19, g2 * 19, g3 * 19, g4 * 19);
    let r0 = f0 * g0 + f1 * g4_19 + f2 * g3_19 + f3 * g2_19 + f4 * g1_19;
    let mut r1 = f0 * g1 + f1 * g0 + f2 * g4_19 + f3 * g3_19 + f4 * g2_19;
    let mut r2 = f0 * g2 + f1 * g1 + f2 * g0 + f3 * g4_19 + f4 * g3_19;
    let mut r3 = f0 * g3 + f1 * g2 + f2 * g1 + f3 * g0 + f4 * g4_19;
    let mut r4 = f0 * g4 + f1 * g3 + f2 * g2 + f3 * g1 + f4 * g0;
    let m = MASK as u128;
    r1 += r0 >> 51;
    let mut h0 = (r0 & m) as u64;
    r2 += r1 >> 51;
    let h1 = (r1 & m) as u64;
    r3 += r2 >> 51;
    let h2 = (r2 & m) as u64;
    r4 += r3 >> 51;
    let h3 = (r3 & m) as u64;
    let c = (r4 >> 51) as u64;
    let h4 = (r4 & m) as u64;
    h0 += c * 19;
    let mut out = [h0, h1, h2, h3, h4];
    out[1] += out[0] >> 51;
    out[0] &= MASK;
    out
}

fn sq(f: &Fe) -> Fe {
    mul(f, f)
}

fn mul_small(f: &Fe, k: u64) -> Fe {
    let mut r = [0u128; 5];
    for i in 0..5 {
        r[i] = f[i] as u128 * k as u128;
    }
    let m = MASK as u128;
    let mut h = [0u64; 5];
    let mut c: u128 = 0;
    for i in 0..5 {
        let v = r[i] + c;
        h[i] = (v & m) as u64;
        c = v >> 51;
    }
    h[0] += (c as u64) * 19;
    h[1] += h[0] >> 51;
    h[0] &= MASK;
    h
}

/// z^(p - 2): the exponent is public, so the steps are the same for every z.
fn invert(z: &Fe) -> Fe {
    // p - 2 = 2^255 - 21: bits 254..5 set, then 0b01011
    let mut r: Fe = [1, 0, 0, 0, 0];
    for i in (0..255).rev() {
        r = sq(&r);
        let bit = if i >= 5 { 1 } else { (0b01011u32 >> i) & 1 };
        if bit == 1 {
            r = mul(&r, z);
        }
    }
    r
}

fn cswap(a: &mut Fe, b: &mut Fe, swap: u64) {
    let m = 0u64.wrapping_sub(swap);
    for i in 0..5 {
        let t = m & (a[i] ^ b[i]);
        a[i] ^= t;
        b[i] ^= t;
    }
}

/// The X25519 function: scalar k (clamped here) times the point with u-coordinate u.
pub fn x25519(k: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
    let mut e = *k;
    e[0] &= 248;
    e[31] &= 127;
    e[31] |= 64;
    let x1 = from_bytes(u);
    let mut x2: Fe = [1, 0, 0, 0, 0];
    let mut z2: Fe = [0; 5];
    let mut x3 = x1;
    let mut z3: Fe = [1, 0, 0, 0, 0];
    let mut swap = 0u64;
    for t in (0..255).rev() {
        let kt = ((e[t / 8] >> (t % 8)) & 1) as u64;
        swap ^= kt;
        cswap(&mut x2, &mut x3, swap);
        cswap(&mut z2, &mut z3, swap);
        swap = kt;
        let a = add(&x2, &z2);
        let aa = sq(&a);
        let b = sub(&x2, &z2);
        let bb = sq(&b);
        let ee = sub(&aa, &bb);
        let c = add(&x3, &z3);
        let d = sub(&x3, &z3);
        let da = mul(&d, &a);
        let cb = mul(&c, &b);
        x3 = sq(&add(&da, &cb));
        z3 = mul(&x1, &sq(&sub(&da, &cb)));
        x2 = mul(&aa, &bb);
        z2 = mul(&ee, &add(&aa, &mul_small(&ee, 121665)));
    }
    cswap(&mut x2, &mut x3, swap);
    cswap(&mut z2, &mut z3, swap);
    to_bytes(&mul(&x2, &invert(&z2)))
}

pub const BASE: [u8; 32] = {
    let mut b = [0u8; 32];
    b[0] = 9;
    b
};

pub fn public_key(k: &[u8; 32]) -> [u8; 32] {
    x25519(k, &BASE)
}
