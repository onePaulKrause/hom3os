//! The app's page scripts, run against page mode's live page: QuickJS (through the C door, js.rs)
//! with client/js/dom.js, the page as a document its own scripts change. Everything crosses as
//! strings: the page and its scripts in; its network requests out, fetched here with the
//! session and answered; taps on its handled elements, typing into its watched fields and its
//! timers in; the changed page out as HTML, which the layout engine draws again. Its sound is
//! the one thing that does not wait for a turn: the scripts' Web Audio and audio elements reach
//! the mixer directly (sound.rs), a line of words at a time, with bytes where sound crosses.
//! Built only when QuickJS is (docs/REFERENCE.md, JavaScript).

use crate::http;
use crate::js::Js;
use crate::json::{self, Value};

/// The page runtime (client/js/dom.js).
pub const DOM_JS: &str = include_str!("../js/dom.js");
/// Memory for one page's scripts.
const MEM: usize = 96 * 1024 * 1024;
/// Rounds of requests and answers in one pump (a page that keeps asking waits for the next).
const ROUNDS: usize = 8;

pub struct PageJs {
    js: Js,
    /// when the page's next timer is due (the clock the engine passes in)
    pub next_ms: Option<u64>,
    /// the files the engine's chooser gave this page (their paths): the only ones it may send
    files: Vec<String>,
    /// the requests already in the log for this page (method and path): a page that polls
    /// says each address once, not every few seconds for as long as it is open
    logged: std::collections::HashSet<String>,
    /// this page's number in the mixer (its sound stops when the page goes)
    sound: u32,
}

impl Drop for PageJs {
    fn drop(&mut self) {
        crate::sound::drop_page(self.sound);
    }
}

/// Whether an answer's body is text a script reads as text (the rest is kept as bytes for it
/// to take: a sound file, any other file).
fn texty(ctype: &str, body: &[u8]) -> bool {
    let c = ctype.to_ascii_lowercase();
    let named = c.starts_with("text/") || ["json", "javascript", "xml", "html", "x-www-form-urlencoded", "svg"].iter().any(|k| c.contains(k));
    (named || c.is_empty()) && std::str::from_utf8(body).is_ok()
}

#[derive(Default)]
pub struct Outcome {
    /// the page as its scripts left it, when it changed
    pub html: Option<String>,
    /// where its scripts sent the browser ("__back" for history.back())
    pub nav: Option<String>,
    pub alerts: Vec<String>,
    /// a file input of the page (its number) that asks for the engine's chooser
    pub pick: Option<String>,
    /// the field the page's scripts gave the keyboard to while a tap or a key was handled (its
    /// number), or "" when they took it back
    pub focus: Option<String>,
    /// what each canvas of the page drew since last asked: its number, its own width and
    /// height, whether the page listens for keys, and the drawing commands (games.rs paints them)
    pub canvas: Vec<(String, i32, i32, bool, bool, String)>,
    /// the pages' local storage (a JSON object as text), when the page changed it: the engine
    /// keeps it for the next page and across restarts
    pub store: Option<String>,
    /// the pages' session storage, when the page changed it: kept until the engine restarts
    pub session: Option<String>,
    /// where the page's scripts want something scrolled to: (the element's number, or "" for the
    /// page itself; x; y) in panel px, -1 for an axis left alone, SCROLL_END for "its end"
    pub scroll: Vec<(String, i32, i32)>,
    /// text the page's scripts copied (navigator.clipboard, document.execCommand("copy"))
    pub clip: Option<String>,
    /// the page listens for pointer, mouse or touch events: the finger's moves are told to it
    pub ptr: bool,
    /// the page's frames (iframes), when they changed: each one's number ("fN") and the address
    /// of its page as the page gave it (resolved; this device's own pages are paths)
    pub frames: Option<Vec<(String, String)>>,
}

/// A scroll request for "the end", wherever the next layout puts it (dom.js SCROLL_END).
pub const SCROLL_END: i32 = 1 << 30;

impl PageJs {
    /// Load the page and run its scripts (inline ones in it, external ones given by src).
    /// `store` and `session`: the pages' local and session storage as the engine keeps them
    /// (each a JSON object as text, or empty).
    pub fn load(html: &str, path: &str, scripts: &[(String, String)], now_ms: u64, store: &str, session: &str) -> Option<PageJs> {
        let mut js = Js::new(MEM)?;
        let sound = crate::sound::new_page();
        js.set_host(Box::new(move |words, bytes| crate::sound::host(sound, words, bytes)));
        if !js.eval(DOM_JS, "dom.js") {
            crate::sound::drop_page(sound);
            eprintln!("engine: page runtime did not load: {}", js.take_log().trim());
            return None;
        }
        let code: Vec<(&str, Value)> = scripts.iter().map(|(s, c)| (s.as_str(), Value::Str(c.clone()))).collect();
        // the window as the page sees it, in CSS px: this screen's width, and the height the
        // page is shown in (under the engine's bar), as a browser's window is its viewport
        let scale = crate::layout::sc();
        let vw = (crate::gfx::scr_w() as f64 / scale).round() as i64;
        let vh = (crate::view::page_view_h() as f64 / scale).round() as i64;
        let arg = json::obj(vec![
            ("url", Value::Str(path.to_string())),
            ("vw", Value::Int(vw)),
            ("vh", Value::Int(vh)),
            ("now", Value::Int(now_ms as i64)),
            ("html", Value::Str(html.to_string())),
            ("scripts", json::obj(code)),
            ("store", Value::Str(store.to_string())),
            ("session", Value::Str(session.to_string())),
        ]);
        js.call("__h3_load", &arg.to_json());
        let said = js.take_log();
        if !said.trim().is_empty() {
            eprintln!("engine: page scripts on {}: {}", path, said.trim());
        }
        Some(PageJs { js, next_ms: None, files: Vec::new(), logged: std::collections::HashSet::new(), sound })
    }

    pub fn click(&mut self, id: &str) {
        self.js.call("__h3_click", id);
    }

    /// Which field has the keyboard (its number; "" for none); `tap` when a tap put it there
    /// (the page then hears the click too). False when that field is no longer in the page.
    pub fn focus(&mut self, id: &str, tap: bool) -> bool {
        let arg = json::obj(vec![("id", Value::Str(id.to_string())), ("tap", Value::Bool(tap))]);
        self.js.call("__h3_focus", &arg.to_json()).map(|r| r != "gone").unwrap_or(true)
    }

    /// A key for the field that has the keyboard: a character, "back" or "enter". The page's
    /// scripts hear it as a browser tells it, and the field's text changes in the document.
    /// False when that field is no longer in the page.
    pub fn key(&mut self, id: &str, key: &str) -> bool {
        let arg = json::obj(vec![("id", Value::Str(id.to_string())), ("key", Value::Str(key.to_string()))]);
        self.js.call("__h3_key", &arg.to_json()).map(|r| r != "gone").unwrap_or(true)
    }

    /// A finger on a slider (its number): its value where the finger is, as "start", "move" or
    /// "end" of the gesture. False when that slider is no longer in the page.
    pub fn range(&mut self, id: &str, value: &str, phase: &str) -> bool {
        let arg = json::obj(vec![("id", Value::Str(id.to_string())), ("value", Value::Str(value.to_string())), ("phase", Value::Str(phase.to_string()))]);
        self.js.call("__h3_range", &arg.to_json()).map(|r| r != "gone").unwrap_or(true)
    }

    /// Where the engine's layout put the page's elements (layout::Geom::json): the scripts can
    /// then measure them, and those that watch sizes or scrolling hear of the change.
    pub fn geom(&mut self, json_text: &str) {
        self.js.call("__h3_geom", json_text);
    }

    /// The page moved under the finger (no new layout): how far it is scrolled now, panel px.
    pub fn scrolled(&mut self, sy: i32) {
        self.js.call("__h3_scroll", &format!("{{\"sy\":{}}}", sy));
    }

    /// A finger or the mouse on the page: `t` is "down", "move", "up" or "cancel"; x and y are
    /// panel px in the page's view; `id` the element the engine's own tap would reach. True while
    /// the page has taken the gesture for itself (the engine then leaves its scrolling alone).
    pub fn pointer(&mut self, t: &str, x: i32, y: i32, id: Option<&str>, mouse: bool) -> bool {
        let mut f: Vec<(&str, Value)> = vec![("t", Value::Str(t.to_string())), ("x", Value::Int(x as i64)), ("y", Value::Int(y as i64))];
        if let Some(i) = id {
            f.push(("id", Value::Str(i.to_string())));
        }
        if mouse {
            f.push(("m", Value::Int(1)));
        }
        self.js.call("__h3_ptr", &json::obj(f).to_json()).map(|r| r == "1").unwrap_or(false)
    }

    /// The text of the field that has the keyboard (never a password field's).
    pub fn field_text(&mut self) -> Option<String> {
        self.js.call("__h3_copy", "").filter(|t| !t.is_empty())
    }

    /// A file the chooser gave for one of the page's file inputs: its scripts see its name and
    /// size; its bytes are read only when they send it.
    pub fn file(&mut self, id: &str, path: &str, size: u64) {
        let name = path.rsplit('/').next().unwrap_or("file").to_string();
        if !self.files.iter().any(|f| f == path) {
            self.files.push(path.to_string());
        }
        let arg = json::obj(vec![
            ("id", Value::Str(id.to_string())),
            ("name", Value::Str(name)),
            ("size", Value::Int(size as i64)),
            ("path", Value::Str(path.to_string())),
        ]);
        self.js.call("__h3_file", &arg.to_json());
    }

    /// A form with files as the script named its parts: fields as they are, a file's bytes
    /// read here (only one the chooser gave this page, from the stick it is on, 64 MB at most).
    fn multipart_body(&self, spec: &str) -> Result<(Vec<u8>, String), String> {
        let v = json::parse(spec.as_bytes()).map_err(|_| "the form could not be read".to_string())?;
        let mut fields: Vec<(String, String)> = Vec::new();
        let mut files: Vec<(String, String, Vec<u8>)> = Vec::new();
        for part in v.arr("parts") {
            let name = part.sd("n").to_string();
            match part.s("path") {
                Some(path) => {
                    if !self.files.iter().any(|f| f == path) {
                        return Err("that file was not chosen on this page".to_string());
                    }
                    let bytes = crate::app::read_upload(path)?;
                    files.push((name, part.sd("fn").to_string(), bytes));
                }
                None => fields.push((name, part.sd("v").to_string())),
            }
        }
        let seed = (fields.len() as u64) * 7919 + files.iter().map(|f| f.2.len() as u64).sum::<u64>();
        Ok(http::multipart(&fields, &files, seed))
    }

    /// An event of the game frame for a canvas of the page (where the canvas is, a touch on it,
    /// a key): the page's scripts hear it as a browser tells it.
    pub fn game_event(&mut self, id: &str, ev: &str) {
        let arg = json::obj(vec![("id", Value::Str(id.to_string())), ("ev", Value::Str(ev.to_string()))]);
        self.js.call("__h3_game", &arg.to_json());
    }

    pub fn tick(&mut self, now_ms: u64) {
        self.js.call("__h3_tick", &now_ms.to_string());
    }

    /// What the page wants now: its requests fetched (this device only, with the session) and
    /// answered, round by round; its changed HTML, a navigation, alerts.
    pub fn pump(&mut self, port: u16, jar: &mut http::Jar) -> Outcome {
        self.pump_with(&mut |method: &str, url: &str, body: Option<&[u8]>, ct: &str, sent: &[(String, String)]| http::request_plain(port, method, url, body, ct, sent, jar))
    }

    /// This page's number in the mixer.
    pub fn sound_page(&self) -> u32 {
        self.sound
    }

    /// `pump` with the fetching given (the app's server for a page; a folder for a check).
    pub fn pump_with(&mut self, fetch: &mut dyn FnMut(&str, &str, Option<&[u8]>, &str, &[(String, String)]) -> Result<http::Resp, String>) -> Outcome {
        let mut out = Outcome::default();
        for _ in 0..ROUNDS {
            let Some(s) = self.js.call("__h3_state", "") else { break };
            let Ok(v) = json::parse(s.as_bytes()) else { break };
            if let Some(h) = v.s("html") {
                out.html = Some(h.to_string());
            }
            if let Some(n) = v.s("nav") {
                out.nav = Some(n.to_string());
            }
            if let Some(p) = v.s("pick") {
                out.pick = Some(p.to_string());
            }
            if let Some(f) = v.s("focus") {
                out.focus = Some(f.to_string());
            }
            for a in v.arr("alerts") {
                if let Value::Str(t) = a {
                    out.alerts.push(t.clone());
                }
            }
            if let Some(t) = v.s("store") {
                out.store = Some(t.to_string());
            }
            if let Some(t) = v.s("session") {
                out.session = Some(t.to_string());
            }
            for q in v.arr("scroll") {
                if let Value::Arr(t) = q {
                    let num = |x: Option<&Value>| match x {
                        Some(Value::Int(i)) => (*i).max(-1).min(SCROLL_END as i64) as i32,
                        Some(Value::Num(f)) => f.max(-1.0).min(SCROLL_END as f64) as i32,
                        _ => -1,
                    };
                    let id = match t.first() {
                        Some(Value::Str(x)) => x.clone(),
                        Some(Value::Int(i)) => i.to_string(),
                        _ => String::new(),
                    };
                    out.scroll.push((id, num(t.get(1)), num(t.get(2))));
                }
            }
            if let Some(t) = v.s("clip") {
                out.clip = Some(t.to_string());
            }
            if let Some(Value::Arr(fs)) = v.get("frames") {
                let mut list = Vec::new();
                for f in fs.iter().take(8) {
                    if let Value::Arr(t) = f {
                        if let (Some(Value::Str(id)), Some(Value::Str(src))) = (t.first(), t.get(1)) {
                            list.push((id.clone(), src.chars().take(2048).collect::<String>()));
                        }
                    }
                }
                out.frames = Some(list);
            }
            if v.int("ptr").unwrap_or(0) != 0 {
                out.ptr = true;
            }
            for c in v.arr("cv") {
                let id = c.sd("j").to_string();
                if id.is_empty() {
                    continue;
                }
                let w = c.int("w").unwrap_or(300).max(1).min(4096) as i32;
                let h = c.int("h").unwrap_or(150).max(1).min(4096) as i32;
                let keys = c.int("k").unwrap_or(0) != 0;
                // g: a 3D canvas (its calls are played by gl.rs, not painted as 2D commands)
                let is_gl = c.int("g").unwrap_or(0) != 0;
                out.canvas.push((id, w, h, keys, is_gl, c.sd("c").to_string()));
            }
            for l in v.arr("log") {
                if let Value::Str(t) = l {
                    eprintln!("engine: page script: {}", t);
                }
            }
            self.next_ms = match v.get("next") {
                Some(Value::Int(i)) => Some((*i).max(0) as u64),
                Some(Value::Num(f)) => Some(f.max(0.0) as u64),
                _ => None,
            };
            let reqs = v.arr("requests");
            if reqs.is_empty() {
                break;
            }
            let mut answers: Vec<Value> = Vec::new();
            for r in reqs {
                let url = r.sd("url");
                let method = r.s("method").unwrap_or("GET").to_string();
                let mut heads: Vec<(String, Value)> = Vec::new();
                // bytes kept for the script to take (their handle), when the answer is not text
                let mut bin: Option<(u32, usize)> = None;
                let (status, body, ctype) = if !http::safe_path(url) {
                    eprintln!("engine: page script asked for {} (not this device): refused", url);
                    (0i64, "refused: only this device".to_string(), String::new())
                } else {
                    // the content type the page gave for a body it built itself (a string, a file)
                    let given: String = match r.get("headers") {
                        Some(Value::Obj(hs)) => hs
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                            .and_then(|(_, hv)| if let Value::Str(t) = hv { Some(t.clone()) } else { None })
                            .unwrap_or_default(),
                        _ => String::new(),
                    };
                    let mut ct: String = match r.sd("enc") {
                        "form" => "application/x-www-form-urlencoded",
                        "json" => "application/json",
                        "text" if given.is_empty() => "text/plain; charset=utf-8",
                        "file" if given.is_empty() => "application/octet-stream",
                        "text" | "file" => given.as_str(),
                        _ => "",
                    }
                    .to_string();
                    let mut b = r.sd("body").as_bytes().to_vec();
                    let mut unsendable: Option<String> = None;
                    if r.sd("enc") == "file" {
                        // a chosen file sent as the request's whole body (fetch(url, {body: file}))
                        let path = r.sd("body");
                        if !self.files.iter().any(|f| f == path) {
                            unsendable = Some("that file was not chosen on this page".to_string());
                        } else {
                            match crate::app::read_upload(path) {
                                Ok(bytes) => b = bytes,
                                Err(e) => unsendable = Some(e),
                            }
                        }
                    }
                    if r.sd("enc") == "multipart" {
                        match self.multipart_body(r.sd("body")) {
                            Ok((bytes, kind)) => {
                                b = bytes;
                                ct = kind;
                            }
                            Err(e) => unsendable = Some(e),
                        }
                    }
                    let body = if ct.is_empty() { None } else { Some(&b[..]) };
                    let mut sent: Vec<(String, String)> = Vec::new();
                    if let Some(Value::Obj(hs)) = r.get("headers") {
                        for (k, hv) in hs.iter() {
                            if let Value::Str(s) = hv {
                                sent.push((k.clone(), s.clone()));
                            }
                        }
                    }
                    let t0 = std::time::Instant::now();
                    let answered = match unsendable {
                        Some(e) => Err(e),
                        None => fetch(&method, url, body, &ct, &sent),
                    };
                    let line = fetch_line(&mut self.logged, &method, url, answered.as_ref().map(|r| r.status).map_err(|e| e.as_str()), t0.elapsed().as_millis());
                    if let Some(l) = line {
                        eprintln!("{}", l);
                    }
                    match answered {
                        Ok(resp) => {
                            let ctype = resp.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.clone()).unwrap_or_default();
                            heads = resp.headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("set-cookie")).map(|(k, v)| (k.to_ascii_lowercase(), Value::Str(v.clone()))).collect();
                            let media = r.s("sink").and_then(|k| k.strip_prefix('m')).and_then(|n| n.parse::<u32>().ok());
                            match media {
                                // a sound file for an audio element: decoded here, the script
                                // hears how it went
                                Some(mid) if resp.status < 400 => (resp.status as i64, crate::sound::media_data(self.sound, mid, &resp.body), ctype),
                                _ if texty(&ctype, &resp.body) => (resp.status as i64, String::from_utf8_lossy(&resp.body).to_string(), ctype),
                                _ => {
                                    let n = resp.body.len();
                                    bin = Some((crate::sound::bytes_put(self.sound, resp.body), n));
                                    (resp.status as i64, String::new(), ctype)
                                }
                            }
                        }
                        Err(e) => (0i64, e, String::new()),
                    }
                };
                let hv: Vec<(&str, Value)> = heads.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                let mut fields = vec![
                    ("id", Value::Str(r.sd("id").to_string())),
                    ("status", Value::Int(status)),
                    ("body", Value::Str(body)),
                    ("ctype", Value::Str(ctype)),
                    ("headers", json::obj(hv)),
                ];
                if let Some((h, n)) = bin {
                    fields.push(("bin", Value::Int(h as i64)));
                    fields.push(("blen", Value::Int(n as i64)));
                }
                answers.push(json::obj(fields));
            }
            self.js.call("__h3_answer", &Value::Arr(answers).to_json());
        }
        let said = self.js.take_log();
        if !said.trim().is_empty() {
            eprintln!("engine: page scripts: {}", said.trim());
        }
        out
    }
}

/// The log's line for a page script's request, or None when it would only repeat: a GET is
/// said once per address (its path, without the query) while the page is shown; a request that
/// changes something (POST and the like) and a failed one (no answer, or 400 and up) every time.
/// An answer that took a second or more says how long.
pub fn fetch_line(logged: &mut std::collections::HashSet<String>, method: &str, url: &str, got: Result<u16, &str>, ms: u128) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let first = logged.insert(format!("{} {}", method, path));
    let shown: String = if url.chars().count() > 100 { format!("{}...", url.chars().take(100).collect::<String>()) } else { url.to_string() };
    let slow = if ms >= 1000 { format!(", {} ms", ms) } else { String::new() };
    match got {
        Ok(st) if st < 400 => {
            if first || !method.eq_ignore_ascii_case("GET") {
                Some(format!("engine: page script fetch {} {} ({}{})", method, shown, st, slow))
            } else {
                None
            }
        }
        Ok(st) => Some(format!("engine: page script fetch {} {} failed: {}{}", method, shown, st, slow)),
        Err(e) => Some(format!("engine: page script fetch {} {} failed: {}{}", method, shown, e, slow)),
    }
}

/// The page's external scripts from the app's own static folders: (src as written, its code).
pub fn page_scripts(html: &str, dirs: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut total = 0usize;
    let lower = html.to_ascii_lowercase();
    let mut at = 0usize;
    while let Some(i) = lower[at..].find("<script") {
        let s = at + i;
        let Some(j) = lower[s..].find('>') else { break };
        let e = s + j;
        let tag = &html[s..e];
        if let Some(src) = attr_value(tag, "src") {
            let path = src.split('?').next().unwrap_or("").to_string();
            for (prefix, dir) in dirs {
                if let Some(rest) = path.strip_prefix(&format!("{}/", prefix.trim_end_matches('/'))) {
                    if !rest.contains("..") {
                        if let Ok(code) = std::fs::read_to_string(format!("{}/{}", dir.trim_end_matches('/'), rest)) {
                            total += code.len();
                            if total <= 4 * 1024 * 1024 {
                                out.push((src.to_string(), code));
                            }
                        }
                    }
                    break;
                }
            }
        }
        at = e;
    }
    out
}

fn attr_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let key = format!(" {}=", name);
    let i = lower.find(&key)? + key.len();
    let rest = &tag[i..];
    let q = rest.chars().next()?;
    if q == '"' || q == '\'' {
        let r = &rest[1..];
        let end = r.find(q)?;
        Some(&r[..end])
    } else {
        let end = rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len());
        Some(&rest[..end])
    }
}
