//! Loopback-only HTTP/1.1 client for the native front end.
//! - Connects to 127.0.0.1 and nowhere else; paths only, never URLs.
//! - Cookies live in memory only (a reboot or a restart means a new login).
//! - Cookie values are never printed or logged.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::time::Duration;

pub const MAX_BODY: usize = 8 * 1024 * 1024;

pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        let n = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| k.to_ascii_lowercase() == n).map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
pub struct Jar {
    cookies: Vec<(String, String)>,
}

impl Jar {
    pub fn count(&self) -> usize {
        self.cookies.len()
    }

    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    fn header(&self) -> String {
        let mut out = String::new();
        for (k, v) in self.cookies.iter() {
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str(k);
            out.push('=');
            out.push_str(v);
        }
        out
    }

    /// Set-Cookie: name=value; attrs... (Max-Age=0 or an empty value deletes it).
    pub fn take(&mut self, set_cookie: &str) {
        let first = set_cookie.split(';').next().unwrap_or("");
        let mut kv = first.splitn(2, '=');
        let name = kv.next().unwrap_or("").trim().to_string();
        let value = kv.next().unwrap_or("").trim().trim_matches('"').to_string();
        if name.is_empty() || name.bytes().any(|b| b <= 0x20 || b == b';' || b == b',') {
            return;
        }
        let lower = set_cookie.to_ascii_lowercase();
        let expired = lower.contains("max-age=0") || lower.contains("max-age=-");
        self.cookies.retain(|(k, _)| *k != name);
        if !expired && !value.is_empty() {
            self.cookies.push((name, value));
        }
    }
}

/// A path the client may request: absolute path on this app, no scheme, no host.
pub fn safe_path(p: &str) -> bool {
    p.starts_with('/') && !p.starts_with("//") && !p.contains('\\') && p.bytes().all(|b| b > 0x20 && b < 0x7F)
}

/// A Location header turned into a path on this app, or None if it leaves the device.
pub fn local_location(loc: &str, port: u16) -> Option<String> {
    let loc = loc.trim();
    if safe_path(loc) {
        return Some(loc.to_string());
    }
    for host in ["127.0.0.1", "localhost"].iter() {
        for prefix in [format!("http://{}:{}", host, port), format!("http://{}", host)].iter() {
            if let Some(rest) = loc.strip_prefix(prefix.as_str()) {
                if rest.is_empty() {
                    return Some("/".to_string());
                }
                if safe_path(rest) {
                    return Some(rest.to_string());
                }
            }
        }
    }
    None
}

/// multipart/form-data as a browser sends it: (body, content type). Names and file names lose
/// quotes and line breaks; file parts are application/octet-stream.
pub fn multipart(fields: &[(String, String)], files: &[(String, String, Vec<u8>)], seed: u64) -> (Vec<u8>, String) {
    let boundary = format!("----hom3form{:016x}", seed ^ 0x9e37_79b9_7f4a_7c15);
    let clean = |s: &str| -> String { s.chars().filter(|c| *c != '\r' && *c != '\n').map(|c| if c == '"' { '\'' } else { c }).collect() };
    let mut b: Vec<u8> = Vec::new();
    for (k, v) in fields.iter() {
        b.extend_from_slice(format!("--{}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n", boundary, clean(k)).as_bytes());
        b.extend_from_slice(v.as_bytes());
        b.extend_from_slice(b"\r\n");
    }
    for (k, fname, data) in files.iter() {
        b.extend_from_slice(
            format!("--{}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n", boundary, clean(k), clean(fname)).as_bytes(),
        );
        b.extend_from_slice(data);
        b.extend_from_slice(b"\r\n");
    }
    b.extend_from_slice(format!("--{}--\r\n", boundary).as_bytes());
    (b, format!("multipart/form-data; boundary={}", boundary))
}

/// One request for the worker thread: what to send and where to answer.
struct Job {
    port: u16,
    method: String,
    path: String,
    body: Option<Vec<u8>>,
    ctype: String,
    cookie: String,
    panel: String,
    reply: std::sync::mpsc::Sender<Result<Resp, String>>,
}

/// The one worker thread that talks to the app (its queue), and how many workers were left
/// behind on a request that never answered (each ends by itself when that request does).
static WORKER: std::sync::Mutex<Option<std::sync::mpsc::Sender<Job>>> = std::sync::Mutex::new(None);
static STUCK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const DEADLINE_S: u64 = 12;
/// The longest one read waits (the loop goes on until READ_WAIT_S pass without data).
const READ_SLICE_MS: u64 = 200;
/// How long an answer may go without data before it is given up (the one 8 s wait before).
const READ_WAIT_S: u64 = 8;

fn worker() -> Option<std::sync::mpsc::Sender<Job>> {
    let mut w = WORKER.lock().ok()?;
    if w.is_none() {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let spawned = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || {
            // ends when its queue is dropped (replaced after a request that never answered)
            while let Ok(j) = rx.recv() {
                let r = exchange(j.port, &j.method, &j.path, j.body.as_deref(), &j.ctype, &j.cookie, &j.panel);
                let _ = j.reply.send(r);
            }
        });
        if spawned.is_err() {
            return None;
        }
        *w = Some(tx);
    }
    w.clone()
}

/// A request to the app, made by the worker thread: the caller (the drawing thread) waits at
/// most DEADLINE_S seconds, so a request that never completes cannot freeze the screen; the
/// late worker is set aside and the next request gets a fresh one. Cookies are read before and
/// taken after, on the caller's thread.
pub fn request(port: u16, method: &str, path: &str, body: Option<&[u8]>, ctype: &str, jar: &mut Jar) -> Result<Resp, String> {
    // the size this request is for (the monitor's or the panel's)
    request_as(port, method, path, body, ctype, jar, crate::gfx::panel_header())
}

/// A request as a browser makes it, for the page's own scripts: the app's answer itself (HTML,
/// JSON, a fragment), never the engine's view of it; the session's cookie and the script's own
/// headers (HX-Request and the like) go with it.
#[cfg_attr(not(quickjs), allow(dead_code))]
pub fn request_plain(port: u16, method: &str, path: &str, body: Option<&[u8]>, ctype: &str, headers: &[(String, String)], jar: &mut Jar) -> Result<Resp, String> {
    let mut marker = String::from(PLAIN);
    for (k, v) in headers.iter() {
        let low = k.to_ascii_lowercase();
        let allowed = !k.is_empty()
            && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !matches!(low.as_str(), "host" | "cookie" | "content-length" | "content-type" | "connection" | "transfer-encoding")
            && !v.contains('\r')
            && !v.contains('\n');
        if allowed {
            marker.push('\n');
            marker.push_str(k);
            marker.push_str(": ");
            marker.push_str(v);
        }
    }
    request_as(port, method, path, body, ctype, jar, marker)
}

/// Marks a browser-like request where the panel's size would be (the job carries it as is).
const PLAIN: &str = "plain";

fn request_as(port: u16, method: &str, path: &str, body: Option<&[u8]>, ctype: &str, jar: &mut Jar, panel: String) -> Result<Resp, String> {
    use std::sync::atomic::Ordering;
    if !safe_path(path) {
        return Err(format!("refused path {:?}", path));
    }
    let cookie = jar.header();
    let resp = if STUCK.load(Ordering::Relaxed) >= 3 {
        // three workers already wait on requests that never answered: no more threads
        exchange(port, method, path, body, ctype, &cookie, &panel)?
    } else {
        match worker() {
            Some(w) => {
                let (tx, rx) = std::sync::mpsc::channel();
                let job = Job {
                    port,
                    method: method.to_string(),
                    path: path.to_string(),
                    body: body.map(|b| b.to_vec()),
                    ctype: ctype.to_string(),
                    cookie: cookie.clone(),
                    panel: panel.clone(),
                    reply: tx,
                };
                if w.send(job).is_err() {
                    if let Ok(mut g) = WORKER.lock() {
                        *g = None;
                    }
                    exchange(port, method, path, body, ctype, &cookie, &panel)?
                } else {
                    match rx.recv_timeout(Duration::from_secs(DEADLINE_S)) {
                        Ok(r) => r?,
                        Err(_) => {
                            STUCK.fetch_add(1, Ordering::SeqCst);
                            if let Ok(mut g) = WORKER.lock() {
                                *g = None; // the next request gets a fresh worker
                            }
                            eprintln!("engine: the app did not answer {} {} within {} s", method, path, DEADLINE_S);
                            return Err("The app did not answer in time.".to_string());
                        }
                    }
                }
            }
            None => exchange(port, method, path, body, ctype, &cookie, &panel)?,
        }
    };
    for (k, v) in resp.headers.iter() {
        if k.eq_ignore_ascii_case("set-cookie") {
            jar.take(v);
        }
    }
    Ok(resp)
}

/// One request and its whole answer over a fresh connection (Connection: close).
fn exchange(port: u16, method: &str, path: &str, body: Option<&[u8]>, ctype: &str, ck: &str, panel: &str) -> Result<Resp, String> {
    let addr = SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 1), port);
    let mut s = TcpStream::connect_timeout(&addr.into(), Duration::from_secs(3)).map_err(|e| format!("connect: {}", e))?;
    // short reads, looped: no single read waits more than READ_SLICE_MS (HOM3OS keeps its lock
    // while a read waits); an answer still gets READ_WAIT_S without data before it is given up
    let _ = s.set_read_timeout(Some(Duration::from_millis(READ_SLICE_MS)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
    let mut req = if let Some(extra) = panel.strip_prefix(PLAIN) {
        // a page script's request: what a browser sends, and the script's own headers
        let mut r = format!("{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: */*\r\nUser-Agent: hom3-engine\r\nConnection: close\r\n", method, path, port);
        for line in extra.split('\n').filter(|l| !l.is_empty()) {
            r.push_str(line);
            r.push_str("\r\n");
        }
        r
    } else {
        // the engine's own: the view of the page, for this panel; with JavaScript built in, the
        // app may send pages whose scripts and swaps the engine now runs
        let js = if cfg!(quickjs) { "X-HOM3-JS: 1\r\n" } else { "" };
        format!(
            "{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-HOM3-View: 1\r\nX-HOM3-Page: 1\r\nX-HOM3-Panel: {}\r\n{}Accept: application/json\r\nUser-Agent: hom3-engine\r\nConnection: close\r\n",
            method, path, port, panel, js
        )
    };
    if !ck.is_empty() {
        req.push_str("Cookie: ");
        req.push_str(&ck);
        req.push_str("\r\n");
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Type: {}\r\nContent-Length: {}\r\n", ctype, b.len()));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).map_err(|e| format!("send: {}", e))?;
    if let Some(b) = body {
        s.write_all(b).map_err(|e| format!("send body: {}", e))?;
    }
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    let mut last = std::time::Instant::now();
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                last = std::time::Instant::now();
                if raw.len() > MAX_BODY + 65536 {
                    return Err("response too large".to_string());
                }
            }
            Err(e) if (e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut)
                && last.elapsed() < Duration::from_secs(READ_WAIT_S) => continue, // the app is still working
            Err(e) => {
                if raw.is_empty() {
                    return Err(format!("read: {}", e));
                }
                break;
            }
        }
    }
    parse_response(&raw)
}

pub fn parse_response(raw: &[u8]) -> Result<Resp, String> {
    let mut end = None;
    for i in 0..raw.len().saturating_sub(3) {
        if &raw[i..i + 4] == b"\r\n\r\n" {
            end = Some(i);
            break;
        }
    }
    let end = end.ok_or_else(|| "no response header".to_string())?;
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split(' ');
    let _ver = parts.next();
    let status: u16 = parts.next().unwrap_or("0").parse().map_err(|_| format!("bad status line {:?}", status_line))?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for l in lines {
        if let Some(i) = l.find(':') {
            headers.push((l[..i].trim().to_string(), l[i + 1..].trim().to_string()));
        }
    }
    let mut body = raw[end + 4..].to_vec();
    let chunked = headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked"));
    if chunked {
        body = dechunk(&body)?;
    } else if let Some((_, v)) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
        if let Ok(n) = v.parse::<usize>() {
            if n <= body.len() {
                body.truncate(n);
            }
        }
    }
    if body.len() > MAX_BODY {
        return Err("response too large".to_string());
    }
    Ok(Resp { status, headers, body })
}

fn dechunk(b: &[u8]) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0usize;
    loop {
        let mut j = i;
        while j + 1 < b.len() && !(b[j] == b'\r' && b[j + 1] == b'\n') {
            j += 1;
        }
        if j + 1 >= b.len() {
            return Err("bad chunked body".to_string());
        }
        let size_txt = String::from_utf8_lossy(&b[i..j]).into_owned();
        let size_hex = size_txt.split(';').next().unwrap_or("").trim().to_string();
        let n = usize::from_str_radix(&size_hex, 16).map_err(|_| "bad chunk size".to_string())?;
        i = j + 2;
        if n == 0 {
            return Ok(out);
        }
        if i + n > b.len() || out.len() + n > MAX_BODY {
            return Err("chunk past the end".to_string());
        }
        out.extend_from_slice(&b[i..i + n]);
        i += n + 2;
    }
}

/// True once the app server answers on the port (used while the app starts).
pub fn server_up(port: u16) -> bool {
    let addr = SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 1), port);
    TcpStream::connect_timeout(&addr.into(), Duration::from_millis(500)).is_ok()
}
