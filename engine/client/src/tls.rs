//! The engine's own TLS client: TLS 1.3 (RFC 8446) and TLS 1.2 (RFC 5246) with ECDHE (X25519,
//! else P-256 or P-384) and AEAD ciphers only (ChaCha20-Poly1305 asked for first, AES-GCM), certificates checked by
//! cert.rs. The bytes leave the engine encrypted: whatever carries them to the internet (the
//! network box) never sees a page. No session resumption, no 0-RTT, no renegotiation.

use crate::cert::{self, Cert};
use crate::sha2::{self, Alg};
use std::io::{self, Read, Write};

pub const TLS13_CHACHA: u16 = 0x1303;
pub const TLS13_AES128: u16 = 0x1301;
pub const TLS13_AES256: u16 = 0x1302;
pub const ECDHE_ECDSA_CHACHA: u16 = 0xcca9;
pub const ECDHE_RSA_CHACHA: u16 = 0xcca8;
pub const ECDHE_ECDSA_AES128: u16 = 0xc02b;
pub const ECDHE_RSA_AES128: u16 = 0xc02f;
pub const ECDHE_ECDSA_AES256: u16 = 0xc02c;
pub const ECDHE_RSA_AES256: u16 = 0xc030;

/// What the engine offers, in its order of preference.
pub const SUITES: [u16; 9] = [
    TLS13_CHACHA,
    TLS13_AES128,
    TLS13_AES256,
    ECDHE_ECDSA_CHACHA,
    ECDHE_RSA_CHACHA,
    ECDHE_ECDSA_AES128,
    ECDHE_RSA_AES128,
    ECDHE_ECDSA_AES256,
    ECDHE_RSA_AES256,
];

const SIG_SCHEMES: [u16; 9] = [0x0403, 0x0503, 0x0804, 0x0805, 0x0806, 0x0401, 0x0501, 0x0601, 0x0603];
const X25519: u16 = 0x001d;
const SECP256R1: u16 = 0x0017;
const SECP384R1: u16 = 0x0018;
/// The key exchange groups offered, X25519 first (the first ClientHello carries its key share).
pub const GROUPS: [u16; 3] = [X25519, SECP256R1, SECP384R1];

fn group_name(g: u16) -> &'static str {
    match g {
        X25519 => "X25519",
        SECP256R1 => "P-256",
        SECP384R1 => "P-384",
        _ => "?",
    }
}

/// One side's ephemeral key for a group.
enum Share {
    X(u16, [u8; 32], [u8; 32]),
    Nist(u16, crate::ecc::Curve, Vec<u8>, Vec<u8>),
}

impl Share {
    fn new(group: u16) -> Result<Share, String> {
        match group {
            X25519 => {
                let r = random(32)?;
                let mut k = [0u8; 32];
                k.copy_from_slice(&r);
                Ok(Share::X(group, k, crate::x25519::public_key(&k)))
            }
            SECP256R1 | SECP384R1 => {
                let curve = if group == SECP256R1 { crate::ecc::Curve::P256 } else { crate::ecc::Curve::P384 };
                for _ in 0..8 {
                    if let Some((k, p)) = crate::ecc::keypair(curve, &random(curve.size())?) {
                        return Ok(Share::Nist(group, curve, k, p));
                    }
                }
                Err("no usable key from the random source".to_string())
            }
            _ => Err(format!("the engine does not offer key exchange group {:04x}", group)),
        }
    }

    fn group(&self) -> u16 {
        match self {
            Share::X(g, _, _) | Share::Nist(g, _, _, _) => *g,
        }
    }

    fn public(&self) -> Vec<u8> {
        match self {
            Share::X(_, _, p) => p.to_vec(),
            Share::Nist(_, _, _, p) => p.clone(),
        }
    }

    /// The shared secret with the peer's key, refused when degenerate.
    fn agree(&self, peer: &[u8]) -> Result<Vec<u8>, String> {
        let out = match self {
            Share::X(_, k, _) => {
                if peer.len() != 32 {
                    return Err("the site's key share has the wrong size".to_string());
                }
                let mut p = [0u8; 32];
                p.copy_from_slice(peer);
                Some(crate::x25519::x25519(k, &p).to_vec())
            }
            Share::Nist(_, c, k, _) => crate::ecc::shared(*c, k, peer),
        };
        match out {
            Some(v) if v.iter().any(|b| *b != 0) => Ok(v),
            _ => Err("the site's key share is not a usable key".to_string()),
        }
    }
}
const HRR_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07,
    0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];
const MAX_CIPHERTEXT: usize = 16384 + 2048;
const MAX_HANDSHAKE_MSG: usize = 256 * 1024;

pub fn suite_name(s: u16) -> &'static str {
    match s {
        TLS13_CHACHA => "TLS_CHACHA20_POLY1305_SHA256",
        TLS13_AES128 => "TLS_AES_128_GCM_SHA256",
        TLS13_AES256 => "TLS_AES_256_GCM_SHA384",
        ECDHE_ECDSA_CHACHA => "ECDHE-ECDSA-CHACHA20-POLY1305",
        ECDHE_RSA_CHACHA => "ECDHE-RSA-CHACHA20-POLY1305",
        ECDHE_ECDSA_AES128 => "ECDHE-ECDSA-AES128-GCM-SHA256",
        ECDHE_RSA_AES128 => "ECDHE-RSA-AES128-GCM-SHA256",
        ECDHE_ECDSA_AES256 => "ECDHE-ECDSA-AES256-GCM-SHA384",
        ECDHE_RSA_AES256 => "ECDHE-RSA-AES256-GCM-SHA384",
        _ => "?",
    }
}

fn alert_name(d: u8) -> &'static str {
    match d {
        0 => "close_notify",
        10 => "unexpected_message",
        20 => "bad_record_mac",
        40 => "handshake_failure",
        42 => "bad_certificate",
        43 => "unsupported_certificate",
        47 => "illegal_parameter",
        48 => "unknown_ca",
        50 => "decode_error",
        51 => "decrypt_error",
        70 => "protocol_version",
        71 => "insufficient_security",
        80 => "internal_error",
        86 => "inappropriate_fallback",
        90 => "user_canceled",
        109 => "missing_extension",
        110 => "unsupported_extension",
        112 => "unrecognized_name",
        116 => "certificate_required",
        120 => "no_application_protocol",
        _ => "alert",
    }
}

/// Bytes from the device's random source (the hardware's, through the kernel), each block
/// mixed through SHA-256 with a second source: the jitter of this processor's own timing. Both
/// must be weak for a key to be guessed.
pub fn random(n: usize) -> Result<Vec<u8>, String> {
    let mut f = std::fs::File::open("/dev/urandom").map_err(|e| format!("no random numbers on this device (/dev/urandom: {})", e))?;
    let mut b = vec![0u8; n];
    f.read_exact(&mut b).map_err(|e| format!("no random numbers on this device (/dev/urandom: {})", e))?;
    let jit = jitter();
    for (k, chunk) in b.chunks_mut(32).enumerate() {
        let mut m = Vec::with_capacity(chunk.len() + jit.len() + 8);
        m.extend_from_slice(chunk);
        m.extend_from_slice(&jit);
        m.extend_from_slice(&(k as u64).to_le_bytes());
        let h = crate::sha2::hash(crate::sha2::Alg::Sha256, &m);
        for (o, x) in chunk.iter_mut().zip(h.iter()) {
            *o ^= *x;
        }
    }
    Ok(b)
}

/// The jitter of the processor's timing: how long a little work takes, many times over (the
/// low bits vary with caches, interrupts and the clock), with the time itself.
fn jitter() -> Vec<u8> {
    let t0 = std::time::Instant::now();
    let mut out = Vec::with_capacity(8 * 64 + 16);
    let mut acc: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut last = t0.elapsed().as_nanos() as u64;
    for i in 0..64u64 {
        // a little work whose length the processor decides
        for j in 0..(17 + (acc & 31)) {
            acc = acc.rotate_left(7) ^ j.wrapping_mul(0x2545_f491_4f6c_dd1d) ^ i;
        }
        let now = t0.elapsed().as_nanos() as u64;
        out.extend_from_slice(&(now.wrapping_sub(last) ^ acc).to_le_bytes());
        last = now;
    }
    if let Ok(d) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        out.extend_from_slice(&d.as_nanos().to_le_bytes());
    }
    out
}

enum Aead {
    Chacha([u8; 32]),
    Gcm(Box<crate::aes::Gcm>),
}

/// A secret's bytes zeroed (the optimizer is told they are read after, so the zeroing stays).
pub fn wipe(b: &mut [u8]) {
    for x in b.iter_mut() {
        *x = 0;
    }
    std::hint::black_box(&*b);
}

// a connection's keys are zeroed as they go (an AES key schedule zeroes itself, aes.rs)
impl Drop for Aead {
    fn drop(&mut self) {
        if let Aead::Chacha(k) = self {
            wipe(k);
        }
    }
}

struct Keys {
    aead: Aead,
    iv: Vec<u8>,
    seq: u64,
    /// TLS 1.2 with AES-GCM: a 4-byte salt and an explicit 8-byte nonce in each record
    explicit: bool,
    tls13: bool,
}

impl Drop for Keys {
    fn drop(&mut self) {
        wipe(&mut self.iv);
    }
}

impl Keys {
    fn new(suite: u16, key: &[u8], iv: &[u8], tls13: bool) -> Result<Keys, String> {
        let aead = match suite {
            TLS13_CHACHA | ECDHE_ECDSA_CHACHA | ECDHE_RSA_CHACHA => {
                let mut k = [0u8; 32];
                k.copy_from_slice(key);
                Aead::Chacha(k)
            }
            _ => Aead::Gcm(Box::new(crate::aes::Gcm::new(key).ok_or("bad key length")?)),
        };
        let explicit = !tls13 && matches!(aead, Aead::Gcm(_));
        Ok(Keys { aead, iv: iv.to_vec(), seq: 0, explicit, tls13 })
    }

    fn nonce(&self, explicit_part: Option<&[u8]>) -> [u8; 12] {
        let mut n = [0u8; 12];
        if self.explicit {
            n[..4].copy_from_slice(&self.iv[..4]);
            match explicit_part {
                Some(e) => n[4..].copy_from_slice(e),
                None => n[4..].copy_from_slice(&self.seq.to_be_bytes()),
            }
        } else {
            n.copy_from_slice(&self.iv[..12]);
            let s = self.seq.to_be_bytes();
            for i in 0..8 {
                n[4 + i] ^= s[i];
            }
        }
        n
    }

    fn seal(&mut self, ctype: u8, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 40);
        if self.tls13 {
            let mut inner = data.to_vec();
            inner.push(ctype);
            let len = inner.len() + 16;
            let hdr = [23u8, 3, 3, (len >> 8) as u8, len as u8];
            let nonce = self.nonce(None);
            let tag = match &self.aead {
                Aead::Chacha(k) => crate::chacha::seal(k, &nonce, &hdr, &mut inner),
                Aead::Gcm(g) => g.seal(&nonce, &hdr, &mut inner),
            };
            out.extend_from_slice(&hdr);
            out.extend_from_slice(&inner);
            out.extend_from_slice(&tag);
        } else {
            let mut aad = self.seq.to_be_bytes().to_vec();
            aad.extend_from_slice(&[ctype, 3, 3, (data.len() >> 8) as u8, data.len() as u8]);
            let nonce = self.nonce(None);
            let mut body = data.to_vec();
            let tag = match &self.aead {
                Aead::Chacha(k) => crate::chacha::seal(k, &nonce, &aad, &mut body),
                Aead::Gcm(g) => g.seal(&nonce, &aad, &mut body),
            };
            let len = body.len() + 16 + if self.explicit { 8 } else { 0 };
            out.extend_from_slice(&[ctype, 3, 3, (len >> 8) as u8, len as u8]);
            if self.explicit {
                out.extend_from_slice(&self.seq.to_be_bytes());
            }
            out.extend_from_slice(&body);
            out.extend_from_slice(&tag);
        }
        self.seq += 1;
        out
    }

    /// A record's body (after its header) back to (content type, plaintext).
    fn open(&mut self, hdr: &[u8; 5], body: &[u8]) -> Result<(u8, Vec<u8>), String> {
        if body.len() < 16 {
            return Err("a record too short to be real".to_string());
        }
        let r = if self.tls13 {
            let nonce = self.nonce(None);
            let mut data = body[..body.len() - 16].to_vec();
            let ok = match &self.aead {
                Aead::Chacha(k) => crate::chacha::open(k, &nonce, hdr, &mut data, &body[body.len() - 16..]),
                Aead::Gcm(g) => g.open(&nonce, hdr, &mut data, &body[body.len() - 16..]),
            };
            if !ok {
                return Err("a record failed its integrity check (bad_record_mac)".to_string());
            }
            while data.last() == Some(&0) {
                data.pop();
            }
            let t = data.pop().ok_or("an empty record")?;
            (t, data)
        } else {
            let (explicit, ct) = if self.explicit {
                if body.len() < 24 {
                    return Err("a record too short to be real".to_string());
                }
                (Some(&body[..8]), &body[8..])
            } else {
                (None, body)
            };
            let nonce = self.nonce(explicit);
            let plen = ct.len() - 16;
            let mut aad = self.seq.to_be_bytes().to_vec();
            aad.extend_from_slice(&[hdr[0], 3, 3, (plen >> 8) as u8, plen as u8]);
            let mut data = ct[..plen].to_vec();
            let ok = match &self.aead {
                Aead::Chacha(k) => crate::chacha::open(k, &nonce, &aad, &mut data, &ct[plen..]),
                Aead::Gcm(g) => g.open(&nonce, &aad, &mut data, &ct[plen..]),
            };
            if !ok {
                return Err("a record failed its integrity check (bad_record_mac)".to_string());
            }
            (hdr[0], data)
        };
        self.seq += 1;
        Ok(r)
    }
}

/// What the handshake settled, for the person and the log.
#[derive(Clone, Default)]
pub struct Info {
    pub version: &'static str,
    pub suite: &'static str,
    pub group: &'static str,
    pub who: String,
    pub issuer: String,
    pub until: String,
}

pub struct Tls<S: Read + Write> {
    sock: S,
    rd: Option<Keys>,
    wr: Option<Keys>,
    rbuf: Vec<u8>,
    out: Vec<u8>,
    hsbuf: Vec<u8>,
    plain: Vec<u8>,
    pos: usize,
    closed: bool,
    tls13: bool,
    alg: Alg,
    suite: u16,
    s_ap: Vec<u8>,
    c_ap: Vec<u8>,
    pub info: Info,
}

impl<S: Read + Write> Drop for Tls<S> {
    fn drop(&mut self) {
        wipe(&mut self.s_ap);
        wipe(&mut self.c_ap);
        wipe(&mut self.plain);
    }
}

/// Choices the PC checks make (which suites to offer, what time it is); defaults otherwise.
#[derive(Clone, Default)]
pub struct Opts {
    pub suites: Vec<u16>,
    /// the groups to offer (empty: GROUPS); the first one's key share goes in the first hello
    pub groups: Vec<u16>,
    pub now: Option<i64>,
    pub tls12_only: bool,
}

fn u16be(b: &[u8], i: usize) -> Option<u16> {
    Some(((*b.get(i)? as u16) << 8) | *b.get(i + 1)? as u16)
}

fn u24be(b: &[u8], i: usize) -> Option<usize> {
    Some(((*b.get(i)? as usize) << 16) | ((*b.get(i + 1)? as usize) << 8) | *b.get(i + 2)? as usize)
}

fn put16(v: &mut Vec<u8>, x: usize) {
    v.push((x >> 8) as u8);
    v.push(x as u8);
}

fn put24(v: &mut Vec<u8>, x: usize) {
    v.push((x >> 16) as u8);
    v.push((x >> 8) as u8);
    v.push(x as u8);
}

fn ext(v: &mut Vec<u8>, typ: u16, body: &[u8]) {
    put16(v, typ as usize);
    put16(v, body.len());
    v.extend_from_slice(body);
}

fn hs_msg(typ: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![typ];
    put24(&mut m, body.len());
    m.extend_from_slice(body);
    m
}

fn suite_alg(s: u16) -> Alg {
    match s {
        TLS13_AES256 | ECDHE_ECDSA_AES256 | ECDHE_RSA_AES256 => Alg::Sha384,
        _ => Alg::Sha256,
    }
}

fn key_len(s: u16) -> usize {
    match s {
        TLS13_AES128 | ECDHE_ECDSA_AES128 | ECDHE_RSA_AES128 => 16,
        _ => 32,
    }
}

fn is13(s: u16) -> bool {
    matches!(s, TLS13_CHACHA | TLS13_AES128 | TLS13_AES256)
}

/// TLS 1.2's PRF: P_hash with the suite's hash.
fn prf(alg: Alg, secret: &[u8], label: &str, seed: &[u8], len: usize) -> Vec<u8> {
    let mut ls = label.as_bytes().to_vec();
    ls.extend_from_slice(seed);
    let mut a = sha2::hmac(alg, secret, &ls);
    let mut out = Vec::with_capacity(len + 64);
    while out.len() < len {
        out.extend_from_slice(&sha2::hmac_parts(alg, secret, &[&a, &ls]));
        a = sha2::hmac(alg, secret, &a);
    }
    out.truncate(len);
    out
}

#[allow(clippy::too_many_arguments)]
fn client_hello(host: &str, random: &[u8], sid: &[u8], share: &Share, groups: &[u16], suites: &[u16], cookie: Option<&[u8]>, tls12_only: bool) -> Vec<u8> {
    let public = share.public();
    let mut b = vec![3u8, 3];
    b.extend_from_slice(random);
    b.push(sid.len() as u8);
    b.extend_from_slice(sid);
    put16(&mut b, suites.len() * 2);
    for s in suites.iter() {
        put16(&mut b, *s as usize);
    }
    b.extend_from_slice(&[1, 0]);
    let mut e = Vec::new();
    let is_ip = host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[');
    if !is_ip {
        let mut sn = Vec::new();
        put16(&mut sn, host.len() + 3);
        sn.push(0);
        put16(&mut sn, host.len());
        sn.extend_from_slice(host.as_bytes());
        ext(&mut e, 0x0000, &sn);
    }
    ext(&mut e, 0x000b, &[1, 0]);
    let mut gl = Vec::new();
    put16(&mut gl, groups.len() * 2);
    for g in groups.iter() {
        put16(&mut gl, *g as usize);
    }
    ext(&mut e, 0x000a, &gl);
    let mut sa = Vec::new();
    put16(&mut sa, SIG_SCHEMES.len() * 2);
    for s in SIG_SCHEMES.iter() {
        put16(&mut sa, *s as usize);
    }
    ext(&mut e, 0x000d, &sa);
    ext(&mut e, 0x0010, &[0, 9, 8, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1']);
    ext(&mut e, 0x0017, &[]);
    ext(&mut e, 0xff01, &[0]);
    if tls12_only {
        ext(&mut e, 0x002b, &[2, 3, 3]);
    } else {
        ext(&mut e, 0x002b, &[4, 3, 4, 3, 3]);
    }
    if let Some(c) = cookie {
        let mut cb = Vec::new();
        put16(&mut cb, c.len());
        cb.extend_from_slice(c);
        ext(&mut e, 0x002c, &cb);
    }
    let mut ks = Vec::new();
    put16(&mut ks, 4 + public.len());
    put16(&mut ks, share.group() as usize);
    put16(&mut ks, public.len());
    ks.extend_from_slice(&public);
    ext(&mut e, 0x0033, &ks);
    put16(&mut b, e.len());
    b.extend_from_slice(&e);
    hs_msg(1, &b)
}

struct Hello {
    random: Vec<u8>,
    suite: u16,
    version: u16,
    key: Option<(u16, Vec<u8>)>,
    cookie: Option<Vec<u8>>,
    ems: bool,
    hrr_group: Option<u16>,
}

fn parse_server_hello(b: &[u8], sid: &[u8]) -> Result<Hello, String> {
    let bad = || "the site's ServerHello could not be read".to_string();
    let legacy = u16be(b, 0).ok_or_else(bad)?;
    let random = b.get(2..34).ok_or_else(bad)?.to_vec();
    let sl = *b.get(34).ok_or_else(bad)? as usize;
    let echo = b.get(35..35 + sl).ok_or_else(bad)?;
    let mut i = 35 + sl;
    let suite = u16be(b, i).ok_or_else(bad)?;
    i += 2;
    if *b.get(i).ok_or_else(bad)? != 0 {
        return Err("the site chose compression".to_string());
    }
    i += 1;
    let mut h = Hello { random, suite, version: legacy, key: None, cookie: None, ems: false, hrr_group: None };
    let hrr = h.random == HRR_RANDOM;
    if i < b.len() {
        let elen = u16be(b, i).ok_or_else(bad)? as usize;
        i += 2;
        let end = i + elen;
        if end > b.len() {
            return Err(bad());
        }
        while i + 4 <= end {
            let typ = u16be(b, i).ok_or_else(bad)?;
            let len = u16be(b, i + 2).ok_or_else(bad)? as usize;
            let body = b.get(i + 4..i + 4 + len).ok_or_else(bad)?;
            i += 4 + len;
            match typ {
                0x002b => h.version = u16be(body, 0).ok_or_else(bad)?,
                0x0033 => {
                    let g = u16be(body, 0).ok_or_else(bad)?;
                    if hrr {
                        h.hrr_group = Some(g);
                    } else {
                        let kl = u16be(body, 2).ok_or_else(bad)? as usize;
                        h.key = Some((g, body.get(4..4 + kl).ok_or_else(bad)?.to_vec()));
                    }
                }
                0x002c => {
                    let cl = u16be(body, 0).ok_or_else(bad)? as usize;
                    h.cookie = Some(body.get(2..2 + cl).ok_or_else(bad)?.to_vec());
                }
                0x0017 => h.ems = true,
                _ => {}
            }
        }
    }
    if h.version == 0x0304 && echo != sid {
        return Err("the site did not echo the session id".to_string());
    }
    if h.version != 0x0304 && legacy != 0x0303 {
        return Err(format!("the site offers only an old TLS (version {:04x}); the engine speaks TLS 1.2 and 1.3", legacy));
    }
    Ok(h)
}

impl<S: Read + Write> Tls<S> {
    fn raw(sock: S) -> Tls<S> {
        Tls {
            sock,
            rd: None,
            wr: None,
            rbuf: Vec::new(),
            out: Vec::new(),
            hsbuf: Vec::new(),
            plain: Vec::new(),
            pos: 0,
            closed: false,
            tls13: false,
            alg: Alg::Sha256,
            suite: 0,
            s_ap: Vec::new(),
            c_ap: Vec::new(),
            info: Info::default(),
        }
    }

    fn fill(&mut self, n: usize) -> Result<(), String> {
        let mut tmp = [0u8; 16384];
        while self.rbuf.len() < n {
            let got = self.sock.read(&mut tmp).map_err(|e| format!("the connection failed: {}", e))?;
            if got == 0 {
                return Err("the site closed the connection".to_string());
            }
            self.rbuf.extend_from_slice(&tmp[..got]);
        }
        Ok(())
    }

    /// The next record, decrypted: (content type, data).
    fn record(&mut self) -> Result<(u8, Vec<u8>), String> {
        self.fill(5)?;
        let hdr = [self.rbuf[0], self.rbuf[1], self.rbuf[2], self.rbuf[3], self.rbuf[4]];
        let len = ((hdr[3] as usize) << 8) | hdr[4] as usize;
        if len > MAX_CIPHERTEXT {
            return Err("the site sent a record larger than TLS allows".to_string());
        }
        self.fill(5 + len)?;
        let body: Vec<u8> = self.rbuf[5..5 + len].to_vec();
        self.rbuf.drain(..5 + len);
        match self.rd.as_mut() {
            Some(k) if hdr[0] != 20 => k.open(&hdr, &body),
            _ => Ok((hdr[0], body)),
        }
    }

    fn send(&mut self, ctype: u8, data: &[u8]) -> Result<(), String> {
        self.queue(ctype, data);
        self.push()
    }

    /// Records waiting to go out together (one write for a whole flight: no waiting on the
    /// network's small-packet delay between them).
    fn push(&mut self) -> Result<(), String> {
        if self.out.is_empty() {
            return Ok(());
        }
        let out = std::mem::take(&mut self.out);
        self.sock.write_all(&out).map_err(|e| format!("the connection failed: {}", e))?;
        self.sock.flush().map_err(|e| format!("the connection failed: {}", e))
    }

    fn queue(&mut self, ctype: u8, data: &[u8]) {
        let mut out = Vec::with_capacity(data.len() + 64);
        for chunk in data.chunks(16384) {
            match self.wr.as_mut() {
                Some(k) => out.extend_from_slice(&k.seal(ctype, chunk)),
                None => {
                    out.extend_from_slice(&[ctype, 3, 3, (chunk.len() >> 8) as u8, chunk.len() as u8]);
                    out.extend_from_slice(chunk);
                }
            }
        }
        if data.is_empty() {
            if let Some(k) = self.wr.as_mut() {
                out.extend_from_slice(&k.seal(ctype, data));
            }
        }
        self.out.extend_from_slice(&out);
    }

    fn alert(&mut self, desc: u8) {
        let _ = self.send(21, &[2, desc]);
    }

    fn alert_err(&mut self, data: &[u8]) -> String {
        let level = data.first().copied().unwrap_or(2);
        let d = data.get(1).copied().unwrap_or(0);
        if d == 0 {
            self.closed = true;
            return "the site closed the connection".to_string();
        }
        format!("the site refused the connection ({}, {}{})", alert_name(d), d, if level == 1 { ", a warning" } else { "" })
    }

    /// The next handshake message (type, the whole message with its header).
    fn hs(&mut self) -> Result<(u8, Vec<u8>), String> {
        loop {
            if self.hsbuf.len() >= 4 {
                let len = u24be(&self.hsbuf, 1).unwrap_or(0);
                if len > MAX_HANDSHAKE_MSG {
                    return Err("the site sent a handshake message too large".to_string());
                }
                if self.hsbuf.len() >= 4 + len {
                    let m: Vec<u8> = self.hsbuf.drain(..4 + len).collect();
                    return Ok((m[0], m));
                }
            }
            let (t, data) = self.record()?;
            match t {
                22 => self.hsbuf.extend_from_slice(&data),
                21 => return Err(self.alert_err(&data)),
                // a ChangeCipherSpec of one byte between handshake messages (TLS 1.3's middlebox
                // compatibility) changes nothing; TLS 1.2's own is read where it belongs
                20 if data == [1] => {}
                _ => return Err(format!("the site sent an unexpected record (type {}) during the handshake", t)),
            }
        }
    }

    fn expect(&mut self, want: u8, what: &str) -> Result<Vec<u8>, String> {
        let (t, m) = self.hs()?;
        if t != want {
            self.alert(10);
            return Err(format!("the site sent handshake message {} where {} belongs", t, what));
        }
        Ok(m)
    }

    /// Connect over a socket that already reaches host. Errors are for a person to read.
    pub fn connect(sock: S, host: &str, opts: &Opts) -> Result<Tls<S>, String> {
        let mut t = Tls::raw(sock);
        let now = opts.now.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0));
        let suites: Vec<u16> = if opts.suites.is_empty() { SUITES.to_vec() } else { opts.suites.clone() };
        let groups: Vec<u16> = if opts.groups.is_empty() { GROUPS.to_vec() } else { opts.groups.clone() };
        let rnd = random(64)?;
        let (client_random, sid) = (rnd[..32].to_vec(), rnd[32..64].to_vec());
        let mut share = Share::new(groups[0])?;
        let mut ch = client_hello(host, &client_random, &sid, &share, &groups, &suites, None, opts.tls12_only);
        // the first ClientHello goes out as TLS 1.0 records, as every client sends it
        let mut first = vec![22u8, 3, 1, (ch.len() >> 8) as u8, ch.len() as u8];
        first.extend_from_slice(&ch);
        t.sock.write_all(&first).map_err(|e| format!("the connection failed: {}", e))?;
        let (typ, mut sh) = t.hs()?;
        if typ != 2 {
            return Err(format!("the site answered with handshake message {}, not a ServerHello", typ));
        }
        let mut hello = parse_server_hello(&sh[4..], &sid)?;
        let mut transcript: Vec<u8> = Vec::new();
        if hello.random == HRR_RANDOM {
            // HelloRetryRequest: a key share for another group we offered, and/or a cookie
            if let Some(g) = hello.hrr_group {
                if g == share.group() || !groups.contains(&g) {
                    t.alert(47);
                    return Err(format!("the site asked for a key share it cannot ask for ({})", group_name(g)));
                }
                share = Share::new(g)?;
            }
            let alg = suite_alg(hello.suite);
            let mut mh = vec![254u8, 0, 0, alg.size() as u8];
            mh.extend_from_slice(&sha2::hash(alg, &ch));
            transcript.extend_from_slice(&mh);
            transcript.extend_from_slice(&sh);
            ch = client_hello(host, &client_random, &sid, &share, &groups, &suites, hello.cookie.as_deref(), opts.tls12_only);
            t.send(22, &ch)?;
            let (typ2, sh2) = t.hs()?;
            if typ2 != 2 {
                return Err("the site did not answer the second ClientHello".to_string());
            }
            sh = sh2;
            hello = parse_server_hello(&sh[4..], &sid)?;
            if hello.random == HRR_RANDOM {
                return Err("the site asked twice to start over".to_string());
            }
        }
        transcript.extend_from_slice(&ch);
        transcript.extend_from_slice(&sh);
        if !suites.contains(&hello.suite) {
            t.alert(47);
            return Err(format!("the site chose a cipher the engine did not offer ({:04x})", hello.suite));
        }
        let downgrade = hello.random[24..] == [0x44, 0x4f, 0x57, 0x4e, 0x47, 0x52, 0x44, 0x01];
        if hello.version == 0x0304 {
            if !is13(hello.suite) {
                t.alert(47);
                return Err("the site paired TLS 1.3 with a TLS 1.2 cipher".to_string());
            }
            t.handshake13(hello, transcript, &share, host, now)?;
        } else {
            if is13(hello.suite) {
                t.alert(47);
                return Err("the site paired TLS 1.2 with a TLS 1.3 cipher".to_string());
            }
            if downgrade && !opts.tls12_only {
                t.alert(47);
                return Err("the connection was pushed down from TLS 1.3 (an attack, or a broken middlebox)".to_string());
            }
            t.handshake12(hello, transcript, &client_random, share, &groups, host, now)?;
        }
        Ok(t)
    }

    fn check_chain(&mut self, chain: &[Vec<u8>], host: &str, now: i64) -> Result<Cert, String> {
        match cert::verify_server(chain, host, now, cert::roots()) {
            Ok(c) => Ok(c),
            Err(e) => {
                self.alert(if e.contains("trust") { 48 } else { 42 });
                Err(format!("Certificate problem: {}", e))
            }
        }
    }

    fn note(&mut self, leaf: &Cert, version: &'static str) {
        self.info = Info {
            version,
            suite: suite_name(self.suite),
            group: self.info.group,
            who: leaf.who(),
            issuer: leaf.issuer_name(),
            until: cert::date(leaf.not_after),
        };
    }

    fn handshake13(&mut self, hello: Hello, mut transcript: Vec<u8>, share: &Share, host: &str, now: i64) -> Result<(), String> {
        self.tls13 = true;
        self.suite = hello.suite;
        let alg = suite_alg(hello.suite);
        self.alg = alg;
        let hl = alg.size();
        let (group, key) = hello.key.ok_or("the site sent no key share")?;
        if group != share.group() {
            self.alert(47);
            return Err("the site answered with a key share for another group".to_string());
        }
        let shared = match share.agree(&key) {
            Ok(v) => v,
            Err(e) => {
                self.alert(47);
                return Err(e);
            }
        };
        self.info.group = group_name(group);
        let zeros = vec![0u8; hl];
        let empty_hash = sha2::hash(alg, &[]);
        let early = sha2::hkdf_extract(alg, &[], &zeros);
        let derived = sha2::expand_label(alg, &early, "derived", &empty_hash, hl);
        let hs_secret = sha2::hkdf_extract(alg, &derived, &shared);
        let th = sha2::hash(alg, &transcript);
        let c_hs = sha2::expand_label(alg, &hs_secret, "c hs traffic", &th, hl);
        let s_hs = sha2::expand_label(alg, &hs_secret, "s hs traffic", &th, hl);
        let kl = key_len(hello.suite);
        let traffic = |s: &[u8]| -> Result<Keys, String> {
            Keys::new(hello.suite, &sha2::expand_label(alg, s, "key", &[], kl), &sha2::expand_label(alg, s, "iv", &[], 12), true)
        };
        self.rd = Some(traffic(&s_hs)?);
        // EncryptedExtensions
        let ee = self.expect(8, "EncryptedExtensions")?;
        transcript.extend_from_slice(&ee);
        // CertificateRequest (answered with no certificate), then Certificate
        let (mut typ, mut msg) = self.hs()?;
        let mut cert_req: Option<Vec<u8>> = None;
        if typ == 13 {
            transcript.extend_from_slice(&msg);
            let cl = *msg.get(4).ok_or("a CertificateRequest that cannot be read")? as usize;
            cert_req = Some(msg.get(5..5 + cl).ok_or("a CertificateRequest that cannot be read")?.to_vec());
            let next = self.hs()?;
            typ = next.0;
            msg = next.1;
        }
        if typ != 11 {
            self.alert(10);
            return Err("the site sent no certificate".to_string());
        }
        transcript.extend_from_slice(&msg);
        let body = &msg[4..];
        let ctx_len = *body.first().ok_or("an empty Certificate")? as usize;
        let list_len = u24be(body, 1 + ctx_len).ok_or("a Certificate that cannot be read")?;
        let mut i = 4 + ctx_len;
        let end = (4 + ctx_len + list_len).min(body.len());
        let mut chain: Vec<Vec<u8>> = Vec::new();
        while i + 3 <= end {
            let cl = u24be(body, i).ok_or("a Certificate that cannot be read")?;
            chain.push(body.get(i + 3..i + 3 + cl).ok_or("a Certificate that cannot be read")?.to_vec());
            i += 3 + cl;
            let el = u16be(body, i).ok_or("a Certificate that cannot be read")? as usize;
            i += 2 + el;
        }
        let leaf = self.check_chain(&chain, host, now)?;
        // CertificateVerify over the transcript so far
        let cv = self.expect(15, "CertificateVerify")?;
        let scheme = u16be(&cv, 4).ok_or("a CertificateVerify that cannot be read")?;
        let sl = u16be(&cv, 6).ok_or("a CertificateVerify that cannot be read")? as usize;
        let sig = cv.get(8..8 + sl).ok_or("a CertificateVerify that cannot be read")?;
        let mut content = vec![0x20u8; 64];
        content.extend_from_slice(b"TLS 1.3, server CertificateVerify");
        content.push(0);
        content.extend_from_slice(&sha2::hash(alg, &transcript));
        if !cert::verify_scheme(&leaf.key, scheme, &content, sig, true) {
            self.alert(51);
            return Err(format!("the site's handshake signature does not check out (scheme {:04x})", scheme));
        }
        transcript.extend_from_slice(&cv);
        // the server's Finished
        let fin = self.expect(20, "Finished")?;
        let fk = sha2::expand_label(alg, &s_hs, "finished", &[], hl);
        let want = sha2::hmac(alg, &fk, &sha2::hash(alg, &transcript));
        if !sha2::ct_eq(fin.get(4..).unwrap_or(&[]), &want) {
            self.alert(51);
            return Err("the site's Finished does not check out".to_string());
        }
        transcript.extend_from_slice(&fin);
        if !self.hsbuf.is_empty() {
            self.alert(10);
            return Err("the site sent more handshake after its Finished, under the old keys".to_string());
        }
        let th2 = sha2::hash(alg, &transcript);
        let derived2 = sha2::expand_label(alg, &hs_secret, "derived", &empty_hash, hl);
        let master = sha2::hkdf_extract(alg, &derived2, &zeros);
        let c_ap = sha2::expand_label(alg, &master, "c ap traffic", &th2, hl);
        let s_ap = sha2::expand_label(alg, &master, "s ap traffic", &th2, hl);
        // the client's flight: ChangeCipherSpec (compatibility), [Certificate], Finished
        self.queue(20, &[1]);
        self.wr = Some(traffic(&c_hs)?);
        if let Some(ctx) = cert_req {
            let mut b = vec![ctx.len() as u8];
            b.extend_from_slice(&ctx);
            b.extend_from_slice(&[0, 0, 0]);
            let m = hs_msg(11, &b);
            self.queue(22, &m);
            transcript.extend_from_slice(&m);
        }
        let cfk = sha2::expand_label(alg, &c_hs, "finished", &[], hl);
        let cfin = hs_msg(20, &sha2::hmac(alg, &cfk, &sha2::hash(alg, &transcript)));
        self.queue(22, &cfin);
        self.push()?;
        self.rd = Some(traffic(&s_ap)?);
        self.wr = Some(traffic(&c_ap)?);
        self.s_ap = s_ap;
        self.c_ap = c_ap;
        self.note(&leaf, "TLS 1.3");
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handshake12(&mut self, hello: Hello, mut transcript: Vec<u8>, client_random: &[u8], share: Share, groups: &[u16], host: &str, now: i64) -> Result<(), String> {
        self.suite = hello.suite;
        let alg = suite_alg(hello.suite);
        self.alg = alg;
        let ecdsa = matches!(hello.suite, ECDHE_ECDSA_CHACHA | ECDHE_ECDSA_AES128 | ECDHE_ECDSA_AES256);
        // Certificate
        let cm = self.expect(11, "Certificate")?;
        transcript.extend_from_slice(&cm);
        let list_len = u24be(&cm, 4).ok_or("a Certificate that cannot be read")?;
        let mut i = 7;
        let end = (7 + list_len).min(cm.len());
        let mut chain = Vec::new();
        while i + 3 <= end {
            let cl = u24be(&cm, i).ok_or("a Certificate that cannot be read")?;
            chain.push(cm.get(i + 3..i + 3 + cl).ok_or("a Certificate that cannot be read")?.to_vec());
            i += 3 + cl;
        }
        let leaf = self.check_chain(&chain, host, now)?;
        match (&leaf.key, ecdsa) {
            (cert::Key::Ec { .. }, true) | (cert::Key::Rsa { .. }, false) => {}
            _ => {
                self.alert(47);
                return Err("the site's key does not match the cipher it chose".to_string());
            }
        }
        // ServerKeyExchange: X25519 share signed with the certificate's key
        let ske = self.expect(12, "ServerKeyExchange")?;
        transcript.extend_from_slice(&ske);
        let p = &ske[4..];
        let group = u16be(p, 1).unwrap_or(0);
        if p.first() != Some(&3) || !groups.contains(&group) {
            self.alert(40);
            return Err(format!("the site wants a key exchange the engine did not offer ({:04x})", group));
        }
        let share = if group == share.group() { share } else { Share::new(group)? };
        let pl = *p.get(3).ok_or("a ServerKeyExchange that cannot be read")? as usize;
        let spub = p.get(4..4 + pl).ok_or("a ServerKeyExchange that cannot be read")?.to_vec();
        let params = &p[..4 + pl];
        let scheme = u16be(p, 4 + pl).ok_or("a ServerKeyExchange that cannot be read")?;
        let sl = u16be(p, 6 + pl).ok_or("a ServerKeyExchange that cannot be read")? as usize;
        let sig = p.get(8 + pl..8 + pl + sl).ok_or("a ServerKeyExchange that cannot be read")?;
        let mut signed = client_random.to_vec();
        signed.extend_from_slice(&hello.random);
        signed.extend_from_slice(params);
        if !cert::verify_scheme(&leaf.key, scheme, &signed, sig, false) {
            self.alert(51);
            return Err(format!("the site's key exchange signature does not check out (scheme {:04x})", scheme));
        }

        // [CertificateRequest], ServerHelloDone
        let (mut typ, mut msg) = self.hs()?;
        let mut asked = false;
        if typ == 13 {
            transcript.extend_from_slice(&msg);
            asked = true;
            let n = self.hs()?;
            typ = n.0;
            msg = n.1;
        }
        if typ != 14 {
            self.alert(10);
            return Err("the site did not finish its hello".to_string());
        }
        transcript.extend_from_slice(&msg);
        let shared = match share.agree(&spub) {
            Ok(v) => v,
            Err(e) => {
                self.alert(47);
                return Err(e);
            }
        };
        self.info.group = group_name(group);
        let mut flight = Vec::new();
        if asked {
            let m = hs_msg(11, &[0, 0, 0]);
            transcript.extend_from_slice(&m);
            flight.extend_from_slice(&m);
        }
        let mine = share.public();
        let mut ck = vec![mine.len() as u8];
        ck.extend_from_slice(&mine);
        let cke = hs_msg(16, &ck);
        transcript.extend_from_slice(&cke);
        flight.extend_from_slice(&cke);
        self.queue(22, &flight);
        let master = if hello.ems {
            prf(alg, &shared, "extended master secret", &sha2::hash(alg, &transcript), 48)
        } else {
            let mut seed = client_random.to_vec();
            seed.extend_from_slice(&hello.random);
            prf(alg, &shared, "master secret", &seed, 48)
        };
        let kl = key_len(hello.suite);
        let ivl = if matches!(hello.suite, ECDHE_ECDSA_CHACHA | ECDHE_RSA_CHACHA) { 12 } else { 4 };
        let mut seed = hello.random.clone();
        seed.extend_from_slice(client_random);
        let kb = prf(alg, &master, "key expansion", &seed, 2 * kl + 2 * ivl);
        let (ckey, skey) = (&kb[..kl], &kb[kl..2 * kl]);
        let (civ, siv) = (&kb[2 * kl..2 * kl + ivl], &kb[2 * kl + ivl..]);
        let mut civ12 = civ.to_vec();
        civ12.resize(12, 0);
        let mut siv12 = siv.to_vec();
        siv12.resize(12, 0);
        self.queue(20, &[1]);
        self.wr = Some(Keys::new(hello.suite, ckey, &civ12, false)?);
        let vd = prf(alg, &master, "client finished", &sha2::hash(alg, &transcript), 12);
        let cfin = hs_msg(20, &vd);
        self.queue(22, &cfin);
        self.push()?;
        transcript.extend_from_slice(&cfin);
        // the server's ChangeCipherSpec, then its Finished under the new keys
        let (t, data) = self.record()?;
        if t == 21 {
            return Err(self.alert_err(&data));
        }
        if t != 20 || data != [1] {
            self.alert(10);
            return Err("the site did not change to the new keys".to_string());
        }
        self.rd = Some(Keys::new(hello.suite, skey, &siv12, false)?);
        let fin = self.expect(20, "Finished")?;
        let want = prf(alg, &master, "server finished", &sha2::hash(alg, &transcript), 12);
        if !sha2::ct_eq(fin.get(4..).unwrap_or(&[]), &want) {
            self.alert(51);
            return Err("the site's Finished does not check out".to_string());
        }
        self.note(&leaf, "TLS 1.2");
        Ok(())
    }

    fn post_handshake(&mut self) -> Result<(), String> {
        while self.hsbuf.len() >= 4 {
            let len = u24be(&self.hsbuf, 1).unwrap_or(0);
            if self.hsbuf.len() < 4 + len {
                break;
            }
            let m: Vec<u8> = self.hsbuf.drain(..4 + len).collect();
            match m[0] {
                // NewSessionTicket: the engine keeps no sessions
                4 => {}
                // KeyUpdate (TLS 1.3): the site's keys move on; answer when asked
                24 if self.tls13 => {
                    let hl = self.alg.size();
                    let next = sha2::expand_label(self.alg, &self.s_ap, "traffic upd", &[], hl);
                    let kl = key_len(self.suite);
                    self.rd = Some(Keys::new(self.suite, &sha2::expand_label(self.alg, &next, "key", &[], kl), &sha2::expand_label(self.alg, &next, "iv", &[], 12), true)?);
                    self.s_ap = next;
                    if m.get(4) == Some(&1) {
                        self.send(22, &hs_msg(24, &[0]))?;
                        let mine = sha2::expand_label(self.alg, &self.c_ap, "traffic upd", &[], hl);
                        self.wr = Some(Keys::new(self.suite, &sha2::expand_label(self.alg, &mine, "key", &[], kl), &sha2::expand_label(self.alg, &mine, "iv", &[], 12), true)?);
                        self.c_ap = mine;
                    }
                }
                // HelloRequest (TLS 1.2): no renegotiation, said politely
                0 if !self.tls13 => {
                    self.send(21, &[1, 100])?;
                }
                t => return Err(format!("the site sent handshake message {} after the handshake", t)),
            }
        }
        Ok(())
    }

    /// Tell the site we are done (close_notify).
    pub fn close(&mut self) {
        if !self.closed {
            let _ = self.send(21, &[1, 0]);
            self.closed = true;
        }
    }
}

fn io_err(e: String) -> io::Error {
    io::Error::new(io::ErrorKind::Other, e)
}

impl<S: Read + Write> Read for Tls<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.pos < self.plain.len() {
                let n = buf.len().min(self.plain.len() - self.pos);
                buf[..n].copy_from_slice(&self.plain[self.pos..self.pos + n]);
                self.pos += n;
                return Ok(n);
            }
            if self.closed {
                return Ok(0);
            }
            let (t, data) = match self.record() {
                Ok(r) => r,
                Err(e) if e == "the site closed the connection" => {
                    self.closed = true;
                    return Ok(0);
                }
                Err(e) => return Err(io_err(e)),
            };
            match t {
                23 => {
                    self.plain = data;
                    self.pos = 0;
                }
                21 => {
                    let e = self.alert_err(&data);
                    if self.closed {
                        return Ok(0);
                    }
                    return Err(io_err(e));
                }
                22 => {
                    self.hsbuf.extend_from_slice(&data);
                    self.post_handshake().map_err(io_err)?;
                }
                _ => return Err(io_err(format!("the site sent an unexpected record (type {})", t))),
            }
        }
    }
}

impl<S: Read + Write> Write for Tls<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.send(23, buf).map_err(io_err)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sock.flush()
    }
}
