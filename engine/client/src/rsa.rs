//! RSA signature checks (RFC 8017): PKCS #1 v1.5 (certificates, TLS 1.2) and PSS (TLS 1.3's
//! rsa_pss_rsae_*). Public-key operations only; the engine never holds an RSA private key.

use crate::bn::{self, Mont};
use crate::sha2::{self, Alg};

pub const MIN_BITS: usize = 2048;
pub const MAX_BITS: usize = 8192;

/// sig^e mod n as big-endian bytes the length of n, or None when the numbers are unusable.
fn public_op(n_be: &[u8], e_be: &[u8], sig: &[u8]) -> Option<Vec<u8>> {
    let n_be = bn::strip(n_be);
    let e_be = bn::strip(e_be);
    let nbits = bn::bits(n_be);
    if !(MIN_BITS..=MAX_BITS).contains(&nbits) || e_be.is_empty() || e_be.len() > 8 {
        return None;
    }
    let klen = n_be.len();
    if sig.len() > klen {
        return None;
    }
    let k = klen.div_ceil(8);
    let n = bn::from_be(n_be, k);
    let s = bn::from_be(sig, k);
    if bn::cmp(&s, &n) != std::cmp::Ordering::Less {
        return None;
    }
    let m = Mont::new(n)?;
    let r = m.back(&m.pow(&m.to(&s), e_be));
    Some(bn::to_be(&r, klen))
}

fn digest_info(alg: Alg) -> &'static [u8] {
    match alg {
        Alg::Sha256 => &[0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20],
        Alg::Sha384 => &[0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05, 0x00, 0x04, 0x30],
        Alg::Sha512 => &[0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03, 0x05, 0x00, 0x04, 0x40],
    }
}

/// RSASSA-PKCS1-v1_5: the whole encoded block must be exactly what the hash makes.
pub fn verify_pkcs1(n_be: &[u8], e_be: &[u8], alg: Alg, msg: &[u8], sig: &[u8]) -> bool {
    let em = match public_op(n_be, e_be, sig) {
        Some(v) => v,
        None => return false,
    };
    let h = sha2::hash(alg, msg);
    let di = digest_info(alg);
    let tlen = di.len() + h.len();
    if em.len() < tlen + 11 {
        return false;
    }
    let mut want = vec![0x00u8, 0x01];
    want.resize(em.len() - tlen - 1, 0xff);
    want.push(0x00);
    want.extend_from_slice(di);
    want.extend_from_slice(&h);
    sha2::ct_eq(&em, &want)
}

fn mgf1(alg: Alg, seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 64);
    let mut c = 0u32;
    while out.len() < len {
        let mut h = sha2::Hasher::new(alg);
        h.update(seed);
        h.update(&c.to_be_bytes());
        out.extend_from_slice(&h.digest());
        c += 1;
    }
    out.truncate(len);
    out
}

/// RSASSA-PSS with MGF1 on the same hash and a salt as long as the hash (TLS's rule).
pub fn verify_pss(n_be: &[u8], e_be: &[u8], alg: Alg, msg: &[u8], sig: &[u8]) -> bool {
    let em_full = match public_op(n_be, e_be, sig) {
        Some(v) => v,
        None => return false,
    };
    let mod_bits = bn::bits(n_be);
    let em_bits = mod_bits - 1;
    let em_len = em_bits.div_ceil(8);
    if em_full.len() < em_len || em_full[..em_full.len() - em_len].iter().any(|b| *b != 0) {
        return false;
    }
    let em = &em_full[em_full.len() - em_len..];
    let hlen = alg.size();
    let slen = hlen;
    if em_len < hlen + slen + 2 || em[em_len - 1] != 0xbc {
        return false;
    }
    let db_len = em_len - hlen - 1;
    let masked = &em[..db_len];
    let hh = &em[db_len..db_len + hlen];
    let top_bits = 8 * em_len - em_bits;
    if top_bits > 0 && (masked[0] >> (8 - top_bits)) != 0 {
        return false;
    }
    let mask = mgf1(alg, hh, db_len);
    let mut db: Vec<u8> = masked.iter().zip(mask.iter()).map(|(a, b)| a ^ b).collect();
    if top_bits > 0 {
        db[0] &= 0xff >> top_bits;
    }
    let ps = db_len - slen - 1;
    if db[..ps].iter().any(|b| *b != 0) || db[ps] != 0x01 {
        return false;
    }
    let salt = &db[db_len - slen..];
    let mh = sha2::hash(alg, msg);
    let mut h = sha2::Hasher::new(alg);
    h.update(&[0u8; 8]);
    h.update(&mh);
    h.update(salt);
    sha2::ct_eq(&h.digest(), hh)
}
