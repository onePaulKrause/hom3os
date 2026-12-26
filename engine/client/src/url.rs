//! Web addresses for the web window, parsed and resolved the way browsers do for http and https
//! (the WHATWG URL rules for those two schemes): stray whitespace dropped, backslashes taken as
//! slashes, user:password@ dropped (never sent), names lowercased and non-ASCII names in their
//! punycode form, dot segments resolved, unsafe characters percent-encoded.

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub query: Option<String>,
    pub frag: Option<String>,
}

fn default_port(scheme: &str) -> u16 {
    if scheme == "https" {
        443
    } else {
        80
    }
}

/// Characters a path keeps as they are; the rest of the printable ASCII is percent-encoded.
fn enc(s: &str, extra: &[u8]) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let keep = b > 0x20 && b < 0x7f && !b"\"<>`{}".contains(&b) && !extra.contains(&b);
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn dot_segments(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let segs: Vec<&str> = path.split('/').collect();
    let n = segs.len();
    for (i, seg) in segs.iter().enumerate() {
        let low = seg.to_ascii_lowercase();
        let dot = *seg == "." || low == "%2e";
        let dotdot = matches!(low.as_str(), ".." | ".%2e" | "%2e." | "%2e%2e");
        if i == 0 {
            continue;
        }
        if dotdot {
            out.pop();
            if i == n - 1 {
                out.push("");
            }
        } else if dot {
            if i == n - 1 {
                out.push("");
            }
        } else {
            out.push(seg);
        }
    }
    format!("/{}", out.join("/"))
}

// Punycode (RFC 3492), encoding only: a non-ASCII label as "xn--" and its code.
fn adapt(mut delta: u32, num: u32, first: bool) -> u32 {
    delta = if first { delta / 700 } else { delta / 2 };
    delta += delta / num;
    let mut k = 0;
    while delta > 455 {
        delta /= 35;
        k += 36;
    }
    k + (36 * delta) / (delta + 38)
}

fn digit(d: u32) -> char {
    if d < 26 {
        (b'a' + d as u8) as char
    } else {
        (b'0' + (d - 26) as u8) as char
    }
}

pub fn punycode(label: &str) -> Option<String> {
    let cps: Vec<u32> = label.chars().map(|c| c as u32).collect();
    let mut out: String = label.chars().filter(|c| c.is_ascii()).collect();
    let b = out.len() as u32;
    let mut h = b;
    if b > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias) = (128u32, 0u32, 72u32);
    while (h as usize) < cps.len() {
        let m = *cps.iter().filter(|c| **c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(h + 1)?)?;
        n = m;
        for c in cps.iter() {
            if *c < n {
                delta = delta.checked_add(1)?;
            }
            if *c == n {
                let mut q = delta;
                let mut k = 36;
                loop {
                    let t = if k <= bias { 1 } else if k >= bias + 26 { 26 } else { k - bias };
                    if q < t {
                        break;
                    }
                    out.push(digit(t + (q - t) % (36 - t)));
                    q = (q - t) / (36 - t);
                    k += 36;
                }
                out.push(digit(q));
                bias = adapt(delta, h + 1, h == b);
                delta = 0;
                h += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    Some(format!("xn--{}", out))
}

fn host_of(raw: &str) -> Result<String, String> {
    if raw.starts_with('[') {
        let inner = raw.trim_start_matches('[').trim_end_matches(']');
        let a: std::net::Ipv6Addr = inner.parse().map_err(|_| format!("{} is not an address", raw))?;
        return Ok(format!("[{}]", a));
    }
    let decoded = pct_decode(raw);
    let lower = decoded.to_lowercase();
    let trimmed = lower.trim_end_matches('.');
    if trimmed.is_empty() {
        return Err("the address has no site name".to_string());
    }
    let mut labels = Vec::new();
    for l in trimmed.split('.') {
        if l.is_empty() {
            return Err(format!("{} is not a site name", raw));
        }
        if l.is_ascii() {
            labels.push(l.to_string());
        } else {
            labels.push(punycode(l).ok_or_else(|| format!("{} is not a site name", raw))?);
        }
    }
    let host = labels.join(".");
    if host.bytes().any(|b| b <= 0x20 || b"#%/:<>?@[\\]^|\"".contains(&b)) || host.len() > 253 {
        return Err(format!("{} is not a site name", raw));
    }
    Ok(host)
}

pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            let v = u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'?');
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn clean(s: &str) -> String {
    s.trim_matches(|c: char| c <= ' ').chars().filter(|c| *c != '\t' && *c != '\n' && *c != '\r').collect()
}

/// The scheme of an address, lowercased, when it has one ("mailto", "javascript", ...).
pub fn scheme_of(s: &str) -> Option<String> {
    let s = clean(s);
    let i = s.find(':')?;
    let sch = &s[..i];
    let mut ch = sch.chars();
    let first = ch.next()?;
    if first.is_ascii_alphabetic() && ch.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
        Some(sch.to_ascii_lowercase())
    } else {
        None
    }
}

fn split_rest(rest: &str) -> (String, Option<String>, Option<String>) {
    let (before_frag, frag) = match rest.find('#') {
        Some(i) => (&rest[..i], Some(rest[i + 1..].to_string())),
        None => (rest, None),
    };
    let (path, query) = match before_frag.find('?') {
        Some(i) => (&before_frag[..i], Some(before_frag[i + 1..].to_string())),
        None => (before_frag, None),
    };
    (path.to_string(), query, frag)
}

impl Url {
    /// An absolute http or https address.
    pub fn parse(input: &str) -> Result<Url, String> {
        let s = clean(input);
        let scheme = scheme_of(&s).ok_or_else(|| "not a web address".to_string())?;
        if scheme != "http" && scheme != "https" {
            return Err(format!("{}: addresses are not opened here (http and https only)", scheme));
        }
        let rest = s[scheme.len() + 1..].replace('\\', "/");
        let rest = rest.trim_start_matches('/');
        let end = rest.find(|c| c == '/' || c == '?' || c == '#').unwrap_or(rest.len());
        let mut auth = &rest[..end];
        if let Some(at) = auth.rfind('@') {
            auth = &auth[at + 1..];
        }
        let (hostpart, port) = if auth.starts_with('[') {
            match auth.find(']') {
                Some(i) => (&auth[..=i], auth[i + 1..].strip_prefix(':').unwrap_or("")),
                None => return Err("an address with a broken IPv6 part".to_string()),
            }
        } else {
            match auth.rfind(':') {
                Some(i) => (&auth[..i], &auth[i + 1..]),
                None => (auth, ""),
            }
        };
        let host = host_of(hostpart)?;
        let port = if port.is_empty() {
            default_port(&scheme)
        } else {
            port.parse::<u16>().map_err(|_| format!("{} is not a port", port))?
        };
        if port == 0 {
            return Err("port 0 is not a port".to_string());
        }
        let (path, query, frag) = split_rest(&rest[end..]);
        let path = if path.is_empty() { "/".to_string() } else { dot_segments(&enc(&path, b"")) };
        Ok(Url {
            scheme,
            host,
            port,
            path,
            query: query.map(|q| enc(&q, b"'")),
            frag: frag.map(|f| enc(&f, b"")),
        })
    }

    /// Another address as written in this page (a link's href, a form's action, an image).
    pub fn join(&self, rel: &str) -> Result<Url, String> {
        let r = clean(rel).replace('\\', "/");
        if let Some(sch) = scheme_of(&r) {
            if sch == "http" || sch == "https" {
                return Url::parse(&r);
            }
            return Err(format!("{}: addresses are not opened here (http and https only)", sch));
        }
        if r.starts_with("//") {
            return Url::parse(&format!("{}:{}", self.scheme, r));
        }
        let mut u = self.clone();
        if r.is_empty() {
            u.frag = None;
            return Ok(u);
        }
        if let Some(f) = r.strip_prefix('#') {
            u.frag = Some(enc(f, b""));
            return Ok(u);
        }
        let (path, query, frag) = split_rest(&r);
        u.frag = frag.map(|f| enc(&f, b""));
        u.query = query.map(|q| enc(&q, b"'"));
        if path.is_empty() {
            if u.query.is_none() {
                u.query = self.query.clone();
            }
            return Ok(u);
        }
        let merged = if path.starts_with('/') {
            path
        } else {
            let base = match self.path.rfind('/') {
                Some(i) => &self.path[..=i],
                None => "/",
            };
            format!("{}{}", base, path)
        };
        u.path = dot_segments(&enc(&merged, b""));
        Ok(u)
    }

    pub fn https(&self) -> bool {
        self.scheme == "https"
    }

    /// The same address over https (an http one on the usual port 80 has its twin on 443);
    /// None for http on another port, which has no secure twin to try.
    pub fn secure_twin(&self) -> Option<Url> {
        if self.https() {
            return Some(self.clone());
        }
        if self.scheme == "http" && self.port == 80 {
            let mut u = self.clone();
            u.scheme = "https".to_string();
            u.port = 443;
            return Some(u);
        }
        None
    }

    /// host[:port], the port only when it is not the scheme's own (the Host header).
    pub fn host_port(&self) -> String {
        if self.port == default_port(&self.scheme) {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn origin(&self) -> String {
        format!("{}://{}", self.scheme, self.host_port())
    }

    /// The path and query a request names.
    pub fn target(&self) -> String {
        match &self.query {
            Some(q) => format!("{}?{}", self.path, q),
            None => self.path.clone(),
        }
    }

    pub fn href(&self) -> String {
        let mut s = format!("{}{}", self.origin(), self.target());
        if let Some(f) = &self.frag {
            s.push('#');
            s.push_str(f);
        }
        s
    }

    /// The address without its fragment (what is fetched; two addresses that differ only after
    /// the # are the same page).
    pub fn page(&self) -> String {
        format!("{}{}", self.origin(), self.target())
    }

    /// The site the address belongs to (its registrable domain, roughly): for cookies, which
    /// are kept to the site of the page shown.
    pub fn site(&self) -> String {
        site_of(&self.host)
    }
}

/// The registries' own two-label suffixes in MULTI_SUFFIX (the rest are companies' hosting
/// suffixes): no certificate may cover all the names under one of these (*.co.uk).
const ICANN_MULTI: usize = 42;

/// A suffix no certificate's wildcard may stand on: one label (com), or a registry's two (co.uk).
/// (Companies' hosting suffixes, such as github.io, keep their own wildcard certificates.)
pub fn registry_suffix(name: &str) -> bool {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    !n.contains('.') || MULTI_SUFFIX[..ICANN_MULTI].contains(&n.as_str())
}

/// Suffixes under which each name is its own site (a short list of the public ones with two
/// labels; one-label suffixes such as com are covered by the rule itself).
const MULTI_SUFFIX: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "me.uk", "ltd.uk", "plc.uk", "net.uk", "com.au", "net.au", "org.au", "edu.au", "gov.au", "co.nz", "org.nz", "co.jp",
    "ne.jp", "or.jp", "ac.jp", "go.jp", "com.br", "net.br", "org.br", "com.cn", "net.cn", "org.cn", "com.mx", "com.ar", "com.tr", "co.in", "net.in", "org.in",
    "co.za", "com.sg", "com.hk", "com.tw", "co.kr", "or.kr", "com.my", "com.ph", "com.vn", "co.id", "github.io", "gitlab.io", "pages.dev", "netlify.app",
    "vercel.app", "herokuapp.com", "blogspot.com", "appspot.com", "cloudfront.net", "azurewebsites.net", "workers.dev", "web.app", "firebaseapp.com",
];

pub fn site_of(host: &str) -> String {
    if host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return host.to_string();
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return host.to_string();
    }
    let last2 = labels[labels.len() - 2..].join(".");
    if MULTI_SUFFIX.contains(&last2.as_str()) {
        labels[labels.len() - 3..].join(".")
    } else {
        last2
    }
}

/// A suffix that is public (no site may set cookies for it).
pub fn public_suffix(domain: &str) -> bool {
    !domain.contains('.') || MULTI_SUFFIX.contains(&domain)
}

/// application/x-www-form-urlencoded for a form's fields.
pub fn form_encode(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (k, v) in pairs.iter() {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(&form_part(k));
        out.push('=');
        out.push_str(&form_part(v));
    }
    out
}

fn form_part(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b' ' => out.push('+'),
            b'*' | b'-' | b'.' | b'_' => out.push(b as char),
            _ if b.is_ascii_alphanumeric() => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}
