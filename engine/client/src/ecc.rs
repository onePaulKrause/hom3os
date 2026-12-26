//! ECDSA signature checks on P-256 and P-384 (FIPS 186-4, SEC 1): certificates and TLS
//! handshakes signed with elliptic-curve keys. Jacobian coordinates in Montgomery form; public
//! values only (verification), so plain double-and-add with Shamir's trick.

use crate::bn::{self, Mont};
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve {
    P256,
    P384,
}

struct Params {
    p: &'static str,
    n: &'static str,
    b: &'static str,
    gx: &'static str,
    gy: &'static str,
}

const P256: Params = Params {
    p: "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
    n: "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
    b: "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    gx: "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
    gy: "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
};

const P384: Params = Params {
    p: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
    n: "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
    b: "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
    gx: "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
    gy: "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
};

impl Curve {
    fn params(self) -> &'static Params {
        match self {
            Curve::P256 => &P256,
            Curve::P384 => &P384,
        }
    }

    /// Bytes in a coordinate or scalar.
    pub fn size(self) -> usize {
        match self {
            Curve::P256 => 32,
            Curve::P384 => 48,
        }
    }
}

#[derive(Clone)]
struct Pt {
    x: Vec<u64>,
    y: Vec<u64>,
    z: Vec<u64>,
}

struct Ctx {
    f: Mont,
    k: usize,
}

impl Ctx {
    fn inf(&self) -> Pt {
        Pt { x: self.f.one(), y: self.f.one(), z: vec![0u64; self.k] }
    }

    fn dbl(&self, p: &Pt) -> Pt {
        if bn::is_zero(&p.z) {
            return p.clone();
        }
        let f = &self.f;
        let delta = f.mul(&p.z, &p.z);
        let gamma = f.mul(&p.y, &p.y);
        let beta = f.mul(&p.x, &gamma);
        let t1 = f.sub(&p.x, &delta);
        let t2 = f.add(&p.x, &delta);
        let t3 = f.mul(&t1, &t2);
        let alpha = f.add(&f.add(&t3, &t3), &t3);
        let beta2 = f.add(&beta, &beta);
        let beta4 = f.add(&beta2, &beta2);
        let beta8 = f.add(&beta4, &beta4);
        let x3 = f.sub(&f.mul(&alpha, &alpha), &beta8);
        let yz = f.add(&p.y, &p.z);
        let z3 = f.sub(&f.sub(&f.mul(&yz, &yz), &gamma), &delta);
        let g2 = f.mul(&gamma, &gamma);
        let g4 = f.add(&g2, &g2);
        let g8 = f.add(&g4, &g4);
        let g8b = f.add(&g8, &g8);
        let y3 = f.sub(&f.mul(&alpha, &f.sub(&beta4, &x3)), &g8b);
        Pt { x: x3, y: y3, z: z3 }
    }

    fn add(&self, p: &Pt, q: &Pt) -> Pt {
        if bn::is_zero(&p.z) {
            return q.clone();
        }
        if bn::is_zero(&q.z) {
            return p.clone();
        }
        let f = &self.f;
        let z1z1 = f.mul(&p.z, &p.z);
        let z2z2 = f.mul(&q.z, &q.z);
        let u1 = f.mul(&p.x, &z2z2);
        let u2 = f.mul(&q.x, &z1z1);
        let s1 = f.mul(&f.mul(&p.y, &q.z), &z2z2);
        let s2 = f.mul(&f.mul(&q.y, &p.z), &z1z1);
        let h = f.sub(&u2, &u1);
        let rr = f.sub(&s2, &s1);
        if bn::is_zero(&h) {
            if bn::is_zero(&rr) {
                return self.dbl(p);
            }
            return self.inf();
        }
        let h2 = f.add(&h, &h);
        let i = f.mul(&h2, &h2);
        let j = f.mul(&h, &i);
        let r = f.add(&rr, &rr);
        let v = f.mul(&u1, &i);
        let x3 = f.sub(&f.sub(&f.mul(&r, &r), &j), &f.add(&v, &v));
        let s1j = f.mul(&s1, &j);
        let y3 = f.sub(&f.mul(&r, &f.sub(&v, &x3)), &f.add(&s1j, &s1j));
        let zz = f.add(&p.z, &q.z);
        let z3 = f.mul(&f.sub(&f.sub(&f.mul(&zz, &zz), &z1z1), &z2z2), &h);
        Pt { x: x3, y: y3, z: z3 }
    }
}

fn hexlimbs(h: &str, k: usize) -> Vec<u64> {
    bn::from_be(&crate::sha2::unhex(h), k)
}

fn bit(a: &[u64], i: usize) -> bool {
    (a[i / 64] >> (i % 64)) & 1 == 1
}

/// The DER signature's r and s (INTEGERs in a SEQUENCE).
fn der_rs(sig: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut d = crate::der::Der::new(sig);
    let (tag, body) = d.read()?;
    if tag != 0x30 || !d.done() {
        return None;
    }
    let mut s = crate::der::Der::new(body);
    let r = s.integer()?;
    let ss = s.integer()?;
    if !s.done() {
        return None;
    }
    Some((r.to_vec(), ss.to_vec()))
}

/// Check a signature (DER r, s) over a message hash with a public key given as an
/// uncompressed point (0x04 || x || y).
pub fn verify(curve: Curve, point: &[u8], hash: &[u8], sig_der: &[u8]) -> bool {
    let (r, s) = match der_rs(sig_der) {
        Some(v) => v,
        None => return false,
    };
    verify_rs(curve, point, hash, &r, &s)
}

pub fn verify_rs(curve: Curve, point: &[u8], hash: &[u8], r_be: &[u8], s_be: &[u8]) -> bool {
    let pr = curve.params();
    let sz = curve.size();
    let k = sz / 8;
    if point.len() != 1 + 2 * sz || point[0] != 0x04 {
        return false;
    }
    let r_be = bn::strip(r_be);
    let s_be = bn::strip(s_be);
    if r_be.is_empty() || s_be.is_empty() || r_be.len() > sz || s_be.len() > sz {
        return false;
    }
    let p = hexlimbs(pr.p, k);
    let n = hexlimbs(pr.n, k);
    let r = bn::from_be(r_be, k);
    let s = bn::from_be(s_be, k);
    if bn::cmp(&r, &n) != Ordering::Less || bn::cmp(&s, &n) != Ordering::Less {
        return false;
    }
    let qx = bn::from_be(&point[1..1 + sz], k);
    let qy = bn::from_be(&point[1 + sz..], k);
    if bn::cmp(&qx, &p) != Ordering::Less || bn::cmp(&qy, &p) != Ordering::Less {
        return false;
    }
    let f = match Mont::new(p.clone()) {
        Some(m) => m,
        None => return false,
    };
    let nm = match Mont::new(n.clone()) {
        Some(m) => m,
        None => return false,
    };
    // the key is on the curve: y^2 = x^3 - 3x + b
    let xm = f.to(&qx);
    let ym = f.to(&qy);
    let bm = f.to(&hexlimbs(pr.b, k));
    let x3 = f.mul(&f.mul(&xm, &xm), &xm);
    let three_x = f.add(&f.add(&xm, &xm), &xm);
    let rhs = f.add(&f.sub(&x3, &three_x), &bm);
    if bn::cmp(&f.mul(&ym, &ym), &rhs) != Ordering::Equal {
        return false;
    }
    // e: the hash's leftmost bits, as many as n has, then mod n
    let take = hash.len().min(sz);
    let mut e = bn::from_be(&hash[..take], k);
    if bn::cmp(&e, &n) != Ordering::Less {
        bn::sub_in(&mut e, &n);
    }
    // w = s^-1 mod n (n prime: s^(n-2)); u1 = e w, u2 = r w
    let mut nm2 = n.clone();
    let mut two = vec![0u64; k];
    two[0] = 2;
    bn::sub_in(&mut nm2, &two);
    let wm = nm.pow(&nm.to(&s), &bn::to_be(&nm2, sz));
    let u1 = nm.back(&nm.mul(&nm.to(&e), &wm));
    let u2 = nm.back(&nm.mul(&nm.to(&r), &wm));
    let cx = Ctx { f, k };
    let one = cx.f.one();
    let g = Pt { x: cx.f.to(&hexlimbs(pr.gx, k)), y: cx.f.to(&hexlimbs(pr.gy, k)), z: one.clone() };
    let q = Pt { x: xm, y: ym, z: one };
    let gq = cx.add(&g, &q);
    let mut acc = cx.inf();
    for i in (0..64 * k).rev() {
        acc = cx.dbl(&acc);
        match (bit(&u1, i), bit(&u2, i)) {
            (true, true) => acc = cx.add(&acc, &gq),
            (true, false) => acc = cx.add(&acc, &g),
            (false, true) => acc = cx.add(&acc, &q),
            (false, false) => {}
        }
    }
    if bn::is_zero(&acc.z) {
        return false;
    }
    // affine x = X / Z^2, then mod n against r
    let mut pm2 = p.clone();
    bn::sub_in(&mut pm2, &two);
    let zinv = cx.f.pow(&acc.z, &bn::to_be(&pm2, sz));
    let zinv2 = cx.f.mul(&zinv, &zinv);
    let mut x = cx.f.back(&cx.f.mul(&acc.x, &zinv2));
    if bn::cmp(&x, &n) != Ordering::Less {
        bn::sub_in(&mut x, &n);
    }
    bn::cmp(&x, &r) == Ordering::Equal
}

// ---------------------------------------------------------------------------------------------
// ECDH on P-256 and P-384 (the key exchange a server may ask for instead of X25519): a
// Montgomery ladder over the complete addition formulas of Renes, Costello and Batina (2016,
// algorithm 4, a = -3), which have no special cases, so every step is the same work whatever
// the secret scalar; points swap by mask.

/// Homogeneous projective point (x = X/Z, y = Y/Z); the identity is (0 : 1 : 0).
struct Proj {
    x: Vec<u64>,
    y: Vec<u64>,
    z: Vec<u64>,
}

fn padd(f: &Mont, b: &[u64], p: &Proj, q: &Proj) -> Proj {
    let (x1, y1, z1) = (&p.x, &p.y, &p.z);
    let (x2, y2, z2) = (&q.x, &q.y, &q.z);
    let mut t0 = f.mul(x1, x2);
    let mut t1 = f.mul(y1, y2);
    let mut t2 = f.mul(z1, z2);
    let mut t3 = f.add(x1, y1);
    let mut t4 = f.add(x2, y2);
    t3 = f.mul(&t3, &t4);
    t4 = f.add(&t0, &t1);
    t3 = f.sub(&t3, &t4);
    t4 = f.add(y1, z1);
    let mut x3 = f.add(y2, z2);
    t4 = f.mul(&t4, &x3);
    x3 = f.add(&t1, &t2);
    t4 = f.sub(&t4, &x3);
    x3 = f.add(x1, z1);
    let mut y3 = f.add(x2, z2);
    x3 = f.mul(&x3, &y3);
    y3 = f.add(&t0, &t2);
    y3 = f.sub(&x3, &y3);
    let mut z3 = f.mul(b, &t2);
    x3 = f.sub(&y3, &z3);
    z3 = f.add(&x3, &x3);
    x3 = f.add(&x3, &z3);
    z3 = f.sub(&t1, &x3);
    x3 = f.add(&t1, &x3);
    y3 = f.mul(b, &y3);
    t1 = f.add(&t2, &t2);
    t2 = f.add(&t1, &t2);
    y3 = f.sub(&y3, &t2);
    y3 = f.sub(&y3, &t0);
    t1 = f.add(&y3, &y3);
    y3 = f.add(&t1, &y3);
    t1 = f.add(&t0, &t0);
    t0 = f.add(&t1, &t0);
    t0 = f.sub(&t0, &t2);
    t1 = f.mul(&t4, &y3);
    t2 = f.mul(&t0, &y3);
    y3 = f.mul(&x3, &z3);
    y3 = f.add(&y3, &t2);
    x3 = f.mul(&t3, &x3);
    x3 = f.sub(&x3, &t1);
    z3 = f.mul(&t4, &z3);
    t1 = f.mul(&t3, &t0);
    z3 = f.add(&z3, &t1);
    Proj { x: x3, y: y3, z: z3 }
}

fn pswap(a: &mut Proj, b: &mut Proj, bit: u64) {
    let m = 0u64.wrapping_sub(bit & 1);
    for (u, v) in [(&mut a.x, &mut b.x), (&mut a.y, &mut b.y), (&mut a.z, &mut b.z)] {
        for i in 0..u.len() {
            let t = m & (u[i] ^ v[i]);
            u[i] ^= t;
            v[i] ^= t;
        }
    }
}

/// k (big-endian, as many bytes as the curve's size) times the point (x, y); affine x and y.
fn ladder(curve: Curve, k_be: &[u8], px: &[u64], py: &[u64]) -> Option<(Vec<u64>, Vec<u64>)> {
    let pr = curve.params();
    let sz = curve.size();
    let kk = sz / 8;
    let f = Mont::new(hexlimbs(pr.p, kk))?;
    let b = f.to(&hexlimbs(pr.b, kk));
    let k = bn::from_be(k_be, kk);
    let one = f.one();
    let zero = vec![0u64; kk];
    let mut r0 = Proj { x: zero.clone(), y: one.clone(), z: zero.clone() };
    let mut r1 = Proj { x: f.to(px), y: f.to(py), z: one };
    for i in (0..64 * kk).rev() {
        let bit = (k[i / 64] >> (i % 64)) & 1;
        pswap(&mut r0, &mut r1, bit);
        r1 = padd(&f, &b, &r0, &r1);
        r0 = padd(&f, &b, &r0, &r0);
        pswap(&mut r0, &mut r1, bit);
    }
    if bn::is_zero(&r0.z) {
        return None;
    }
    let mut pm2 = hexlimbs(pr.p, kk);
    let mut two = vec![0u64; kk];
    two[0] = 2;
    bn::sub_in(&mut pm2, &two);
    let zi = f.pow(&r0.z, &bn::to_be(&pm2, sz));
    Some((f.back(&f.mul(&r0.x, &zi)), f.back(&f.mul(&r0.y, &zi))))
}

fn on_curve(curve: Curve, x: &[u64], y: &[u64]) -> bool {
    let pr = curve.params();
    let kk = curve.size() / 8;
    let p = hexlimbs(pr.p, kk);
    if bn::cmp(x, &p) != Ordering::Less || bn::cmp(y, &p) != Ordering::Less {
        return false;
    }
    let f = match Mont::new(p) {
        Some(m) => m,
        None => return false,
    };
    let (xm, ym, bm) = (f.to(x), f.to(y), f.to(&hexlimbs(pr.b, kk)));
    let x3 = f.mul(&f.mul(&xm, &xm), &xm);
    let three_x = f.add(&f.add(&xm, &xm), &xm);
    let rhs = f.add(&f.sub(&x3, &three_x), &bm);
    bn::cmp(&f.mul(&ym, &ym), &rhs) == Ordering::Equal
}

/// A key pair from random bytes: (scalar, uncompressed public point). The scalar is below n
/// and not zero (else None: ask again with fresh bytes).
pub fn keypair(curve: Curve, rnd: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let pr = curve.params();
    let sz = curve.size();
    let kk = sz / 8;
    if rnd.len() < sz {
        return None;
    }
    let k = bn::from_be(&rnd[..sz], kk);
    let n = hexlimbs(pr.n, kk);
    if bn::is_zero(&k) || bn::cmp(&k, &n) != Ordering::Less {
        return None;
    }
    let (x, y) = ladder(curve, &rnd[..sz], &hexlimbs(pr.gx, kk), &hexlimbs(pr.gy, kk))?;
    let mut pt = vec![4u8];
    pt.extend_from_slice(&bn::to_be(&x, sz));
    pt.extend_from_slice(&bn::to_be(&y, sz));
    Some((rnd[..sz].to_vec(), pt))
}

/// The shared secret (the x coordinate) with a peer's uncompressed point, which must be on
/// the curve; None for anything else.
pub fn shared(curve: Curve, scalar: &[u8], peer: &[u8]) -> Option<Vec<u8>> {
    let sz = curve.size();
    let kk = sz / 8;
    if peer.len() != 1 + 2 * sz || peer[0] != 4 {
        return None;
    }
    let x = bn::from_be(&peer[1..1 + sz], kk);
    let y = bn::from_be(&peer[1 + sz..], kk);
    if !on_curve(curve, &x, &y) {
        return None;
    }
    let (sx, _) = ladder(curve, scalar, &x, &y)?;
    Some(bn::to_be(&sx, sz))
}

/// For the checks: k times G by the Jacobian double-and-add the signature checks use, and by
/// the ladder; the two x coordinates must agree.
pub fn ladder_agrees(curve: Curve, k_be: &[u8]) -> bool {
    let pr = curve.params();
    let sz = curve.size();
    let kk = sz / 8;
    let f = match Mont::new(hexlimbs(pr.p, kk)) {
        Some(m) => m,
        None => return false,
    };
    let cx = Ctx { f, k: kk };
    let one = cx.f.one();
    let g = Pt { x: cx.f.to(&hexlimbs(pr.gx, kk)), y: cx.f.to(&hexlimbs(pr.gy, kk)), z: one };
    let k = bn::from_be(k_be, kk);
    let mut acc = cx.inf();
    for i in (0..64 * kk).rev() {
        acc = cx.dbl(&acc);
        if bit(&k, i) {
            acc = cx.add(&acc, &g);
        }
    }
    let mut pm2 = hexlimbs(pr.p, kk);
    let mut two = vec![0u64; kk];
    two[0] = 2;
    bn::sub_in(&mut pm2, &two);
    let zi = cx.f.pow(&acc.z, &bn::to_be(&pm2, sz));
    let jx = cx.f.back(&cx.f.mul(&acc.x, &cx.f.mul(&zi, &zi)));
    match ladder(curve, k_be, &hexlimbs(pr.gx, kk), &hexlimbs(pr.gy, kk)) {
        Some((lx, _)) => bn::cmp(&lx, &jx) == Ordering::Equal,
        None => false,
    }
}
