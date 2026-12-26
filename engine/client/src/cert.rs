//! Web server certificates (RFC 5280 as browsers apply it): parse X.509, build a chain from
//! the server's certificates to a root this device trusts, and check names, dates, key usage,
//! basic and name constraints and every signature on the way. The roots: /etc/hom3os/roots.pem
//! when the device has one, else the set built into the engine (client/assets/roots.pem).

use crate::der::{self, Der};
use crate::ecc::Curve;
use crate::sha2::{self, Alg};

#[derive(Clone)]
pub enum Key {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    Ec { curve: Curve, point: Vec<u8> },
    Other(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SigAlg {
    RsaPkcs1(Alg),
    RsaPss(Alg),
    Ecdsa(Alg),
    Other,
}

#[derive(Clone, Default)]
pub struct Constraints {
    pub permit_dns: Vec<String>,
    pub exclude_dns: Vec<String>,
    pub permit_ip: Vec<(Vec<u8>, Vec<u8>)>,
    pub exclude_ip: Vec<(Vec<u8>, Vec<u8>)>,
}

#[derive(Clone)]
pub struct Cert {
    pub tbs: Vec<u8>,
    pub sig_alg: SigAlg,
    pub sig: Vec<u8>,
    pub issuer: Vec<u8>,
    pub subject: Vec<u8>,
    pub not_before: i64,
    pub not_after: i64,
    pub key: Key,
    pub spki: Vec<u8>,
    pub dns: Vec<String>,
    pub ips: Vec<Vec<u8>>,
    pub ca: bool,
    pub path_len: Option<u32>,
    /// the key usage bits' first byte (digitalSignature 0x80, keyCertSign 0x04) when given
    pub ku: Option<u8>,
    /// extended key usage when given: (serverAuth, anyExtendedKeyUsage)
    pub eku: Option<(bool, bool)>,
    pub nc: Option<Constraints>,
    pub bad_critical: Option<String>,
    pub cn: String,
    pub org: String,
}

const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
const OID_RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const OID_RSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const OID_RSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
const OID_ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const OID_SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
const OID_O: &[u8] = &[0x55, 0x04, 0x0a];
const OID_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_ANY_EKU: &[u8] = &[0x55, 0x1d, 0x25, 0x00];

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// "2026-11-19" for a time in seconds since 1970.
pub fn date(t: i64) -> String {
    let z = t.div_euclid(86400) + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{:04}-{:02}-{:02}", y, m, d)
}

fn time(tag: u8, b: &[u8]) -> Option<i64> {
    let s = std::str::from_utf8(b).ok()?;
    let digits = |r: std::ops::Range<usize>| -> Option<i64> { s.get(r)?.parse::<i64>().ok() };
    let (y, rest) = match tag {
        0x17 if s.len() == 13 => {
            let yy = digits(0..2)?;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, 2)
        }
        0x18 if s.len() == 15 => (digits(0..4)?, 4),
        _ => return None,
    };
    if !s.ends_with('Z') {
        return None;
    }
    let mo = digits(rest..rest + 2)?;
    let d = digits(rest + 2..rest + 4)?;
    let h = digits(rest + 4..rest + 6)?;
    let mi = digits(rest + 6..rest + 8)?;
    let se = digits(rest + 8..rest + 10)?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se)
}

fn hash_oid(oid: &[u8]) -> Option<Alg> {
    if oid == OID_SHA256 {
        Some(Alg::Sha256)
    } else if oid == OID_SHA384 {
        Some(Alg::Sha384)
    } else if oid == OID_SHA512 {
        Some(Alg::Sha512)
    } else {
        None
    }
}

fn sig_alg(algid: &[u8]) -> SigAlg {
    let mut d = Der::new(algid);
    let oid = match d.want(0x06) {
        Some(o) => o,
        None => return SigAlg::Other,
    };
    if oid == OID_RSA_SHA256 {
        SigAlg::RsaPkcs1(Alg::Sha256)
    } else if oid == OID_RSA_SHA384 {
        SigAlg::RsaPkcs1(Alg::Sha384)
    } else if oid == OID_RSA_SHA512 {
        SigAlg::RsaPkcs1(Alg::Sha512)
    } else if oid == OID_ECDSA_SHA256 {
        SigAlg::Ecdsa(Alg::Sha256)
    } else if oid == OID_ECDSA_SHA384 {
        SigAlg::Ecdsa(Alg::Sha384)
    } else if oid == OID_ECDSA_SHA512 {
        SigAlg::Ecdsa(Alg::Sha512)
    } else if oid == OID_RSA_PSS {
        // RSASSA-PSS-params: [0] hash, [1] MGF1(hash), [2] salt length; the hash names the rest
        let params = match d.want(0x30) {
            Some(p) => p,
            None => return SigAlg::Other,
        };
        let mut p = Der::new(params);
        let alg = p.optional(0xa0).and_then(|h| Der::new(h).want(0x30)).and_then(|h| Der::new(h).want(0x06)).and_then(hash_oid);
        match alg {
            Some(a) => SigAlg::RsaPss(a),
            None => SigAlg::Other,
        }
    } else {
        SigAlg::Other
    }
}

fn name_parts(name: &[u8]) -> (String, String) {
    let (mut cn, mut org) = (String::new(), String::new());
    let mut d = Der::new(name);
    while let Some((_, set)) = d.read() {
        let mut s = Der::new(set);
        while let Some(atv) = s.want(0x30) {
            let mut a = Der::new(atv);
            let oid = a.want(0x06).unwrap_or(&[]);
            if let Some((tag, v)) = a.read() {
                let text = if tag == 0x1e {
                    let u: Vec<u16> = v.chunks(2).filter(|c| c.len() == 2).map(|c| ((c[0] as u16) << 8) | c[1] as u16).collect();
                    String::from_utf16_lossy(&u)
                } else {
                    String::from_utf8_lossy(v).to_string()
                };
                if oid == OID_CN && cn.is_empty() {
                    cn = text;
                } else if oid == OID_O && org.is_empty() {
                    org = text;
                }
            }
        }
    }
    (cn, org)
}

/// A SubjectPublicKeyInfo (DER) as a key.
pub fn spki_key(spki_der: &[u8]) -> Key {
    match Der::new(spki_der).want(0x30) {
        Some(b) => key(b),
        None => Key::Other("an unreadable key".to_string()),
    }
}

fn key(spki: &[u8]) -> Key {
    let mut d = Der::new(spki);
    let (algid, bits) = match (d.want(0x30), d.want(0x03)) {
        (Some(a), Some(b)) => (a, b),
        _ => return Key::Other("an unreadable key".to_string()),
    };
    let bits = match der::bits(bits) {
        Some(b) => b,
        None => return Key::Other("an unreadable key".to_string()),
    };
    let mut a = Der::new(algid);
    let oid = a.want(0x06).unwrap_or(&[]);
    if oid == OID_RSA {
        let mut k = Der::new(bits);
        let body = match k.want(0x30) {
            Some(b) => b,
            None => return Key::Other("an unreadable RSA key".to_string()),
        };
        let mut r = Der::new(body);
        match (r.integer(), r.integer()) {
            (Some(n), Some(e)) => Key::Rsa { n: crate::bn::strip(n).to_vec(), e: crate::bn::strip(e).to_vec() },
            _ => Key::Other("an unreadable RSA key".to_string()),
        }
    } else if oid == OID_EC {
        let curve = match a.want(0x06) {
            Some(c) if c == OID_P256 => Curve::P256,
            Some(c) if c == OID_P384 => Curve::P384,
            _ => return Key::Other("an elliptic curve the engine does not use".to_string()),
        };
        Key::Ec { curve, point: bits.to_vec() }
    } else {
        Key::Other("a key type the engine does not use".to_string())
    }
}

fn general_names(b: &[u8], dns: &mut Vec<String>, ips: &mut Vec<Vec<u8>>) {
    let mut d = Der::new(b);
    while let Some((tag, v)) = d.read() {
        match tag {
            0x82 => dns.push(String::from_utf8_lossy(v).to_ascii_lowercase()),
            0x87 => ips.push(v.to_vec()),
            _ => {}
        }
    }
}

fn subtrees(b: &[u8], dns: &mut Vec<String>, ips: &mut Vec<(Vec<u8>, Vec<u8>)>) {
    let mut d = Der::new(b);
    while let Some(st) = d.want(0x30) {
        let mut s = Der::new(st);
        if let Some((tag, v)) = s.read() {
            match tag {
                0x82 => dns.push(String::from_utf8_lossy(v).to_ascii_lowercase()),
                0x87 if v.len() == 8 || v.len() == 32 => {
                    let half = v.len() / 2;
                    ips.push((v[..half].to_vec(), v[half..].to_vec()));
                }
                _ => {}
            }
        }
    }
}

fn hexs(b: &[u8]) -> String {
    sha2::hex(b)
}

pub fn parse(der_bytes: &[u8]) -> Option<Cert> {
    let mut top = Der::new(der_bytes);
    let body = top.want(0x30)?;
    if !top.done() {
        return None;
    }
    let mut c = Der::new(body);
    let (tag, tbs_body, tbs_raw) = c.tlv()?;
    if tag != 0x30 {
        return None;
    }
    let outer_alg = c.want(0x30)?;
    let sigbits = c.want(0x03)?;
    let sig = der::bits(sigbits)?.to_vec();
    let mut t = Der::new(tbs_body);
    t.optional(0xa0);
    t.integer()?;
    let inner_alg = t.want(0x30)?;
    if inner_alg != outer_alg {
        return None;
    }
    let (_, _, issuer_raw) = t.tlv()?;
    let validity = t.want(0x30)?;
    let (_, _, subject_raw) = t.tlv()?;
    let (_, _, spki_raw) = t.tlv()?;
    let mut v = Der::new(validity);
    let (nb_tag, nb) = v.read()?;
    let (na_tag, na) = v.read()?;
    let not_before = time(nb_tag, nb)?;
    let not_after = time(na_tag, na)?;
    let spki_body = Der::new(spki_raw).want(0x30)?;
    let issuer_body = Der::new(issuer_raw).want(0x30)?;
    let subject_body = Der::new(subject_raw).want(0x30)?;
    let (cn, org) = name_parts(subject_body);
    let _ = issuer_body;
    let mut cert = Cert {
        tbs: tbs_raw.to_vec(),
        sig_alg: sig_alg(outer_alg),
        sig,
        issuer: issuer_raw.to_vec(),
        subject: subject_raw.to_vec(),
        not_before,
        not_after,
        key: key(spki_body),
        spki: spki_raw.to_vec(),
        dns: Vec::new(),
        ips: Vec::new(),
        ca: false,
        path_len: None,
        ku: None,
        eku: None,
        nc: None,
        bad_critical: None,
        cn,
        org,
    };
    t.optional(0x81);
    t.optional(0x82);
    if let Some(exts) = t.optional(0xa3) {
        let list = Der::new(exts).want(0x30)?;
        let mut l = Der::new(list);
        while let Some(ext) = l.want(0x30) {
            let mut e = Der::new(ext);
            let oid = e.want(0x06)?;
            let critical = match e.optional(0x01) {
                Some(b) => b.first().copied().unwrap_or(0) != 0,
                None => false,
            };
            let val = e.want(0x04)?;
            if oid.len() == 3 && oid[0] == 0x55 && oid[1] == 0x1d {
                match oid[2] {
                    0x11 => {
                        let names = Der::new(val).want(0x30)?;
                        general_names(names, &mut cert.dns, &mut cert.ips);
                    }
                    0x13 => {
                        let bc = Der::new(val).want(0x30)?;
                        let mut b = Der::new(bc);
                        if let Some(f) = b.optional(0x01) {
                            cert.ca = f.first().copied().unwrap_or(0) != 0;
                        }
                        if let Some(n) = b.optional(0x02) {
                            let n = crate::bn::strip(n);
                            if n.len() <= 2 {
                                cert.path_len = Some(n.iter().fold(0u32, |a, x| (a << 8) | *x as u32));
                            }
                        }
                    }
                    0x0f => {
                        let ku = Der::new(val).want(0x03)?;
                        cert.ku = Some(ku.get(1).copied().unwrap_or(0));
                    }
                    0x25 => {
                        let list = Der::new(val).want(0x30)?;
                        let mut d = Der::new(list);
                        let (mut server, mut any) = (false, false);
                        while let Some(o) = d.want(0x06) {
                            server |= o == OID_SERVER_AUTH;
                            any |= o == &OID_ANY_EKU[..];
                        }
                        cert.eku = Some((server, any));
                    }
                    0x1e => {
                        let nc = Der::new(val).want(0x30)?;
                        let mut d = Der::new(nc);
                        let mut c = Constraints::default();
                        if let Some(p) = d.optional(0xa0) {
                            subtrees(p, &mut c.permit_dns, &mut c.permit_ip);
                        }
                        if let Some(x) = d.optional(0xa1) {
                            subtrees(x, &mut c.exclude_dns, &mut c.exclude_ip);
                        }
                        cert.nc = Some(c);
                    }
                    // key identifiers, policies, policy mappings and constraints, inhibit
                    // anyPolicy, CRL points: read as browsers do for web servers (not applied)
                    0x0e | 0x23 | 0x20 | 0x21 | 0x24 | 0x36 | 0x1f => {}
                    _ => {
                        if critical {
                            cert.bad_critical = Some(hexs(oid));
                        }
                    }
                }
            } else if critical {
                cert.bad_critical = Some(hexs(oid));
            }
        }
    }
    Some(cert)
}

impl Cert {
    /// Who the certificate is for, for a person to read.
    pub fn who(&self) -> String {
        if !self.cn.is_empty() {
            self.cn.clone()
        } else if let Some(d) = self.dns.first() {
            d.clone()
        } else {
            self.org.clone()
        }
    }

    pub fn issuer_name(&self) -> String {
        let body = Der::new(&self.issuer).want(0x30).unwrap_or(&[]);
        let (cn, org) = name_parts(body);
        if !org.is_empty() {
            org
        } else {
            cn
        }
    }
}

/// A DNS name the certificate gives (possibly "*.example.com") matching the host.
pub fn dns_match(pattern: &str, host: &str) -> bool {
    let p = pattern.trim_end_matches('.').to_ascii_lowercase();
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if let Some(rest) = p.strip_prefix("*.") {
        // never a wildcard over a registry's suffix (*.com, *.co.uk): CAs may not issue those
        if !rest.contains('.') || rest.contains('*') || crate::url::registry_suffix(rest) {
            return false;
        }
        match h.split_once('.') {
            Some((first, hrest)) => !first.is_empty() && hrest == rest,
            None => false,
        }
    } else {
        !p.contains('*') && !p.is_empty() && p == h
    }
}

fn within(name: &str, base: &str) -> bool {
    let base = base.trim_start_matches('.');
    if base.is_empty() {
        return true;
    }
    name == base || name.ends_with(&format!(".{}", base))
}

fn ip_in(ip: &[u8], net: &(Vec<u8>, Vec<u8>)) -> bool {
    ip.len() == net.0.len() && ip.iter().zip(net.0.iter()).zip(net.1.iter()).all(|((a, b), m)| a & m == b & m)
}

fn constrained(c: &Constraints, dns: &[String], ips: &[Vec<u8>]) -> Option<String> {
    for n in dns.iter() {
        let n = n.trim_start_matches("*.");
        if c.exclude_dns.iter().any(|b| within(n, b)) {
            return Some(format!("{} is excluded by an authority above it", n));
        }
        if !c.permit_dns.is_empty() && !c.permit_dns.iter().any(|b| within(n, b)) {
            return Some(format!("{} is outside the names an authority above it may vouch for", n));
        }
    }
    for ip in ips.iter() {
        if c.exclude_ip.iter().any(|net| ip_in(ip, net)) || (!c.permit_ip.is_empty() && !c.permit_ip.iter().any(|net| ip_in(ip, net))) {
            return Some("an address outside what an authority above it may vouch for".to_string());
        }
    }
    None
}

/// Check a certificate's signature with its issuer's key.
pub fn signed_by(c: &Cert, issuer: &Key) -> bool {
    match (c.sig_alg, issuer) {
        (SigAlg::RsaPkcs1(a), Key::Rsa { n, e }) => crate::rsa::verify_pkcs1(n, e, a, &c.tbs, &c.sig),
        (SigAlg::RsaPss(a), Key::Rsa { n, e }) => crate::rsa::verify_pss(n, e, a, &c.tbs, &c.sig),
        (SigAlg::Ecdsa(a), Key::Ec { curve, point }) => crate::ecc::verify(*curve, point, &sha2::hash(a, &c.tbs), &c.sig),
        _ => false,
    }
}

/// A TLS SignatureScheme over a message with this key (RFC 8446 4.2.3); TLS 1.3 binds each
/// ECDSA scheme to its curve and allows no PKCS #1 v1.5.
pub fn verify_scheme(key: &Key, scheme: u16, msg: &[u8], sig: &[u8], tls13: bool) -> bool {
    match (scheme, key) {
        (0x0403, Key::Ec { curve, point }) if !tls13 || *curve == Curve::P256 => crate::ecc::verify(*curve, point, &sha2::hash(Alg::Sha256, msg), sig),
        (0x0503, Key::Ec { curve, point }) if !tls13 || *curve == Curve::P384 => crate::ecc::verify(*curve, point, &sha2::hash(Alg::Sha384, msg), sig),
        (0x0603, Key::Ec { curve, point }) if !tls13 => crate::ecc::verify(*curve, point, &sha2::hash(Alg::Sha512, msg), sig),
        (0x0804, Key::Rsa { n, e }) => crate::rsa::verify_pss(n, e, Alg::Sha256, msg, sig),
        (0x0805, Key::Rsa { n, e }) => crate::rsa::verify_pss(n, e, Alg::Sha384, msg, sig),
        (0x0806, Key::Rsa { n, e }) => crate::rsa::verify_pss(n, e, Alg::Sha512, msg, sig),
        (0x0401, Key::Rsa { n, e }) if !tls13 => crate::rsa::verify_pkcs1(n, e, Alg::Sha256, msg, sig),
        (0x0501, Key::Rsa { n, e }) if !tls13 => crate::rsa::verify_pkcs1(n, e, Alg::Sha384, msg, sig),
        (0x0601, Key::Rsa { n, e }) if !tls13 => crate::rsa::verify_pkcs1(n, e, Alg::Sha512, msg, sig),
        _ => false,
    }
}

pub struct Roots {
    pub certs: Vec<Cert>,
}

impl Roots {
    pub fn from_pem(text: &str) -> Roots {
        Roots { certs: der::pem_certs(text).iter().filter_map(|d| parse(d)).collect() }
    }
}

/// The roots built into the engine (Mozilla's set; client/assets/roots.pem).
pub const BUILTIN: &str = include_str!("../assets/roots.pem");

static ROOTS: std::sync::OnceLock<Roots> = std::sync::OnceLock::new();
static ROOTS_FILE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The device's own roots file, read once. The PC checks name a file of test roots instead.
pub const DEVICE_ROOTS: &str = "/etc/hom3os/roots.pem";

pub fn set_roots_file(path: &str) {
    if let Ok(mut g) = ROOTS_FILE.lock() {
        *g = Some(path.to_string());
    }
}

pub fn roots() -> &'static Roots {
    ROOTS.get_or_init(|| {
        let named = ROOTS_FILE.lock().ok().and_then(|g| g.clone());
        let path = named.unwrap_or_else(|| DEVICE_ROOTS.to_string());
        match std::fs::read_to_string(&path) {
            Ok(t) => Roots::from_pem(&t),
            Err(_) => Roots::from_pem(BUILTIN),
        }
    })
}

/// Where the roots in use came from, for the log.
pub fn roots_source() -> String {
    let named = ROOTS_FILE.lock().ok().and_then(|g| g.clone());
    let path = named.unwrap_or_else(|| DEVICE_ROOTS.to_string());
    if std::path::Path::new(&path).is_file() {
        format!("{} ({} roots)", path, roots().certs.len())
    } else {
        format!("the engine's own set ({} roots)", roots().certs.len())
    }
}

fn ca_ok(c: &Cert, now: i64) -> Result<(), String> {
    if !c.ca {
        return Err(format!("{} is not a certificate authority, yet signed the site's certificate", c.who()));
    }
    if let Some(ku) = c.ku {
        if ku & 0x04 == 0 {
            return Err(format!("{} may not sign certificates (key usage)", c.who()));
        }
    }
    if let Some((server, any)) = c.eku {
        if !server && !any {
            return Err(format!("{} may not vouch for web servers", c.who()));
        }
    }
    if now < c.not_before {
        return Err(format!("{} is not valid until {}", c.who(), date(c.not_before)));
    }
    if now > c.not_after {
        return Err(format!("{} expired on {}", c.who(), date(c.not_after)));
    }
    if let Some(b) = &c.bad_critical {
        return Err(format!("{} carries a critical extension the engine does not know ({})", c.who(), b));
    }
    if let Key::Other(why) = &c.key {
        return Err(format!("{} has {}", c.who(), why));
    }
    Ok(())
}

/// The path from cert up to a root; depth counts the authorities below this one.
fn climb(cert: &Cert, chain: &[Cert], used: &mut Vec<usize>, depth: u32, leaf: &Cert, now: i64, roots: &Roots, why: &mut String) -> bool {
    if depth > 8 {
        return false;
    }
    for r in roots.certs.iter() {
        if r.subject == cert.issuer && signed_by(cert, &r.key) {
            return true;
        }
    }
    for (i, c) in chain.iter().enumerate() {
        if used.contains(&i) || c.subject != cert.issuer {
            continue;
        }
        if !signed_by(cert, &c.key) {
            *why = format!("the signature by {} does not check out", c.who());
            continue;
        }
        if let Err(e) = ca_ok(c, now) {
            *why = e;
            continue;
        }
        if let Some(pl) = c.path_len {
            if depth > pl {
                *why = format!("{} may not have that many authorities below it", c.who());
                continue;
            }
        }
        if let Some(nc) = &c.nc {
            if let Some(e) = constrained(nc, &leaf.dns, &leaf.ips) {
                *why = e;
                continue;
            }
        }
        used.push(i);
        if climb(c, chain, used, depth + 1, leaf, now, roots, why) {
            return true;
        }
        used.pop();
    }
    if why.is_empty() {
        let issuer = cert.issuer_name();
        *why = if issuer.is_empty() {
            "it was issued by an authority this device does not trust".to_string()
        } else {
            format!("it was issued by {}, which this device does not trust", issuer)
        };
    }
    false
}

/// The server's chain (leaf first) checked for this host at this time against the roots.
pub fn verify_server(chain: &[Vec<u8>], host: &str, now: i64, roots: &Roots) -> Result<Cert, String> {
    let first = chain.first().ok_or_else(|| "the site sent no certificate".to_string())?;
    let leaf = parse(first).ok_or_else(|| "the site's certificate could not be read".to_string())?;
    let ip: Option<std::net::IpAddr> = host.trim_start_matches('[').trim_end_matches(']').parse().ok();
    let named = match ip {
        Some(std::net::IpAddr::V4(a)) => leaf.ips.iter().any(|x| x.as_slice() == a.octets()),
        Some(std::net::IpAddr::V6(a)) => leaf.ips.iter().any(|x| x.as_slice() == a.octets()),
        None => leaf.dns.iter().any(|d| dns_match(d, host)),
    };
    if !named {
        let names: Vec<String> = leaf.dns.iter().take(3).cloned().collect();
        return Err(if names.is_empty() {
            format!("the certificate does not name {}", host)
        } else {
            format!("the certificate is for {}, not {}", names.join(", "), host)
        });
    }
    if now < leaf.not_before {
        return Err(format!("the certificate is not valid until {} (this device's clock says {})", date(leaf.not_before), date(now)));
    }
    if now > leaf.not_after {
        return Err(format!("the certificate expired on {} (this device's clock says {})", date(leaf.not_after), date(now)));
    }
    if let Some((server, any)) = leaf.eku {
        if !server && !any {
            return Err("the certificate is not for web servers".to_string());
        }
    }
    if let Some(ku) = leaf.ku {
        if ku & 0x80 == 0 {
            return Err("the certificate's key may not sign (key usage)".to_string());
        }
    }
    if let Some(b) = &leaf.bad_critical {
        return Err(format!("the certificate carries a critical extension the engine does not know ({})", b));
    }
    if let Key::Other(why) = &leaf.key {
        return Err(format!("the certificate has {}", why));
    }
    let rest: Vec<Cert> = chain[1..].iter().take(10).filter_map(|d| parse(d)).collect();
    let mut used = Vec::new();
    let mut why = String::new();
    if climb(&leaf, &rest, &mut used, 0, &leaf, now, roots, &mut why) {
        Ok(leaf)
    } else {
        Err(why)
    }
}
