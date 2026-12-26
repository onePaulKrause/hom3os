//! Big numbers: little-endian 64-bit limbs and Montgomery multiplication (CIOS) modulo an odd
//! number. Signature checks pass public values through here; the elliptic-curve key exchange
//! passes its secret scalar's work through mul, add and sub, so those three choose their
//! results by mask, never by branching on the numbers.

use std::cmp::Ordering;

pub fn from_be(b: &[u8], k: usize) -> Vec<u64> {
    let mut out = vec![0u64; k];
    for (i, byte) in b.iter().rev().enumerate() {
        if i / 8 < k {
            out[i / 8] |= (*byte as u64) << (8 * (i % 8));
        }
    }
    out
}

pub fn to_be(a: &[u64], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    for i in 0..len {
        let limb = i / 8;
        if limb < a.len() {
            out[len - 1 - i] = (a[limb] >> (8 * (i % 8))) as u8;
        }
    }
    out
}

/// The number's bytes without leading zeros.
pub fn strip(b: &[u8]) -> &[u8] {
    let mut i = 0;
    while i < b.len() && b[i] == 0 {
        i += 1;
    }
    &b[i..]
}

pub fn bits(b: &[u8]) -> usize {
    let s = strip(b);
    if s.is_empty() {
        return 0;
    }
    8 * (s.len() - 1) + (8 - s[0].leading_zeros() as usize)
}

pub fn cmp(a: &[u64], b: &[u64]) -> Ordering {
    for i in (0..a.len().max(b.len())).rev() {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x.cmp(&y);
        }
    }
    Ordering::Equal
}

pub fn is_zero(a: &[u64]) -> bool {
    a.iter().all(|x| *x == 0)
}

/// a -= b (same length); the borrow out.
pub fn sub_in(a: &mut [u64], b: &[u64]) -> u64 {
    let mut borrow = 0u64;
    for i in 0..a.len() {
        let (x, b1) = a[i].overflowing_sub(b[i]);
        let (y, b2) = x.overflowing_sub(borrow);
        a[i] = y;
        borrow = (b1 | b2) as u64;
    }
    borrow
}

/// a += b (same length); the carry out.
pub fn add_in(a: &mut [u64], b: &[u64]) -> u64 {
    let mut c = 0u64;
    for i in 0..a.len() {
        let (x, c1) = a[i].overflowing_add(b[i]);
        let (y, c2) = x.overflowing_add(c);
        a[i] = y;
        c = (c1 | c2) as u64;
    }
    c
}

/// a = b where take is 1, unchanged where 0, by mask.
pub fn select(a: &mut [u64], b: &[u64], take: u64) {
    let m = 0u64.wrapping_sub(take & 1);
    for i in 0..a.len() {
        a[i] = (a[i] & !m) | (b[i] & m);
    }
}

pub struct Mont {
    pub n: Vec<u64>,
    pub k: usize,
    n0: u64,
    rr: Vec<u64>,
}

impl Mont {
    /// An odd modulus (limbs, the top one not zero).
    pub fn new(n: Vec<u64>) -> Option<Mont> {
        let k = n.len();
        if k == 0 || n[0] & 1 == 0 || n[k - 1] == 0 {
            return None;
        }
        // n0 = -n^-1 mod 2^64 by Newton's iteration
        let mut x = 1u64;
        for _ in 0..7 {
            x = x.wrapping_mul(2u64.wrapping_sub(n[0].wrapping_mul(x)));
        }
        let n0 = x.wrapping_neg();
        // R^2 mod n: 1 doubled 128k times
        let mut r = vec![0u64; k];
        r[0] = 1;
        for _ in 0..(128 * k) {
            let mut c = 0u64;
            for limb in r.iter_mut() {
                let top = *limb >> 63;
                *limb = (*limb << 1) | c;
                c = top;
            }
            if c == 1 || cmp(&r, &n) != Ordering::Less {
                sub_in(&mut r, &n);
            }
        }
        Some(Mont { n, k, n0, rr: r })
    }

    /// a * b / R mod n (a, b below n).
    pub fn mul(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let k = self.k;
        let mut t = vec![0u64; k + 2];
        for i in 0..k {
            let mut c: u128 = 0;
            for j in 0..k {
                let s = t[j] as u128 + (a[j] as u128) * (b[i] as u128) + c;
                t[j] = s as u64;
                c = s >> 64;
            }
            let s = t[k] as u128 + c;
            t[k] = s as u64;
            t[k + 1] = (s >> 64) as u64;
            let m = t[0].wrapping_mul(self.n0);
            let s = t[0] as u128 + (m as u128) * (self.n[0] as u128);
            let mut c = s >> 64;
            for j in 1..k {
                let s = t[j] as u128 + (m as u128) * (self.n[j] as u128) + c;
                t[j - 1] = s as u64;
                c = s >> 64;
            }
            let s = t[k] as u128 + c;
            t[k - 1] = s as u64;
            let s2 = t[k + 1] as u128 + (s >> 64);
            t[k] = s2 as u64;
            t[k + 1] = 0;
        }
        let mut r: Vec<u64> = t[..k].to_vec();
        let mut d = r.clone();
        let borrow = sub_in(&mut d, &self.n);
        let over = ((t[k] | t[k].wrapping_neg()) >> 63) & 1;
        select(&mut r, &d, over | (1 ^ borrow));
        r
    }

    pub fn to(&self, a: &[u64]) -> Vec<u64> {
        self.mul(a, &self.rr)
    }

    pub fn back(&self, a: &[u64]) -> Vec<u64> {
        let mut one = vec![0u64; self.k];
        one[0] = 1;
        self.mul(a, &one)
    }

    /// R mod n: one in Montgomery form.
    pub fn one(&self) -> Vec<u64> {
        let mut one = vec![0u64; self.k];
        one[0] = 1;
        self.to(&one)
    }

    /// base^exp, base and result in Montgomery form; exp big-endian bytes.
    pub fn pow(&self, base: &[u64], exp: &[u8]) -> Vec<u64> {
        let mut r = self.one();
        for byte in exp.iter() {
            for i in (0..8).rev() {
                r = self.mul(&r, &r);
                if (byte >> i) & 1 == 1 {
                    r = self.mul(&r, base);
                }
            }
        }
        r
    }

    pub fn add(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let mut r = a.to_vec();
        let c = add_in(&mut r, b);
        let mut d = r.clone();
        let borrow = sub_in(&mut d, &self.n);
        select(&mut r, &d, c | (1 ^ borrow));
        r
    }

    pub fn sub(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let mut r = a.to_vec();
        let borrow = sub_in(&mut r, b);
        let mut d = r.clone();
        add_in(&mut d, &self.n);
        select(&mut r, &d, borrow);
        r
    }
}
