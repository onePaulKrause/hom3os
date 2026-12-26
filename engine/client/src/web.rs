//! The web window's network client: HTTP/1.1 over TCP, or over the engine's own TLS for https.
//! Kept apart from the app's client (http.rs, loopback only): its own cookies, never the app's;
//! it never connects to this device or its local network (every address a name resolves to is
//! checked first); bodies and headers have limits; gzip and deflate are undone; connections are
//! kept for the next request to the same site. A window's Web, cookies included, goes when the
//! window closes.

use crate::tls::{self, Tls};
use crate::url::{self, Url};
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

pub const MAX_PAGE: usize = 16 * 1024 * 1024;
pub const MAX_PART: usize = 6 * 1024 * 1024;
pub const MAX_DOWNLOAD: u64 = 2 * 1024 * 1024 * 1024;
const MAX_HEAD: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 10;
pub const CONNECT_S: u64 = 12;
const READ_S: u64 = 25;
/// What the window says it is: no product name, system or chip (the most private
/// choice; sites treat it as a simple browser).
pub const USER_AGENT: &str = "Mozilla/5.0 (compatible; basic browser)";

/// The languages the window asks pages in (Accept-Language): /etc/hom3os/web-language when the
/// device sets one (as "de, en;q=0.8"), else "en".
pub fn accept_language() -> String {
    static LANG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LANG.get_or_init(|| {
        let set = std::fs::read_to_string("/etc/hom3os/web-language").unwrap_or_default();
        let clean: String = set.lines().next().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric() || " ,;=.-".contains(*c)).take(80).collect();
        if clean.trim().is_empty() {
            "en".to_string()
        } else {
            clean.trim().to_string()
        }
    })
    .clone()
}

/// An error that means the address is plain http and the site gave no secure version (or the
/// request carries a password): the window asks the person before it goes over plain http.
pub const HTTP_ONLY: &str = "\u{1}http-only\u{1}";

/// The ports the Fetch standard keeps browsers from (mail, file transfer, remote shells and
/// other services that a page could otherwise talk to across protocols).
pub fn bad_port(p: u16) -> bool {
    const BAD: &[u16] = &[
        0, 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102, 103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135,
        137, 139, 143, 161, 179, 389, 427, 465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993, 995, 1719, 1720,
        1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
    ];
    BAD.contains(&p)
}

/// The day this version of the engine was cut (2026-12-24 00:00 UTC, seconds since 1970; each
/// release moves it on): no certificate is checked against an earlier clock (a device that has
/// lost the date would otherwise take certificates that expired since).
pub const BUILT: i64 = 1_798_070_400;

/// Settings the device (lib.rs, from /etc/hom3/caps.json) or the PC checks (main.rs) give.
#[derive(Clone, Default)]
pub struct Setup {
    /// host:port of an HTTP CONNECT proxy every connection goes through (the network box)
    pub proxy: Option<String>,
    /// false: the device says its internet is off
    pub internet_off: bool,
    /// PC checks only: names that go to a local address and port (test sites on this PC)
    pub test_hosts: Vec<(String, SocketAddr)>,
    /// PC checks only: the time certificates are checked at
    pub test_now: Option<i64>,
}

static SETUP: Mutex<Option<Setup>> = Mutex::new(None);

pub fn set_setup(s: Setup) {
    if let Ok(mut g) = SETUP.lock() {
        *g = Some(s);
    }
}

pub fn setup() -> Setup {
    SETUP.lock().ok().and_then(|g| g.clone()).unwrap_or_default()
}

/// An address on this device or its local network: never reached from the web window.
pub fn local_address(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (64..128).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || o[0] >= 240
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            let v4 = |hi: u16, lo: u16| IpAddr::V4(std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8));
            if let Some(m) = a.to_ipv4_mapped() {
                return local_address(&IpAddr::V4(m));
            }
            // a v4 address carried inside: IPv4-compatible (::a.b.c.d), NAT64 (64:ff9b::/96),
            // 6to4 (2002::/16); NAT64 for local use (64:ff9b:1::/48) is local by its purpose
            if s[..6] == [0, 0, 0, 0, 0, 0] || (s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0]) {
                return local_address(&v4(s[6], s[7]));
            }
            if s[0] == 0x2002 {
                return local_address(&v4(s[1], s[2]));
            }
            a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] & 0xffc0) == 0xfec0
                || (s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1)
        }
    }
}

/// A host that is this device or its local network by its name alone (RFC 6761 localhost,
/// RFC 6762 .local, RFC 8375 .home.arpa, ICANN's .internal, the common .lan) or by its address
/// written as the host. Checked before any connection, also when the network box resolves names.
pub fn local_name(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if let Ok(ip) = h.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        return local_address(&ip);
    }
    h == "localhost" || [".localhost", ".local", ".home.arpa", ".internal", ".lan"].iter().any(|t| h.ends_with(t))
}

/// A host that cannot be on the internet: one label, no dot (an address written as the host
/// aside). Such a name only means something inside a local network.
pub fn dotless(host: &str) -> bool {
    let h = host.trim_end_matches('.');
    !h.contains('.') && h.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>().is_err()
}

// ------------------------------------------------------------------------------------ cookies

#[derive(Clone, Debug)]
struct Cookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    expires: Option<i64>,
    created: u64,
}

/// A window's cookies (RFC 6265): only for the site of the page shown (no third-party
/// cookies), memory only.
#[derive(Default, Clone)]
pub struct Cookies {
    list: Vec<Cookie>,
    n: u64,
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// An HTTP date in any of its three forms, as seconds since 1970.
pub fn http_date(s: &str) -> Option<i64> {
    let mut day = None;
    let mut mon = None;
    let mut year = None;
    let mut hms = None;
    for tok in s.split(|c: char| c == ' ' || c == ',' || c == '-').filter(|t| !t.is_empty()) {
        let low = tok.to_ascii_lowercase();
        if hms.is_none() && tok.contains(':') {
            let p: Vec<i64> = tok.split(':').filter_map(|x| x.parse().ok()).collect();
            if p.len() == 3 {
                hms = Some((p[0], p[1], p[2]));
            }
        } else if mon.is_none() && low.len() >= 3 && MONTHS.contains(&&low[..3]) {
            mon = MONTHS.iter().position(|m| *m == &low[..3]).map(|i| i as i64 + 1);
        } else if let Ok(n) = tok.parse::<i64>() {
            if day.is_none() && tok.len() <= 2 && (1..=31).contains(&n) {
                day = Some(n);
            } else if year.is_none() {
                year = Some(if tok.len() == 2 { if n < 70 { 2000 + n } else { 1900 + n } } else { n });
            }
        }
    }
    let (h, m, sec) = hms?;
    Some(crate::cert::days_from_civil(year?, mon?, day?) * 86400 + h * 3600 + m * 60 + sec)
}

fn domain_match(host: &str, domain: &str) -> bool {
    host == domain || (host.ends_with(domain) && host[..host.len() - domain.len()].ends_with('.') && host.parse::<std::net::Ipv4Addr>().is_err())
}

fn default_path(u: &Url) -> String {
    match u.path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => u.path[..i].to_string(),
    }
}

fn path_match(req: &str, cookie: &str) -> bool {
    req == cookie || (req.starts_with(cookie) && (cookie.ends_with('/') || req[cookie.len()..].starts_with('/')))
}

impl Cookies {
    pub fn count(&self) -> usize {
        self.list.len()
    }

    /// A Set-Cookie header from u.
    pub fn take(&mut self, u: &Url, header: &str, now: i64) {
        let mut parts = header.split(';');
        let first = parts.next().unwrap_or("");
        let (name, value) = match first.split_once('=') {
            Some((n, v)) => (n.trim().to_string(), v.trim().to_string()),
            None => return,
        };
        if name.is_empty() || name.len() + value.len() > 4096 || name.bytes().any(|b| b <= 0x20 || b == b'=' || b == 0x7f) {
            return;
        }
        // no control characters in a value either (RFC 6265bis): it goes back out in a header
        if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return;
        }
        let mut c = Cookie { name, value, domain: u.host.clone(), host_only: true, path: default_path(u), secure: false, expires: None, created: self.n };
        self.n += 1;
        let mut max_age: Option<i64> = None;
        let mut root_path = false;
        for a in parts {
            let (k, v) = match a.split_once('=') {
                Some((k, v)) => (k.trim().to_ascii_lowercase(), v.trim()),
                None => (a.trim().to_ascii_lowercase(), ""),
            };
            match k.as_str() {
                "expires" => c.expires = c.expires.or_else(|| http_date(v)),
                "max-age" => max_age = v.parse::<i64>().ok(),
                "domain" => {
                    let d = v.trim_start_matches('.').to_ascii_lowercase();
                    if d.is_empty() {
                        continue;
                    }
                    if url::public_suffix(&d) || !domain_match(&u.host, &d) {
                        return;
                    }
                    c.domain = d;
                    c.host_only = false;
                }
                "path" if v.starts_with('/') => {
                    c.path = v.to_string();
                    root_path = v == "/";
                }
                "path" => root_path = false,
                "secure" => c.secure = true,
                _ => {}
            }
        }
        if let Some(m) = max_age {
            c.expires = Some(if m <= 0 { 0 } else { now.saturating_add(m) });
        }
        if c.secure && !u.https() {
            return;
        }
        // the name prefixes keep their promises (RFC 6265bis, whatever the case they are written
        // in): __Secure- only with Secure; __Host- with Secure, for this host alone (no Domain)
        // and for the whole of it (Path=/ said)
        let low = c.name.to_ascii_lowercase();
        if (low.starts_with("__secure-") || low.starts_with("__host-")) && !c.secure {
            return;
        }
        if low.starts_with("__host-") && (!c.host_only || !root_path) {
            return;
        }
        self.list.retain(|x| !(x.name == c.name && x.domain == c.domain && x.path == c.path));
        if c.expires.map(|e| e <= now).unwrap_or(false) {
            return;
        }
        self.list.push(c);
        if self.list.len() > 400 {
            self.list.remove(0);
        }
    }

    /// The Cookie header for a request to u, made from a page of the given site.
    pub fn header(&self, u: &Url, now: i64, page_site: &str) -> String {
        if u.site() != page_site {
            return String::new();
        }
        let mut hits: Vec<&Cookie> = self
            .list
            .iter()
            .filter(|c| {
                let dom = if c.host_only { u.host == c.domain } else { domain_match(&u.host, &c.domain) };
                dom && path_match(&u.path, &c.path) && (!c.secure || u.https()) && c.expires.map(|e| e > now).unwrap_or(true)
            })
            .collect();
        hits.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then(a.created.cmp(&b.created)));
        let mut out = String::new();
        for c in hits {
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str(&c.name);
            out.push('=');
            out.push_str(&c.value);
        }
        out
    }
}

// ------------------------------------------------------------------------------ connections

enum Stream {
    Plain(TcpStream),
    Tls(Box<Tls<TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(b),
            Stream::Tls(t) => t.read(b),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(b),
            Stream::Tls(t) => t.write(b),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(t) => t.flush(),
        }
    }
}

struct Conn {
    key: String,
    s: Stream,
    /// bytes read past the last response
    extra: Vec<u8>,
    tls: Option<tls::Info>,
}

/// Why no address of a site took the connection. The telling failure leads (a refusal or no
/// answer says more than a kind of address this device has no route for: a site's IPv6 address
/// on a network without IPv6 fails at once and must not hide why its IPv4 address failed), then
/// what each address did when there were several.
pub fn why_net_all(fails: &[(SocketAddr, io::Error)], host: &str, port: u16) -> String {
    fn rank(e: &io::Error) -> u8 {
        match e.raw_os_error() {
            Some(111) => 0,
            Some(110) => 1,
            Some(113) => 3,
            Some(101) => 5,
            _ => match e.kind() {
                io::ErrorKind::ConnectionRefused => 0,
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => 1,
                _ => 2,
            },
        }
    }
    fn short(e: &io::Error) -> String {
        match (e.raw_os_error(), e.kind()) {
            (Some(111), _) | (_, io::ErrorKind::ConnectionRefused) => "refused".to_string(),
            (Some(110), _) | (_, io::ErrorKind::TimedOut) | (_, io::ErrorKind::WouldBlock) => format!("no answer in {} s", CONNECT_S),
            (Some(113), _) => "unreachable".to_string(),
            (Some(101), _) => "no route from here".to_string(),
            _ => e.to_string(),
        }
    }
    let best = match fails.iter().min_by_key(|(_, e)| rank(e)) {
        Some((_, e)) => e,
        None => return format!("{} could not be reached.", host),
    };
    let head = match (best.raw_os_error(), best.kind()) {
        (Some(101), _) => "No internet: this device has no route out. Is the internet on in HOM3OS?".to_string(),
        (Some(111), _) | (_, io::ErrorKind::ConnectionRefused) => format!("{} refused the connection (port {}).", host, port),
        (Some(110), _) | (_, io::ErrorKind::TimedOut) | (_, io::ErrorKind::WouldBlock) => format!("{} did not answer (port {}, {} s).", host, port, CONNECT_S),
        (Some(113), _) => format!("{} cannot be reached from here.", host),
        _ => format!("The connection to {} failed: {}", host, best),
    };
    if fails.len() < 2 {
        return head;
    }
    let each: Vec<String> = fails.iter().map(|(a, e)| format!("{}: {}", a.ip(), short(e))).collect();
    format!("{} Its addresses: {}.", head, each.join("; "))
}

fn why_net(e: &io::Error, host: &str) -> String {
    match e.raw_os_error() {
        Some(101) => "No internet: this device has no route out. Is the internet on in HOM3OS?".to_string(),
        Some(111) => format!("{} refused the connection.", host),
        Some(113) => format!("{} cannot be reached from here.", host),
        Some(110) => format!("{} did not answer in time.", host),
        _ => match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => format!("{} did not answer in time.", host),
            io::ErrorKind::ConnectionRefused => format!("{} refused the connection.", host),
            _ => format!("The connection to {} failed: {}", host, e),
        },
    }
}

fn read_line(s: &mut Stream, extra: &mut Vec<u8>, max: usize) -> Result<String, String> {
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(i) = extra.windows(2).position(|w| w == b"\r\n") {
            let line = String::from_utf8_lossy(&extra[..i]).to_string();
            extra.drain(..i + 2);
            return Ok(line);
        }
        if extra.len() > max {
            return Err("the site sent a line too long".to_string());
        }
        let n = s.read(&mut tmp).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("closed".to_string());
        }
        extra.extend_from_slice(&tmp[..n]);
    }
}

/// Where a request's body goes: memory (with its limit) or a file being saved.
pub enum Sink<'a> {
    Mem(usize),
    File(&'a mut std::fs::File, u64),
}

pub struct Resp {
    pub url: Url,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub saved: u64,
    pub tls: Option<tls::Info>,
    /// a navigation stopped at the headers: a file to save, not a page (its body not read)
    pub cut: bool,
}

/// A navigation's answer that is a file to save, by its headers.
fn is_file(headers: &[(String, String)]) -> bool {
    let get = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.to_ascii_lowercase());
    if get("content-disposition").map(|d| d.trim_start().starts_with("attachment")).unwrap_or(false) {
        return true;
    }
    let mime = get("content-type").unwrap_or_default();
    let mime = mime.split(';').next().unwrap_or("").trim().to_string();
    !(mime.is_empty()
        || mime.starts_with("text/")
        || matches!(mime.as_str(), "application/xhtml+xml" | "image/png" | "image/jpeg" | "image/jpg" | "application/json" | "application/xml" | "application/javascript"))
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The media type without parameters, lowercase ("text/html").
    pub fn mime(&self) -> String {
        self.header("content-type").unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase()
    }
}

/// A window's network side: its cookies and its open connections.
#[derive(Default)]
pub struct Web {
    pub cookies: Cookies,
    /// the sites the person let open over plain http in this window (one tap each; never kept)
    pub http_ok: Vec<String>,
    pool: Vec<Conn>,
    /// the site of the page shown (cookies go to it alone)
    pub page_site: String,
    pub bytes_in: u64,
    /// a helper's record of the cookies it took (address, Set-Cookie), for the window's own jar
    cookie_log: Option<Vec<(Url, String)>>,
}

impl Web {
    /// The time certificates are checked against: the device's clock, never earlier than the
    /// engine's own build (the PC checks set their own).
    pub fn now() -> i64 {
        setup().test_now.unwrap_or_else(|| Web::clock().max(BUILT))
    }

    /// What the device's clock says (seconds since 1970; 0 when it cannot say).
    pub fn clock() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
    }

    /// A certificate's date problem, as the page says it when the device's clock (`clock`) is
    /// behind the day this engine was built: the check used that day, and the page says so.
    /// Any other message is left as it is.
    pub fn behind_note(e: &str, clock: i64) -> String {
        let at = match e.find(" (this device's clock says ") {
            Some(i) if clock < BUILT => i,
            _ => return e.to_string(),
        };
        let close = e[at..].find(')').map(|j| at + j + 1).unwrap_or(e.len());
        format!(
            "{}{}. This device's clock is behind (it says {}), so the certificate was checked against {}, the day this engine was built.",
            &e[..at],
            e[close..].trim_end_matches('.'),
            crate::cert::date(clock),
            crate::cert::date(BUILT)
        )
    }

    /// Why the window does not go to this address at all, if it does not: internet off, this
    /// device or its local network, a name with no dot, a port of another kind of service.
    pub fn refused(u: &Url) -> Option<String> {
        let st = setup();
        if st.internet_off {
            return Some("Internet is off on this device (HOM3OS).".to_string());
        }
        let test = st.test_hosts.iter().any(|(h, _)| *h == u.host);
        if !test {
            if local_name(&u.host) {
                return Some(format!("{} is on this device or its local network; the web window does not go there.", u.host));
            }
            if dotless(&u.host) {
                return Some(format!("{} is not an address on the internet (those have a dot, as in example.com).", u.host));
            }
        }
        if bad_port(u.port) {
            return Some(format!("{} names port {}, which belongs to another kind of service (mail, file transfer, a remote shell): the web window does not go there.", u.host, u.port));
        }
        None
    }

    fn connect(&mut self, u: &Url) -> Result<Conn, String> {
        let st = setup();
        if let Some(why) = Web::refused(u) {
            return Err(why);
        }
        let host = u.host.trim_start_matches('[').trim_end_matches(']').to_string();
        let test = st.test_hosts.iter().find(|(h, _)| *h == u.host);
        let tcp = if let Some((_, a)) = test {
            TcpStream::connect_timeout(a, Duration::from_secs(CONNECT_S)).map_err(|e| why_net(&e, &u.host))?
        } else if let Some(p) = st.proxy.as_ref() {
            // through the network box: it resolves the name and must keep to the internet
            let pa: Vec<SocketAddr> = p.to_socket_addrs().map_err(|e| format!("The network box ({}) cannot be found: {}", p, e))?.collect();
            let a = pa.first().ok_or_else(|| format!("The network box ({}) cannot be found.", p))?;
            let mut s = TcpStream::connect_timeout(a, Duration::from_secs(CONNECT_S)).map_err(|e| format!("The network box does not answer: {}", e))?;
            let _ = s.set_read_timeout(Some(Duration::from_secs(READ_S)));
            let hp = format!("{}:{}", u.host, u.port);
            let req = format!("CONNECT {} HTTP/1.1\r\nHost: {}\r\n\r\n", hp, hp);
            s.write_all(req.as_bytes()).map_err(|e| why_net(&e, &u.host))?;
            let mut st = Stream::Plain(s);
            let mut extra = Vec::new();
            let status = read_line(&mut st, &mut extra, MAX_HEAD).map_err(|e| format!("The network box failed: {}", e))?;
            loop {
                let l = read_line(&mut st, &mut extra, MAX_HEAD).map_err(|e| format!("The network box failed: {}", e))?;
                if l.is_empty() {
                    break;
                }
            }
            if !status.split_whitespace().nth(1).map(|c| c.starts_with('2')).unwrap_or(false) {
                return Err(format!("The network box would not reach {}: {}", u.host, status));
            }
            match st {
                Stream::Plain(s) => s,
                Stream::Tls(_) => return Err("unreachable".to_string()),
            }
        } else {
            let addrs: Vec<SocketAddr> = (host.as_str(), u.port).to_socket_addrs().map_err(|_| format!("{} could not be found (the name lookup failed).", u.host))?.collect();
            if addrs.is_empty() {
                return Err(format!("{} could not be found.", u.host));
            }
            if addrs.iter().any(|a| local_address(&a.ip())) {
                return Err(format!("{} is on this device or its local network; the web window does not go there.", u.host));
            }
            let mut fails: Vec<(SocketAddr, io::Error)> = Vec::new();
            let mut got = None;
            for a in addrs.iter().take(4) {
                match TcpStream::connect_timeout(a, Duration::from_secs(CONNECT_S)) {
                    Ok(s) => {
                        got = Some(s);
                        break;
                    }
                    Err(e) => fails.push((*a, e)),
                }
            }
            match got {
                Some(s) => s,
                None => return Err(why_net_all(&fails, &u.host, u.port)),
            }
        };
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(READ_S)));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(READ_S)));
        let _ = tcp.set_nodelay(true);
        let key = u.origin();
        if u.https() {
            // the certificate's dates against the device's clock, never earlier than the day
            // this engine was built; a page that says a date also says when that floor was used
            let opts = tls::Opts { now: Some(Web::now()), ..Default::default() };
            let t = Tls::connect(tcp, &host, &opts).map_err(|e| if st.test_now.is_none() { Web::behind_note(&e, Web::clock()) } else { e })?;
            let info = t.info.clone();
            Ok(Conn { key, s: Stream::Tls(Box::new(t)), extra: Vec::new(), tls: Some(info) })
        } else {
            Ok(Conn { key, s: Stream::Plain(tcp), extra: Vec::new(), tls: None })
        }
    }

    /// One request and its answer (no redirects followed). A kept connection that turns out to
    /// be closed is replaced once for a GET.
    pub fn exchange(&mut self, method: &str, u: &Url, body: Option<(&[u8], &str)>, referer: Option<&Url>, sink: &mut Sink, nav: bool) -> Result<Resp, String> {
        let key = u.origin();
        let pooled = self.pool.iter().position(|c| c.key == key).map(|i| self.pool.remove(i));
        let reused = pooled.is_some();
        let mut conn = match pooled {
            Some(c) => c,
            None => self.connect(u)?,
        };
        match self.over(&mut conn, method, u, body, referer, sink, nav) {
            Ok((r, keep)) => {
                if keep {
                    self.pool.retain(|c| c.key != key);
                    self.pool.push(conn);
                    if self.pool.len() > 6 {
                        self.pool.remove(0);
                    }
                }
                Ok(r)
            }
            Err(e) if reused && e == "closed" && method == "GET" => {
                let mut fresh = self.connect(u)?;
                let (r, keep) = self.over(&mut fresh, method, u, body, referer, sink, nav).map_err(|e| if e == "closed" { format!("{} closed the connection.", u.host) } else { e })?;
                if keep {
                    self.pool.push(fresh);
                }
                Ok(r)
            }
            Err(e) if e == "closed" => Err(format!("{} closed the connection without an answer.", u.host)),
            Err(e) => Err(e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn over(&mut self, conn: &mut Conn, method: &str, u: &Url, body: Option<(&[u8], &str)>, referer: Option<&Url>, sink: &mut Sink, nav: bool) -> Result<(Resp, bool), String> {
        let mut req = format!("{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\n", method, u.target(), u.host_port(), USER_AGENT);
        req.push_str(&format!("Accept: text/html,application/xhtml+xml,image/png,image/jpeg,image/svg+xml,text/css,*/*;q=0.8\r\nAccept-Language: {}\r\n", accept_language()));
        let saving = matches!(sink, Sink::File(..));
        req.push_str(if saving { "Accept-Encoding: identity\r\n" } else { "Accept-Encoding: gzip, deflate\r\n" });
        // cookies only where the connection is encrypted: over plain http none is sent or kept
        let jar = if u.https() { self.cookies.header(u, Web::now(), &self.page_site) } else { String::new() };
        if !jar.is_empty() {
            req.push_str("Cookie: ");
            req.push_str(&jar);
            req.push_str("\r\n");
        }
        if let Some(r) = referer {
            // the origin only, and never from https to http (strict-origin-when-cross-origin)
            if !(r.https() && !u.https()) {
                let send = if r.origin() == u.origin() { r.page() } else { format!("{}/", r.origin()) };
                req.push_str(&format!("Referer: {}\r\n", send));
            }
        }
        if let Some((b, ct)) = body {
            req.push_str(&format!("Content-Type: {}\r\nContent-Length: {}\r\n", ct, b.len()));
            if let Some(r) = referer {
                req.push_str(&format!("Origin: {}\r\n", r.origin()));
            }
        }
        req.push_str("Connection: keep-alive\r\n\r\n");
        let mut out = req.into_bytes();
        if let Some((b, _)) = body {
            out.extend_from_slice(b);
        }
        conn.s.write_all(&out).map_err(|e| if e.kind() == io::ErrorKind::BrokenPipe || e.kind() == io::ErrorKind::ConnectionReset { "closed".to_string() } else { why_net(&e, &u.host) })?;
        let _ = conn.s.flush();
        // status (skipping 1xx), then headers
        let (status, headers) = loop {
            let line = read_line(&mut conn.s, &mut conn.extra, MAX_HEAD)?;
            let mut it = line.split_whitespace();
            let ver = it.next().unwrap_or("");
            if !ver.starts_with("HTTP/1.") {
                return Err(format!("{} did not answer in HTTP/1.1.", u.host));
            }
            let status: u16 = it.next().and_then(|c| c.parse().ok()).ok_or_else(|| format!("{} sent an answer that cannot be read.", u.host))?;
            let mut headers = Vec::new();
            let mut size = 0;
            loop {
                let h = read_line(&mut conn.s, &mut conn.extra, MAX_HEAD).map_err(|e| if e == "closed" { format!("{} closed the connection mid-answer.", u.host) } else { e })?;
                if h.is_empty() {
                    break;
                }
                size += h.len();
                if size > MAX_HEAD || headers.len() > 200 {
                    return Err(format!("{} sent headers too large.", u.host));
                }
                if let Some((k, v)) = h.split_once(':') {
                    headers.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
            if (100..200).contains(&status) {
                continue;
            }
            break (status, headers);
        };
        let get = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.to_ascii_lowercase());
        // cookies from the site of the page shown only (no third-party cookies), and only over
        // https
        if u.https() && u.site() == self.page_site {
            for (k, v) in headers.iter() {
                if k.eq_ignore_ascii_case("set-cookie") {
                    self.cookies.take(u, v, Web::now());
                    if let Some(log) = self.cookie_log.as_mut() {
                        log.push((u.clone(), v.clone()));
                    }
                }
            }
        }
        if nav && !(300..400).contains(&status) && is_file(&headers) {
            // a file, not a page: the person is asked first; this connection is not reused
            return Ok((Resp { url: u.clone(), status, headers, body: Vec::new(), saved: 0, tls: conn.tls.clone(), cut: true }, false));
        }
        let close = get("connection").map(|c| c.contains("close")).unwrap_or(false);
        let no_body = method == "HEAD" || status == 204 || status == 304;
        let chunked = get("transfer-encoding").map(|t| t.contains("chunked")).unwrap_or(false);
        let length: Option<u64> = get("content-length").and_then(|l| l.trim().parse().ok());
        let (limit_mem, mut file) = match sink {
            Sink::Mem(l) => (*l, None),
            Sink::File(f, cap) => (0usize, Some((&mut **f, *cap))),
        };
        let mut body: Vec<u8> = Vec::new();
        let mut saved: u64 = 0;
        let mut put = |data: &[u8], body: &mut Vec<u8>| -> Result<(), String> {
            match file.as_mut() {
                Some((f, cap)) => {
                    saved += data.len() as u64;
                    if saved > *cap {
                        return Err("The file is larger than the engine saves.".to_string());
                    }
                    f.write_all(data).map_err(|e| format!("The file could not be written: {}", e))
                }
                None => {
                    if body.len() + data.len() > limit_mem {
                        return Err(format!("{} sent more than the engine takes for one part ({} MB).", u.host, limit_mem / (1024 * 1024)));
                    }
                    body.extend_from_slice(data);
                    Ok(())
                }
            }
        };
        let mut tmp = vec![0u8; 16384];
        let mut keep = !close;
        if no_body {
        } else if chunked {
            loop {
                let line = read_line(&mut conn.s, &mut conn.extra, 4096).map_err(|e| if e == "closed" { format!("{} cut the page short.", u.host) } else { e })?;
                let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| format!("{} sent a broken chunk.", u.host))?;
                if size == 0 {
                    loop {
                        let t = read_line(&mut conn.s, &mut conn.extra, MAX_HEAD)?;
                        if t.is_empty() {
                            break;
                        }
                    }
                    break;
                }
                let mut left = size;
                while left > 0 {
                    if conn.extra.is_empty() {
                        let n = conn.s.read(&mut tmp).map_err(|e| why_net(&e, &u.host))?;
                        if n == 0 {
                            return Err(format!("{} cut the page short.", u.host));
                        }
                        conn.extra.extend_from_slice(&tmp[..n]);
                    }
                    let take = left.min(conn.extra.len());
                    let part: Vec<u8> = conn.extra.drain(..take).collect();
                    put(&part, &mut body)?;
                    left -= take;
                }
                let _ = read_line(&mut conn.s, &mut conn.extra, 16)?;
            }
        } else if let Some(len) = length {
            let mut left = len;
            while left > 0 {
                if conn.extra.is_empty() {
                    let n = conn.s.read(&mut tmp).map_err(|e| why_net(&e, &u.host))?;
                    if n == 0 {
                        return Err(format!("{} cut the page short.", u.host));
                    }
                    conn.extra.extend_from_slice(&tmp[..n]);
                }
                let take = (left as usize).min(conn.extra.len());
                let part: Vec<u8> = conn.extra.drain(..take).collect();
                put(&part, &mut body)?;
                left -= take as u64;
            }
        } else {
            // to the end of the connection
            keep = false;
            let first: Vec<u8> = conn.extra.drain(..).collect();
            put(&first, &mut body)?;
            loop {
                let n = match conn.s.read(&mut tmp) {
                    Ok(n) => n,
                    Err(e) => return Err(why_net(&e, &u.host)),
                };
                if n == 0 {
                    break;
                }
                put(&tmp[..n], &mut body)?;
            }
        }
        self.bytes_in += body.len() as u64 + saved;
        if !saving {
            if let Some(enc) = get("content-encoding") {
                let enc = enc.trim().to_string();
                if enc == "gzip" || enc == "x-gzip" {
                    body = gunzip(&body, limit_mem).map_err(|e| format!("{} sent a page that would not unpack ({}).", u.host, e))?;
                } else if enc == "deflate" {
                    body = crate::inflate::zlib_decompress(&body, limit_mem)
                        .or_else(|_| crate::inflate::inflate(&body, 0, limit_mem).map(|(v, _)| v))
                        .map_err(|e| format!("{} sent a page that would not unpack ({}).", u.host, e))?;
                } else if enc != "identity" && !enc.is_empty() {
                    return Err(format!("{} packed the page in a way the engine does not unpack ({}).", u.host, enc));
                }
            }
        }
        Ok((Resp { url: u.clone(), status, headers, body, saved, tls: conn.tls.clone(), cut: false }, keep))
    }

    /// A part of a page (stylesheet, image), following redirects.
    pub fn fetch(&mut self, method: &str, u: &Url, body: Option<(&[u8], &str)>, referer: Option<&Url>, limit: usize) -> Result<Resp, String> {
        self.fetch_any(method, u, body, referer, limit, None)
    }

    /// A page the person goes to, following redirects; a file is stopped at its headers. A plain
    /// http address is tried over https first (HTTPS-first): only a site the person let open
    /// over http in this window goes there without asking, and a form with a password asks
    /// each time (`secret`; `ok_http`: the person said yes to this very request).
    #[allow(clippy::too_many_arguments)]
    pub fn fetch_nav(&mut self, method: &str, u: &Url, body: Option<(&[u8], &str)>, referer: Option<&Url>, limit: usize, secret: bool, ok_http: bool) -> Result<Resp, String> {
        self.fetch_any(method, u, body, referer, limit, Some((secret, ok_http)))
    }

    /// A request, following redirects (POST becomes GET after 301, 302 and 303); `nav` for a
    /// page the person goes to (secret, ok_http: fetch_nav).
    fn fetch_any(&mut self, method: &str, u: &Url, body: Option<(&[u8], &str)>, referer: Option<&Url>, limit: usize, nav: Option<(bool, bool)>) -> Result<Resp, String> {
        let mut method = method.to_string();
        let mut url = u.clone();
        let mut body: Option<(Vec<u8>, String)> = body.map(|(b, c)| (b.to_vec(), c.to_string()));
        let mut referer = referer.cloned();
        let (secret, ok_http) = nav.unwrap_or((false, false));
        let nav = nav.is_some();
        // the request still carries the form's password: in its body, or (a form sent with GET)
        // in the address it started at; a redirect that drops the body no longer does
        let mut carries = secret;
        // plain http addresses already tried over https on this way (a site that sends its
        // secure address back to plain http has no secure version)
        let mut tried: Vec<String> = Vec::new();
        for _ in 0..=MAX_REDIRECTS {
            let b = body.as_ref().map(|(b, c)| (b.as_slice(), c.as_str()));
            if nav && !url.https() {
                if let Some(why) = Web::refused(&url) {
                    return Err(why);
                }
                let let_through = ok_http || (!carries && self.http_ok.iter().any(|s| *s == url.site()));
                if !let_through {
                    let page = url.page();
                    match url.secure_twin() {
                        Some(up) if !tried.contains(&page) => {
                            tried.push(page);
                            url = up;
                        }
                        Some(_) => return Err(format!("{}{} sends its secure address back to plain http.", HTTP_ONLY, url.host)),
                        None => return Err(format!("{}{} names a port ({}) that has no secure twin to try.", HTTP_ONLY, url.host, url.port)),
                    }
                }
            }
            if nav {
                self.page_site = url.site();
            }
            let upgraded = nav && url.https() && tried.last().map(|p| url.page() == Url::parse(p).ok().and_then(|t| t.secure_twin()).map(|t| t.page()).unwrap_or_default()).unwrap_or(false);
            let r = match self.exchange(&method, &url, b, referer.as_ref(), &mut Sink::Mem(limit), nav) {
                Ok(r) => r,
                // the secure twin tried for a plain http address: it has none (no answer over
                // https, or not a certificate this device trusts)
                Err(e) if upgraded => return Err(format!("{}{}", HTTP_ONLY, e)),
                Err(e) => return Err(e),
            };
            if matches!(r.status, 301 | 302 | 303 | 307 | 308) {
                if let Some(loc) = r.header("location") {
                    let next = url.join(loc).map_err(|e| format!("{} sent the page elsewhere, to an address that is not opened here ({}).", url.host, e))?;
                    if r.status == 303 || ((r.status == 301 || r.status == 302) && method == "POST") {
                        method = "GET".to_string();
                        body = None;
                    }
                    if body.is_none() {
                        carries = false;
                    }
                    referer = Some(url.clone());
                    let frag = url.frag.clone();
                    url = next;
                    if url.frag.is_none() {
                        url.frag = frag;
                    }
                    continue;
                }
            }
            return Ok(r);
        }
        Err(format!("{} sent the page round too many redirects.", u.host))
    }

    /// A helper for a page's parts (stylesheets, pictures), fetching beside others on a thread
    /// of its own: the window's cookies as they stand (sent by the same rules), the page's site,
    /// connections of its own. Everything else it does goes through the same guards (refused
    /// names and addresses, the certificate checks, the size limits).
    pub fn helper(&self) -> Web {
        Web { cookies: self.cookies.clone(), http_ok: Vec::new(), pool: Vec::new(), page_site: self.page_site.clone(), bytes_in: 0, cookie_log: Some(Vec::new()) }
    }

    /// A helper's work taken back: the cookies the page's site set through it (taken again here,
    /// by the same rule: over https, from the page's own site), what it read, and its kept
    /// connections (one to a site, six at most; the rest closed politely).
    pub fn adopt(&mut self, mut h: Web) {
        let now = Web::now();
        for (u, v) in h.cookie_log.take().unwrap_or_default() {
            if u.https() && u.site() == self.page_site {
                self.cookies.take(&u, &v, now);
            }
        }
        self.bytes_in += h.bytes_in;
        for mut c in std::mem::take(&mut h.pool) {
            if self.pool.len() < 6 && !self.pool.iter().any(|k| k.key == c.key) {
                self.pool.push(c);
            } else if let Stream::Tls(t) = &mut c.s {
                t.close();
            }
        }
    }

    /// Close every kept connection (politely, for TLS).
    pub fn close_all(&mut self) {
        for c in self.pool.iter_mut() {
            if let Stream::Tls(t) = &mut c.s {
                t.close();
            }
        }
        self.pool.clear();
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// A gzip member (RFC 1952) undone.
pub fn gunzip(d: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    if d.len() < 18 || d[0] != 0x1f || d[1] != 0x8b || d[2] != 8 {
        return Err("not gzip".to_string());
    }
    let flg = d[3];
    let mut i = 10;
    if flg & 4 != 0 {
        let xl = *d.get(i).ok_or("short")? as usize | ((*d.get(i + 1).ok_or("short")? as usize) << 8);
        i += 2 + xl;
    }
    for bit in [8u8, 16] {
        if flg & bit != 0 {
            while *d.get(i).ok_or("short")? != 0 {
                i += 1;
            }
            i += 1;
        }
    }
    if flg & 2 != 0 {
        i += 2;
    }
    if i >= d.len() {
        return Err("short".to_string());
    }
    crate::inflate::inflate(d, i, limit).map(|(v, _)| v)
}
