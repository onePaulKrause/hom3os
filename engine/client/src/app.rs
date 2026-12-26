//! The native front end's logic, free of any platform: what a tap, a key or a
//! drag does, how screens are fetched, and how the door hands over the session.
//! hom3os.rs (the panel) and main.rs (PC scripts) both drive this.

use crate::gfx::{scr_h, Canvas};
use crate::http::{self, Jar};
use crate::json::{self, Value};
use crate::view::{self, dp_bar_h, dp_kb_h, dp_nav_h, Action, Hit, State, BAND};

pub const TAP_SLOP: i32 = 16;
pub const TAP_MS: u64 = 700;
pub const MAX_REDIRECTS: usize = 5;
/// After a page change, touches for this long are dropped (taps aimed at the old page).
const SETTLE_MS: u64 = 250;
pub const MAX_HISTORY: usize = 32;
pub const MAX_REGIONS: usize = 16;
/// A drag this far down from the top of a page reloads it.
pub const PULL_REFRESH_PX: i32 = 160;
pub const REGIONS_PER_TICK: usize = 3;
pub const REGION_RETRY_MS: u64 = 2000;
/// A region that answers with something other than a native view (plain HTML, an error):
/// asked again at its own interval, never faster than this.
pub const REGION_BAD_MIN_MS: u64 = 10_000;

/// A part of the page that its web version refreshes on its own (HTMX hx-get + every Ns).
pub struct Region {
    pub go: String,
    pub every_ms: u64,
    pub last_ms: u64,
    pub view: Option<Value>,
    /// the last answer was not a native view
    pub bad: bool,
}

#[derive(Clone, Debug)]
pub enum Touch {
    Down(i32, i32),
    Move(i32, i32),
    Up(i32, i32),
    /// a key from a hardware keyboard: a character, or "enter", "back", "tab", "esc"
    Key(String),
    /// a key from a hardware keyboard let go (games hold keys)
    KeyUp(String),
    /// a mouse wheel: notches, up is positive (the page scrolls up)
    Wheel(i32),
    /// a mouse button other than the left one (clicks come as taps): "right" or "middle"
    Button(String),
    /// while a native game plays (gamemenu.rs), everything as it is: every finger on the screen
    /// (its number, where it is), sent whenever one changes
    Fingers(Vec<(i32, i32, i32)>),
    /// a keyboard's key by its number, down or up
    Code(i32, bool),
    /// the mouse moved by (x, y) and is at (x, y)
    Mouse(i32, i32, i32, i32),
    /// a mouse button (0 left, 1 middle, 2 right) down or up at (x, y)
    Click(i32, bool, i32, i32),
}

pub struct Client {
    pub port: u16,
    pub jar: Jar,
    /// what is on screen: the page plus its loaded regions
    pub tree: Value,
    /// the page as the app sent it
    pub page: Value,
    pub regions: Vec<Region>,
    /// the last frame drawn, its scroll and what else it depended on (for scroll blits)
    last_frame: Option<(Canvas, i32, String)>,
    spare: Option<Canvas>,
    pending_key: Option<(i32, String)>,
    /// rows copied by hardware when the device has it (RGA COPY); else the CPU
    pub row_copy: Option<fn(&[u32], &mut [u32], usize, usize, usize, usize) -> bool>,
    tree_gen: u64,
    /// scroll by moving the last frame's pixels (off: HOM3_BLIT=0 on the PC)
    pub blit: bool,
    pub path: String,
    pub history: Vec<String>,
    /// the pages left behind, for an instant Back: (path, page as last shown, scroll)
    back_cache: Vec<(String, Value, i32)>,
    pub st: State,
    pub hits: Vec<Hit>,
    pub content_h: i32,
    pub refresh_ms: u64,
    /// touches before this are dropped (a new page just appeared under the finger)
    settle_until: u64,
    /// what the page's handler says after a send (its alert), for the send to this path
    pub pending_say: Option<String>,
    /// the last message shown, as written to the log (every message the screen shows is logged)
    said_logged: String,
    /// the page's own scripts, when page mode shows a page that has them (built with QuickJS)
    #[cfg(quickjs)]
    page_js: Option<crate::pagejs::PageJs>,
    /// the field the page's scripts were last told has the keyboard (its number; "" for none)
    #[cfg(quickjs)]
    js_focus_sent: String,
    /// the canvas game on this page, running (games.rs), and whether a touch is the game's
    pub game: Option<crate::games::Game>,
    /// the page's other canvases shown beside the one that has the frame (a map over a game,
    /// a second 3D view), and its 3D canvases not on the screen yet: each keeps its picture
    pub extra: Vec<crate::games::Game>,
    /// what a page drew on a 2D canvas that has no box on the screen yet (drawn once as the
    /// page loads, before its first layout): kept until the canvas is shown (id, width,
    /// height, whether the page listens for keys, the drawing)
    cv_wait: Vec<(String, i32, i32, bool, String)>,
    /// the canvas a finger (or the mouse's button) went down on: it has that touch until it lifts
    game_touch: Option<String>,
    /// the pages' local storage (a JSON object as text), kept between pages and saved to a file;
    /// and their session storage, kept until the engine restarts
    #[allow(dead_code)]
    page_store: String,
    #[allow(dead_code)]
    page_session: String,
    /// the layout last told to the page's scripts (its picture's key) and the scroll told with it
    #[allow(dead_code)]
    geom_sent: (u64, i32),
    /// the frame's own canvas was among those lent to the view for the frame being drawn
    lent_frame: bool,
    /// a frame waits for the page's new layout when one is being made (the PC's checks)
    pub settle_pages: bool,
    /// the page's scripts listen for pointer events; a finger is down on the page for them; the
    /// page has taken that gesture for itself (the engine's own scrolling leaves it alone)
    #[allow(dead_code)]
    ptr_wanted: bool,
    ptr_live: bool,
    ptr_taken: bool,
    /// the page's scripts asked for the page's end, wherever the next layout puts it
    #[allow(dead_code)]
    scroll_end: bool,
    /// what was copied last (a page's copy button, Ctrl+C in a field): Ctrl+V types it into the
    /// field that has the keyboard
    pub clipboard: String,
    /// a live field's fetch waiting for typing to pause: (when, field name)
    pub live_due: Option<(u64, String)>,
    /// the chooser shows every file (the person asked), not only those the input accepts
    pub pick_all: bool,
    pub pending_say_path: Option<String>,
    /// the page converted for the monitor, and whether it needs fetching again
    pub hdmi_page: Option<Value>,
    pub hdmi_stale: bool,
    /// the wallpaper's file, kept to fit it to the monitor too
    pub wall_bytes: Option<Vec<u8>>,
    wall_tried: bool,
    /// the file chooser: (input name, folder or None for the sticks, the page and scroll it covers)
    picker: Option<(String, Option<String>, Value, i32)>,
    /// fetch the current page again at the next tick (after an instant Back)
    refresh_now: bool,
    /// the page shown is a picture of it as its scripts last had it (an instant Back): its
    /// scripts start on the page as fetched again, not on that copy (it holds the scripts they
    /// added, which would run out of order)
    js_hold: bool,
    pub last_load_ms: u64,
    down: Option<(i32, i32, i32, u64, i32)>, // x, y, last y, time, scroll at down
    dragging: bool,
    /// the sideways scroller under the finger when it came down: its key, how far it can go, where it was
    down_sx: Option<(String, i32, i32)>,
    /// this drag moves that scroller (it went sideways first)
    sx_drag: bool,
    /// the box that scrolls down inside itself under the finger when it came down: its key,
    /// how far it can go, where it was
    down_sy: Option<(String, i32, i32)>,
    /// this drag moves that box, not the page
    sy_drag: bool,
    /// where the finger or the pointer last was (the wheel scrolls the box under it)
    last_xy: (i32, i32),
    last_move: Option<(i32, u64)>,
    armed: Option<(String, u64)>, // an action waiting for its confirming second tap
    vel: f64,   // finger speed, px per ms (screen y)
    fling: f64, // momentum, scroll px per ms
    fling_ms: u64,
    /// the GAMES screen (gamemenu.rs), over whatever the client shows; its pages wait under it
    pub games: Option<Box<crate::gamemenu::Games>>,
    /// where the packs on this device are, once asked
    games_dir: Option<String>,
    /// the web window (browse.rs), when this client is one: it shows web pages, and the app's
    /// own client waits under it as it was until the window closes
    pub web: Option<Box<crate::browse::Session>>,
    under: Option<Box<Client>>,
    /// when the app was last asked whether its Portal opened or closed a window
    web_poll: u64,
    /// this client shows a page in a frame of another page (an iframe): its box is its screen,
    /// with no bands, bar or keyboard of its own; it shows no frames itself
    pub framed: bool,
    /// the page's frames (iframes of this device's own pages), each a client of its own
    subs: Vec<Sub>,
    /// the frame a finger went down in (it has that touch until the finger lifts), and the one
    /// touched last (a keyboard's keys go to it, as to a browser's focused frame)
    sub_touch: Option<String>,
    sub_keys: Option<String>,
    /// the frames of this page already said in the log to be left empty (said once a page)
    sub_said: Vec<String>,
    /// the slider a finger is on (input type range): its name, its box on the screen, its min,
    /// max and step; its value follows the finger until it lifts
    range: Option<(String, (i32, i32, i32, i32), f64, f64, f64)>,
}

/// The most frames a page shows at once (the rest stay empty boxes). (Frames come from the
/// page runtime: an engine built without QuickJS shows none.)
#[cfg_attr(not(quickjs), allow(dead_code))]
const MAX_SUBS: usize = 4;

/// A frame's box smaller than this (either side, panel px) shows nothing: its page is not drawn
/// there (a panel folded down to its title).
const SUB_MIN: i32 = 16;

/// A frame of the page (an iframe of one of this device's own pages): its page runs in a client
/// of its own (its scripts, its canvases, its taps and its typing), drawn at its box's size and
/// shown in that box.
struct Sub {
    /// its number in the page ("fN") and the address the page gave it
    id: String,
    src: String,
    c: Box<Client>,
    /// the view's page state while the page around it runs (view::slot_swap)
    slot: view::Slot,
    /// its last picture, at the size it was drawn at
    pic: Option<(Canvas, i32, i32)>,
    /// where the last frame showed it (x, y, w, h on the screen; None: not on the screen), and
    /// whether that is in a box pinned to the screen
    at: Option<(i32, i32, i32, i32)>,
    pinned: bool,
    /// the size its page is laid out and drawn at (its box's, once known)
    size: (i32, i32),
    /// its page has been fetched (once its box's size is known)
    started: bool,
    /// it changed since its picture was drawn
    dirty: bool,
}

impl Sub {
    #[cfg_attr(not(quickjs), allow(dead_code))]
    fn new(id: &str, src: &str, port: u16) -> Sub {
        let mut c = Client::new(port);
        c.framed = true;
        c.st.framed = true;
        c.blit = false;
        c.wall_tried = true;
        c.web_poll = u64::MAX;
        Sub { id: id.to_string(), src: src.to_string(), c: Box::new(c), slot: view::Slot::default(), pic: None, at: None, pinned: false, size: (0, 0), started: false, dirty: true }
    }
}

/// A screen built by the client itself (errors, refusals), in the view vocabulary.
pub fn msg_screen(title: &str, lines: &[&str], warn: bool) -> Value {
    let mut kids: Vec<Value> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let style = if i == 0 && warn { "bad" } else { "sub" };
        kids.push(json::obj(vec![("t", Value::Str("text".to_string())), ("x", Value::Str(l.to_string())), ("s", Value::Str(style.to_string()))]));
    }
    let card = json::obj(vec![("t", Value::Str("card".to_string())), ("c", Value::Arr(kids))]);
    let home = json::obj(vec![("t", Value::Str("button".to_string())), ("x", Value::Str("Home".to_string())), ("go", Value::Str("/".to_string())), ("s", Value::Str("primary".to_string()))]);
    json::obj(vec![("t", Value::Str("screen".to_string())), ("x", Value::Str(title.to_string())), ("c", Value::Arr(vec![card, home]))])
}

fn find_node<'a>(n: &'a Value, kind: &str, name: &str) -> Option<&'a Value> {
    if n.sd("t") == kind && n.sd("n") == name {
        return Some(n);
    }
    for c in n.arr("c").iter() {
        if let Some(f) = find_node(c, kind, name) {
            return Some(f);
        }
    }
    None
}

/// How long before a region is asked again.
fn region_wait(r: &Region) -> u64 {
    if r.bad {
        r.every_ms.max(REGION_BAD_MIN_MS)
    } else if r.view.is_none() {
        REGION_RETRY_MS
    } else {
        r.every_ms
    }
}

fn walk<'a>(n: &'a Value, out: &mut Vec<&'a Value>) {
    if n.is_obj() {
        out.push(n);
    }
    for c in n.arr("c").iter() {
        walk(c, out);
    }
}

/// The values of the page form `fid`, as the browser would send them: fields (typed or
/// as sent), hidden values, ticked checkboxes (their value), the chosen option of selects.
fn form_values(tree: &Value, st: &State, fid: &str) -> Vec<(String, String)> {
    let mut all: Vec<&Value> = Vec::new();
    walk(tree, &mut all);
    let mut out: Vec<(String, String)> = Vec::new();
    for n in all.iter() {
        if n.sd("f") != fid {
            continue;
        }
        let name = n.sd("n");
        if name.is_empty() {
            continue;
        }
        match n.sd("t") {
            "field" => {
                let v = st.field(name).map(|s| s.to_string()).unwrap_or_else(|| n.sd("v").to_string());
                out.push((name.to_string(), v));
            }
            "hidden" => out.push((name.to_string(), n.sd("v").to_string())),
            "toggle" => {
                if st.toggle(name).unwrap_or(n.truthy("on")) {
                    let v = n.s("val").unwrap_or("on");
                    out.push((name.to_string(), v.to_string()));
                }
            }
            "select" => {
                let cur: Option<String> = match st.select(name) {
                    Some(v) => Some(v.to_string()),
                    None => n.s("v").map(|s| s.to_string()),
                };
                if let Some(v) = cur {
                    out.push((name.to_string(), v));
                }
            }
            _ => {}
        }
    }
    out
}

fn urlencode(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", pct(k), pct(v))).collect::<Vec<String>>().join("&")
}

/// Every field, toggle and select on the screen, as hom3os_ui expects in a post.
fn collect(n: &Value, st: &State, out: &mut Vec<(String, Value)>) {
    let name = n.sd("n");
    if !name.is_empty() {
        match n.sd("t") {
            "field" => {
                let v = st.field(name).map(|s| s.to_string()).unwrap_or_else(|| n.sd("v").to_string());
                out.push((name.to_string(), Value::Str(v)));
            }
            "toggle" => out.push((name.to_string(), Value::Bool(st.toggle(name).unwrap_or(n.truthy("on"))))),
            "select" => {
                let v = st.select(name).map(|s| s.to_string()).or_else(|| n.s("v").map(|s| s.to_string()));
                out.push((name.to_string(), match v {
                    Some(s) => Value::Str(s),
                    None => Value::Null,
                }));
            }
            _ => {}
        }
    }
    for c in n.arr("c").iter() {
        collect(c, st, out);
    }
}

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_' || b == b'~' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// A flat object as application/x-www-form-urlencoded (for doors that post a form).
pub fn form_encode(v: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Value::Obj(o) = v {
        for (k, x) in o.iter() {
            let val = match x {
                Value::Str(s) => s.clone(),
                Value::Int(i) => i.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            parts.push(format!("{}={}", pct(k), pct(&val)));
        }
    }
    parts.join("&")
}

/// Replace "$name" strings in a JSON template with the screen's field values.
fn fill(v: &Value, st: &State) -> Value {
    match v {
        Value::Str(s) if s.starts_with('$') => Value::Str(st.field(&s[1..]).unwrap_or("").to_string()),
        Value::Arr(a) => Value::Arr(a.iter().map(|x| fill(x, st)).collect()),
        Value::Obj(o) => Value::Obj(o.iter().map(|(k, x)| (k.clone(), fill(x, st))).collect()),
        other => other.clone(),
    }
}

/// "$name" references as a page's handler would read them: a field's text (typed, or as
/// sent), a toggle's state as a boolean, a select's choice; unknown names are empty.
/// Where USB sticks are (HOM3_MEDIA on the PC for the checks).
fn media_root() -> String {
    std::env::var("HOM3_MEDIA").unwrap_or_else(|_| "/media".to_string())
}

/// The real path, if it is inside the media root (symbolic links resolved), else None.
fn inside_media(p: &str) -> Option<String> {
    let root = std::fs::canonicalize(media_root()).ok()?;
    let real = std::fs::canonicalize(p).ok()?;
    if real.starts_with(&root) && real != root {
        Some(real.to_string_lossy().to_string())
    } else {
        None
    }
}

/// The sticks: (label, path). /media/usb names the first stick too; it is listed once.
fn media_volumes() -> Vec<(String, String)> {
    let root = media_root();
    let mut out: Vec<(String, String)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&root) {
        for e in rd.flatten() {
            let nm = e.file_name().to_string_lossy().to_string();
            if nm.starts_with('.') {
                continue;
            }
            let p = format!("{}/{}", root.trim_end_matches('/'), nm);
            if let Some(real) = inside_media(&p) {
                if std::path::Path::new(&real).is_dir() && !out.iter().any(|(_, r)| *r == real) {
                    out.push((nm, real));
                }
            }
        }
    }
    out.sort();
    out
}

/// One folder: (name, is a folder, size), folders first, by name, hidden files left out, at most 300.
fn list_folder(dir: &str) -> Vec<(String, bool, u64)> {
    let mut out: Vec<(String, bool, u64)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let nm = e.file_name().to_string_lossy().to_string();
            if nm.starts_with('.') {
                continue;
            }
            if let Ok(m) = e.metadata() {
                out.push((nm, m.is_dir(), m.len()));
            }
            if out.len() >= 300 {
                break;
            }
        }
    }
    out.sort_by(|a, b| (!a.1, a.0.to_lowercase()).cmp(&(!b.1, b.0.to_lowercase())));
    out
}

/// Whether a file input's accept list (".zip", ".pdf,.txt", "image/*", "text/csv") takes a file name.
fn accepts(accept: Option<&str>, name: &str) -> bool {
    let acc = match accept {
        Some(a) if !a.trim().is_empty() => a.to_ascii_lowercase(),
        _ => return true,
    };
    let nm = name.to_ascii_lowercase();
    let ext = nm.rsplit('.').next().unwrap_or("");
    acc.split(',').map(|t| t.trim()).any(|t| {
        if let Some(e) = t.strip_prefix('.') {
            nm.ends_with(&format!(".{}", e))
        } else if let Some(kind) = t.strip_suffix("/*") {
            match kind {
                "image" => ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"].contains(&ext),
                "audio" => ["wav", "mp3", "ogg", "flac", "m4a", "aac", "opus"].contains(&ext),
                "video" => ["mp4", "webm", "mkv", "mov", "avi"].contains(&ext),
                "text" => ["txt", "md", "csv", "json", "html", "xml", "log"].contains(&ext),
                _ => true,
            }
        } else {
            match t {
                "application/zip" => ext == "zip",
                "application/pdf" => ext == "pdf",
                "application/json" => ext == "json",
                "text/csv" => ext == "csv",
                "text/plain" => ext == "txt",
                "" => true,
                _ => true,
            }
        }
    })
}

fn human_size(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{}.{} MB", n / (1024 * 1024), (n % (1024 * 1024)) * 10 / (1024 * 1024))
    } else if n >= 1024 {
        format!("{} KB", (n + 512) / 1024)
    } else {
        format!("{} B", n)
    }
}

/// A chosen file's bytes, if it is on a stick and not too large to send.
const MAX_UPLOAD: u64 = 64 * 1024 * 1024;
pub(crate) fn read_upload(p: &str) -> Result<Vec<u8>, String> {
    let real = inside_media(p).ok_or_else(|| "That file is not on a USB stick.".to_string())?;
    let len = std::fs::metadata(&real).map(|m| m.len()).map_err(|_| "That file can no longer be read.".to_string())?;
    if len > MAX_UPLOAD {
        return Err("That file is too large to send here (64 MB at most).".to_string());
    }
    std::fs::read(&real).map_err(|_| "That file can no longer be read.".to_string())
}

/// A local unlock path named in a refusal (any text value such as "/room/vault/unlock?next=..."),
/// so a locked page can lead straight to its door.
fn unlock_path(v: &Value) -> Option<String> {
    fn find(v: &Value, depth: u32) -> Option<String> {
        if depth > 4 {
            return None;
        }
        match v {
            Value::Str(s) => {
                let at = s.find("/room/")?;
                let rest: String = s[at..].chars().take_while(|c| !c.is_whitespace() && *c != '"' && *c != '\'').collect();
                if rest.contains("unlock") && http::safe_path(&rest) {
                    Some(rest)
                } else {
                    None
                }
            }
            Value::Obj(o) => o.iter().find_map(|(_, x)| find(x, depth + 1)),
            Value::Arr(a) => a.iter().find_map(|x| find(x, depth + 1)),
            _ => None,
        }
    }
    find(v, 0)
}

/// Where the pages' local storage is kept between runs.
#[allow(dead_code)]
fn page_store_file() -> String {
    std::env::var("HOM3_PAGE_STORE").unwrap_or_else(|_| "/etc/hom3os/page-store.json".to_string())
}

/// The pages' local storage as last saved (a JSON object as text). On a first run it holds one
/// choice: the app's own touch keyboard off, because the engine has the keyboard here (the
/// app's Deck overlay settings turn it back on).
fn load_page_store() -> String {
    match std::fs::read_to_string(page_store_file()) {
        Ok(t) if t.trim_start().starts_with('{') && t.len() <= 262_144 => t,
        _ => "{\"h3.kbd.mode\":\"off\"}".to_string(),
    }
}

/// The pages' local storage written to its file.
#[allow(dead_code)]
fn save_page_store(text: &str) {
    let path = page_store_file();
    if let Some(dir) = std::path::Path::new(&path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::write(&path, text.as_bytes()).is_err() {
        eprintln!("engine: the pages' local storage could not be saved to {}", path);
    }
}

/// The first node of a kind in a tree (a page's game).
fn find_kind<'a>(v: &'a Value, kind: &str) -> Option<&'a Value> {
    if v.sd("t") == kind {
        return Some(v);
    }
    for k in v.arr("c") {
        if let Some(f) = find_kind(k, kind) {
            return Some(f);
        }
    }
    None
}

/// One of the app's own files (a game's script or image), fetched as the page's browser would.
fn fetch_local(port: u16, jar: &mut http::Jar, u: &str) -> Option<Vec<u8>> {
    if !http::safe_path(u) {
        return None;
    }
    match http::request(port, "GET", u, None, "", jar) {
        Ok(r) if r.status == 200 && r.body.len() <= 16 * 1024 * 1024 => Some(r.body),
        _ => None,
    }
}

/// HTMX's swap of new content into the node with id `target`: innerHTML (its content),
/// outerHTML (the node itself, the id kept so it stays a target), beforeend / afterbegin (added
/// inside), beforebegin / afterend (added beside it), delete (the node removed). True if found.
fn swap_into(v: &mut Value, target: &str, mode: &str, content: &[Value]) -> bool {
    fn is_target(v: &Value, target: &str) -> bool {
        matches!(v.get("id"), Some(Value::Str(s)) if s == target)
    }
    fn kids_mut(v: &mut Value) -> Option<&mut Vec<Value>> {
        if let Value::Obj(o) = v {
            if !o.iter().any(|(k, _)| k == "c") {
                o.push(("c".to_string(), Value::Arr(Vec::new())));
            }
            if let Some((_, Value::Arr(c))) = o.iter_mut().find(|(k, _)| k == "c") {
                return Some(c);
            }
        }
        None
    }
    if is_target(v, target) {
        match mode {
            "beforeend" => {
                if let Some(c) = kids_mut(v) {
                    c.extend(content.iter().cloned());
                }
            }
            "afterbegin" => {
                if let Some(c) = kids_mut(v) {
                    let mut new: Vec<Value> = content.to_vec();
                    new.append(c);
                    *c = new;
                }
            }
            "outerHTML" => {
                *v = json::obj(vec![("t", Value::Str("column".into())), ("id", Value::Str(target.to_string())), ("c", Value::Arr(content.to_vec()))]);
            }
            _ => {
                if let Some(c) = kids_mut(v) {
                    *c = content.to_vec();
                }
            }
        }
        return true;
    }
    let kids = match v {
        Value::Obj(o) => match o.iter_mut().find(|(k, _)| k == "c") {
            Some((_, Value::Arr(c))) => c,
            _ => return false,
        },
        _ => return false,
    };
    // the modes that act beside the node (or remove it) are done from its parent
    if let Some(i) = kids.iter().position(|k| is_target(k, target)) {
        match mode {
            "delete" => {
                kids.remove(i);
                return true;
            }
            "beforebegin" => {
                for (n, c) in content.iter().enumerate() {
                    kids.insert(i + n, c.clone());
                }
                return true;
            }
            "afterend" => {
                for (n, c) in content.iter().enumerate() {
                    kids.insert(i + 1 + n, c.clone());
                }
                return true;
            }
            _ => {}
        }
    }
    for k in kids.iter_mut() {
        if swap_into(k, target, mode, content) {
            return true;
        }
    }
    false
}

/// What a page's handler shows after its send: its alert with the answer's fields filled in
/// ("Imported {imported} artifacts"), else the answer's own message, else None.
fn said_text(tpl: Option<String>, body: &[u8]) -> Option<String> {
    let v = json::parse(body).ok();
    if let Some(t) = tpl {
        let mut out = String::new();
        let mut rest = t.as_str();
        while let Some(i) = rest.find('{') {
            out.push_str(&rest[..i]);
            let after = &rest[i + 1..];
            match after.find('}') {
                Some(j) => {
                    let key = &after[..j];
                    let mut cur = v.as_ref();
                    for part in key.split('.') {
                        cur = cur.and_then(|c| c.get(part));
                    }
                    let shown = match cur {
                        Some(Value::Str(s)) => s.clone(),
                        Some(Value::Int(n)) => n.to_string(),
                        Some(Value::Num(n)) => format!("{}", n),
                        Some(Value::Bool(b)) => b.to_string(),
                        _ => String::new(),
                    };
                    out.push_str(&shown);
                    rest = &after[j + 1..];
                }
                None => {
                    out.push_str(&rest[i..]);
                    rest = "";
                }
            }
        }
        out.push_str(rest);
        let out = out.trim().to_string();
        if !out.is_empty() {
            return Some(out);
        }
    }
    let v = v?;
    v.s("message").or_else(|| v.s("detail")).or_else(|| v.s("status")).map(|s| s.to_string())
}

/// What an app says when it refuses: FastAPI's `detail` (a text, or the first validation
/// message), or an `error` / `message` field.
fn refusal_text(body: &[u8]) -> Option<String> {
    let v = json::parse(body).ok()?;
    if let Some(d) = v.s("detail") {
        return Some(d.to_string());
    }
    if let Some(Value::Arr(items)) = v.get("detail") {
        if let Some(m) = items.first().and_then(|i| i.s("msg")) {
            return Some(m.to_string());
        }
    }
    v.s("error").or_else(|| v.s("message")).map(|s| s.to_string())
}

fn item(x: &str, go: &str) -> Value {
    json::obj(vec![("t", Value::Str("item".into())), ("x", Value::Str(x.to_string())), ("go", Value::Str(go.to_string()))])
}

fn fill_from(v: &Value, tree: &Value, st: &State) -> Value {
    match v {
        Value::Str(s) if s.starts_with('$') => {
            let name = &s[1..];
            if let Some(n) = find_node(tree, "toggle", name) {
                return Value::Bool(st.toggle(name).unwrap_or(n.truthy("on")));
            }
            if let Some(n) = find_node(tree, "select", name) {
                let cur = st.select(name).map(|x| x.to_string()).or_else(|| n.s("v").map(|x| x.to_string()));
                return Value::Str(cur.unwrap_or_default());
            }
            let v = st.field(name).map(|x| x.to_string())
                .or_else(|| find_node(tree, "field", name).and_then(|n| n.s("v").map(|x| x.to_string())));
            Value::Str(v.unwrap_or_default())
        }
        Value::Arr(a) => Value::Arr(a.iter().map(|x| fill_from(x, tree, st)).collect()),
        Value::Obj(o) => Value::Obj(o.iter().map(|(k, x)| (k.clone(), fill_from(x, tree, st))).collect()),
        other => other.clone(),
    }
}

impl Client {
    pub fn new(port: u16) -> Client {
        let start = msg_screen("HOM3", &["Starting..."], false);
        Client {
            port,
            jar: Jar::default(),
            tree: start.clone(),
            page: start,
            regions: Vec::new(),
            last_frame: None,
            spare: None,
            pending_key: None,
            row_copy: None,
            tree_gen: 0,
            blit: std::env::var("HOM3_BLIT").map(|v| v != "0").unwrap_or(true),
            path: "/".to_string(),
            history: Vec::new(),
            back_cache: Vec::new(),
            st: State { geom: true, ..State::default() },
            hits: Vec::new(),
            content_h: 0,
            refresh_ms: 0,
            settle_until: 0,
            hdmi_page: None,
            hdmi_stale: true,
            pending_say: None,
            said_logged: String::new(),
            #[cfg(quickjs)]
            page_js: None,
            #[cfg(quickjs)]
            js_focus_sent: String::new(),
            geom_sent: (0, 0),
            lent_frame: false,
            settle_pages: false,
            ptr_wanted: false,
            ptr_live: false,
            ptr_taken: false,
            scroll_end: false,
            clipboard: String::new(),
            live_due: None,
            game: None,
            extra: Vec::new(),
            cv_wait: Vec::new(),
            game_touch: None,
            page_store: load_page_store(),
            page_session: String::new(),
            pick_all: false,
            pending_say_path: None,
            wall_bytes: None,
            wall_tried: false,
            picker: None,
            refresh_now: false,
            js_hold: false,
            last_load_ms: 0,
            down: None,
            dragging: false,
            down_sx: None,
            sx_drag: false,
            down_sy: None,
            sy_drag: false,
            last_xy: (0, 0),
            last_move: None,
            armed: None,
            vel: 0.0,
            fling: 0.0,
            fling_ms: 0,
            games: None,
            games_dir: None,
            web: None,
            under: None,
            web_poll: 0,
            framed: false,
            subs: Vec::new(),
            sub_touch: None,
            sub_keys: None,
            sub_said: Vec::new(),
            range: None,
        }
    }

    fn view_h(&self) -> i32 {
        if self.framed {
            // a page in a frame: its box, whole (the keyboard is the page around it's)
            return scr_h();
        }
        let mut top = BAND + dp_bar_h();
        if !self.tree.arr("nav").is_empty() {
            top += dp_nav_h();
        }
        let bottom = scr_h() - self.kb_h();
        bottom - top
    }

    /// The height the engine's keyboard takes at the bottom of the screen now (0: none shown;
    /// never in a frame, whose page types through the keyboard of the page around it).
    fn kb_h(&self) -> i32 {
        if self.st.focus.is_empty() || self.framed || self.st.hw_kb {
            0
        } else {
            dp_kb_h()
        }
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_h - self.view_h()).max(0);
        self.st.scroll = self.st.scroll.max(0).min(max);
    }

    pub fn render(&mut self) -> Canvas {
        if let Some(g) = self.games.as_mut() {
            g.keyboard = self.st.hw_kb;
            return g.render();
        }
        let cv = self.render_once();
        // the PC's checks look at the page as it is: its new layout, when one is being made
        if self.settle_pages && view::pages_pending() {
            view::pages_wait(20_000);
            return self.render_once();
        }
        cv
    }

    fn render_once(&mut self) -> Canvas {
        // the page's frames first: each one's page drawn at its box's size (the view shows each
        // picture in its box, over the page around it); what is pinned goes up over the keyboard
        // for a field of a frame in it
        self.subs_draw();
        self.st.lift = self.sub_lift();
        view::set_page_path(&self.path);
        if !self.st.toast.is_empty() && self.st.toast != self.said_logged {
            eprintln!("engine: says: {} ({})", self.st.toast, self.path);
            self.said_logged = self.st.toast.clone();
        }
        self.st.back = !self.history.is_empty();
        let key = self.frame_key();
        // the page's canvases go with the frame: the view draws each where the page has it,
        // under what the page draws over it (they come back when the frame is drawn)
        self.lent_frame = self.game.is_some();
        let mut lent: Vec<crate::games::Game> = self.game.take().into_iter().collect();
        lent.append(&mut self.extra);
        view::lend_games(lent);
        self.subs_lend();
        let mut out: Option<(Canvas, Vec<Hit>, i32)> = None;
        if self.blit {
            if let Some((prev, prev_scroll, prev_key)) = self.last_frame.as_ref() {
                if *prev_key == key {
                    // only the scroll moved since the last frame: move its pixels, draw the new strip
                    let target = self.spare.take().unwrap_or_else(|| Canvas::new(0));
                    let hw = self.row_copy;
                    let mut copy = |src: &[u32], dst: &mut [u32], w: usize, sy: usize, dy: usize, rows: usize| {
                        let done = match hw {
                            Some(f) => f(src, dst, w, sy, dy, rows),
                            None => false,
                        };
                        if !done {
                            view::cpu_copy_rows(src, dst, w, sy, dy, rows);
                        }
                    };
                    match view::render_scrolled(&self.tree, &self.st, prev, target, self.st.scroll - prev_scroll, &mut copy) {
                        Ok(r) => out = Some(r),
                        Err(t) => self.spare = Some(t),
                    }
                }
            }
        }
        let (mut cv, hits, ch) = match out {
            Some(r) => r,
            None => view::render(&self.tree, &self.st),
        };
        self.games_back();
        self.subs_back();
        // a game of the engine's own (not a page's canvas): its frame in its box, over the screen
        if let Some(g) = self.game.as_mut().filter(|g| !g.page) {
            if let Some(h) = hits.iter().find(|h| matches!(h.act, Action::Game)) {
                g.compose(&mut cv, (h.x, h.y, h.w, h.h), (0, 0, crate::gfx::scr_w(), scr_h()));
            }
        }
        self.hits = hits;
        self.content_h = ch;
        self.pending_key = Some((self.st.scroll, key));
        cv
    }

    /// The canvas a touch at this place starts on: the engine's own game where its box is, or
    /// the page's canvas whose own target is the topmost there (what the page lays over a
    /// canvas, a field or a dialog, is found first, as a tap would find it).
    fn canvas_under(&self, x: i32, y: i32) -> Option<String> {
        if let Some(g) = self.game.as_ref().filter(|g| !g.page) {
            let (bx, by, bw, bh) = g.box_rect();
            return if x >= bx && y >= by && x < bx + bw && y < by + bh { Some(g.id.clone()) } else { None };
        }
        let top = self.hits.iter().rev().find(|h| !matches!(h.act, Action::ScrollX { .. } | Action::ScrollY { .. }) && x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h)?;
        if !matches!(top.act, Action::Game) {
            return None;
        }
        let id = top.tag.strip_prefix("game:")?;
        if self.game.iter().chain(self.extra.iter()).any(|g| g.page && g.id == id && g.path == self.path) {
            Some(id.to_string())
        } else {
            None
        }
    }

    /// The canvas kept under this id (the frame's own or one beside it).
    fn game_by_id(&mut self, id: &str) -> Option<&mut crate::games::Game> {
        if self.game.as_ref().map(|g| g.id == id).unwrap_or(false) {
            return self.game.as_mut();
        }
        self.extra.iter_mut().find(|g| g.id == id)
    }

    /// The canvases lent to the view for a frame, back where they are kept.
    fn games_back(&mut self) {
        let mut back = view::take_games();
        if back.is_empty() {
            return;
        }
        if self.lent_frame && self.game.is_none() {
            self.game = Some(back.remove(0));
        }
        self.lent_frame = false;
        self.extra.append(&mut back);
    }

    /// After a fault in one step: drop what may be half-written, say so, carry on.
    pub fn recover(&mut self, n: u32) {
        self.games_back();
        self.subs_back();
        self.last_frame = None;
        self.spare = None;
        self.pending_key = None;
        self.st.focus.clear();
        self.st.toast = format!("The engine hit a fault ({}) and carried on; it is logged.", n);
    }

    /// The device loop hands the presented frame back: it is the next scroll's source, and the
    /// frame before it becomes the spare buffer (two buffers, no copy of a whole frame).
    pub fn keep_frame(&mut self, cv: Canvas) {
        if let Some(g) = self.games.as_mut() {
            g.kept(cv);
            return;
        }
        if let Some((scroll, key)) = self.pending_key.take() {
            if let Some((old, _, _)) = self.last_frame.take() {
                self.spare = Some(old);
            }
            self.last_frame = Some((cv, scroll, key));
        }
    }

    /// Everything a frame depends on except the scroll position.
    fn frame_key(&self) -> String {
        let st = &self.st;
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}|{}|{}",
            self.st.wall.is_some(),
            self.tree_gen,
            crate::images::generation(),
            st.theme,
            st.focus,
            st.kb_pin,
            st.shift,
            st.fields,
            st.toggles,
            st.selects,
            st.toast,
            st.back
        )
    }

    /// Take a new screen: theme, refresh timer, its regions, fresh inputs.
    /// The app's own wallpaper (/static/hom3os-wallpaper.jpg or .png), asked for once, when
    /// the card has none: an image the app ships becomes the background behind every page.
    fn fetch_wall(&mut self) {
        self.wall_tried = true;
        if self.st.wall.is_some() {
            return;
        }
        for p in ["/static/hom3os-wallpaper.jpg", "/static/hom3os-wallpaper.png"] {
            if let Ok(r) = http::request(self.port, "GET", p, None, "", &mut self.jar) {
                if r.status == 200 && r.body.len() <= 8 * 1024 * 1024 {
                    if let Some((iw, ih, rgba)) = crate::images::decode_any(&r.body) {
                        self.st.wall = crate::gfx::wall_from(&rgba, iw, ih, crate::gfx::scr_w(), crate::gfx::scr_h()).map(std::sync::Arc::new);
                        self.wall_bytes = Some(r.body.clone());
                        eprintln!("engine: wallpaper {} ({}x{})", p, iw, ih);
                        return;
                    }
                }
            }
        }
    }

    fn show(&mut self, tree: Value, path: &str, now_ms: u64, keep_scroll: bool) {
        if !self.wall_tried {
            self.fetch_wall();
        }
        self.hdmi_stale = true; // a new page or a refresh: the monitor's copy is fetched again
        if path != self.path {
            self.settle_until = now_ms + SETTLE_MS; // the next touches belong to the new page
        }
        if let Some(name) = tree.s("theme") {
            self.st.theme = view::theme_index(Some(name), self.st.theme);
        }
        let every: i64 = tree.int("refresh").unwrap_or(0);
        self.refresh_ms = if every > 0 { (every.max(2) as u64) * 1000 } else { 0 };
        let mut regions: Vec<Region> = Vec::new();
        for r in tree.arr("regions").iter() {
            let go = r.sd("go").to_string();
            if !http::safe_path(&go) || regions.iter().any(|x| x.go == go) {
                continue;
            }
            let secs: i64 = match r.get("every") {
                Some(Value::Int(i)) => *i,
                Some(Value::Num(f)) => *f as i64,
                _ => 0,
            };
            let old = self.regions.iter().position(|x| x.go == go);
            let (kept, last) = match old {
                Some(i) if keep_scroll => (self.regions[i].view.clone(), self.regions[i].last_ms),
                _ => (None, 0),
            };
            regions.push(Region { go, every_ms: (secs.max(2) as u64) * 1000, last_ms: last, view: kept, bad: false });
            if regions.len() >= MAX_REGIONS {
                break;
            }
        }
        self.regions = regions;
        let at = tree.s("at").map(|s| s.to_string());
        let game_node = find_kind(&tree, "game").cloned();
        self.page = tree;
        self.path = at.filter(|p| http::safe_path(p)).unwrap_or_else(|| path.to_string());
        match game_node {
            Some(node) => {
                let same = self.game.as_ref().map(|g| g.path == self.path && g.id == node.sd("id")).unwrap_or(false);
                if !same {
                    self.game = None;
                    let (port, page) = (self.port, self.path.clone());
                    let jar = &mut self.jar;
                    match crate::games::Game::start(&node, &page, now_ms, &mut |u: &str| fetch_local(port, jar, u)) {
                        Ok(g) => self.game = Some(g),
                        Err(e) => eprintln!("engine: game on {}: {}", page, e),
                    }
                }
            }
            None => {
                // a page's own canvas keeps its picture while that page changes itself; another
                // page ends it
                let keep = self.game.as_ref().map(|g| g.page && g.path == self.path).unwrap_or(false);
                if !keep {
                    self.game = None;
                }
                let here = self.path.clone();
                self.extra.retain(|g| g.path == here);
                if !keep {
                    self.cv_wait.clear();
                }
            }
        }
        self.last_load_ms = now_ms;
        if !keep_scroll {
            view::notes_reset();
            self.st.scroll = 0;
            // the boxes that scroll down inside themselves start at their tops on a new page
            // (a strip scrolled sideways, like the menu, stays where it was); on a page running
            // its scripts every box starts at its start, as in a browser, and the page's scripts
            // bring what they want into view (the app's tab strip centres the open tab itself)
            self.st.scroll_x.retain(|e| !e.0.starts_with("y:") && !e.0.starts_with('@'));
            self.st.fields.clear();
            self.st.toggles.clear();
            self.st.selects.clear();
            self.st.focus.clear();
        }
        // a new document: its frames are its scripts' to make again
        self.subs_clear();
        self.compose();
        self.js_start(now_ms);
    }

    /// Page mode with JavaScript: the page's own scripts start when it is shown.
    #[cfg(quickjs)]
    fn js_start(&mut self, now_ms: u64) {
        self.page_js = None;
        self.geom_sent = (0, 0);
        self.cv_wait.clear();
        if std::mem::take(&mut self.js_hold) {
            return;
        }
        // a page from the web never runs in the app's page runtime: that runtime speaks to
        // the app (its fetches, its storage), and a site is not the app
        if self.web.is_some() {
            return;
        }
        // the layout on the panel is the page before this one until this page is drawn: its
        // places are not this page's, so nothing is told to these scripts until then
        view::forget_geom();
        self.ptr_wanted = false;
        self.ptr_live = false;
        self.ptr_taken = false;
        self.scroll_end = false;
        // a fresh document: no field of it has the keyboard yet
        self.js_focus_sent.clear();
        if self.st.focus.starts_with("js:") {
            self.st.focus.clear();
        }
        let Some(node) = self.page.arr("c").iter().find(|n| n.s("t") == Some("page")).cloned() else { return };
        let html = node.sd("html").to_string();
        if !html.to_ascii_lowercase().contains("<script") {
            return;
        }
        let dirs: Vec<(String, String)> = node
            .arr("static")
            .iter()
            .filter_map(|p| match p {
                Value::Arr(v) if v.len() == 2 => match (&v[0], &v[1]) {
                    (Value::Str(a), Value::Str(b)) => Some((a.clone(), b.clone())),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let scripts = crate::pagejs::page_scripts(&html, &dirs);
        let path = self.path.clone();
        match crate::pagejs::PageJs::load(&html, &path, &scripts, now_ms, &self.page_store, &self.page_session) {
            Some(p) => {
                eprintln!("engine: page scripts running on {} ({} of its own files)", path, scripts.len());
                self.page_js = Some(p);
                self.js_pump(now_ms);
            }
            None => eprintln!("engine: page scripts did not start on {}", path),
        }
    }

    #[cfg(not(quickjs))]
    fn js_start(&mut self, _now_ms: u64) {
        self.js_hold = false;
    }

    /// What the page's scripts want, done: requests fetched, the changed page drawn, a navigation
    /// followed, an alert shown. True when the page changed.
    #[cfg(quickjs)]
    fn js_pump(&mut self, now_ms: u64) -> bool {
        let port = self.port;
        if self.web.is_some() {
            // (never started in the web window; nothing of the app's runs there)
            self.page_js = None;
            return false;
        }
        let mut out = match self.page_js.as_mut() {
            Some(p) => p.pump(port, &mut self.jar),
            None => return false,
        };
        let drawn = std::mem::take(&mut out.canvas);
        if let Some(t) = out.store.take() {
            if t != self.page_store {
                self.page_store = t;
                save_page_store(&self.page_store);
            }
        }
        if let Some(t) = out.session.take() {
            self.page_session = t;
        }
        if let Some(t) = out.alerts.last() {
            self.st.toast = t.clone();
        }
        if let Some(f) = out.focus {
            // the page's scripts gave a field the keyboard while a tap or a key was handled
            // (a dialog opening on its title), or took it back (Enter sent the form)
            if f.is_empty() {
                if self.st.focus.starts_with("js:") {
                    self.st.focus.clear();
                }
            } else {
                self.st.focus = format!("js:{}", f);
                self.st.kb_pin = false;
                self.st.shift = false;
            }
            self.js_focus_sent = f;
        }
        if out.ptr {
            self.ptr_wanted = true;
        }
        if let Some(t) = out.clip.take() {
            self.clipboard = t;
        }
        if let Some(list) = out.frames.take() {
            self.subs_set(list, now_ms);
        }
        let mut scrolled = false;
        for (id, qx, qy) in std::mem::take(&mut out.scroll) {
            if id.is_empty() {
                // the page itself: as far as asked, or its end once the next layout says where that is
                if qy >= 0 {
                    if qy >= crate::pagejs::SCROLL_END {
                        self.scroll_end = true;
                        self.st.scroll = i32::MAX / 4;
                    } else {
                        self.scroll_end = false;
                        self.st.scroll = qy;
                    }
                    self.fling = 0.0;
                    self.clamp_scroll();
                    scrolled = true;
                }
                continue;
            }
            // a box that scrolls inside itself, by the number its scripts know it by
            let key = format!("@{}", id);
            let reach = id.parse::<i32>().ok().and_then(|j| view::shown_geom().and_then(|g| g.1.reach(j)));
            if qx >= 0 {
                // sideways the layout cannot know the end before it has drawn: the last known one
                let off = match reach {
                    Some((mx, _)) => qx.min(mx),
                    None => if qx >= crate::pagejs::SCROLL_END { 0 } else { qx },
                };
                match self.st.scroll_x.iter().position(|e| e.0 == key) {
                    Some(i) => self.st.scroll_x[i].1 = off,
                    None => self.st.scroll_x.push((key.clone(), off)),
                }
                scrolled = true;
            }
            if qy >= 0 {
                let ky = format!("y:{}", key);
                match self.st.scroll_x.iter().position(|e| e.0 == ky) {
                    Some(i) => self.st.scroll_x[i].1 = qy,
                    None => self.st.scroll_x.push((ky, qy)),
                }
                scrolled = true;
            }
        }
        let changed = out.html.is_some() || scrolled;
        if let Some(h) = out.html {
            self.js_set_html(h);
        }
        // what the page drew on its canvases. One canvas has the frame (its touches and keys
        // are the page's): the first shown. The others shown beside it keep their pictures
        // too. A 3D canvas is kept from its first call, shown or not: its calls make its state.
        let mut painted = false;
        let on_screen = |hits: &[Hit], id: &str| {
            let mine = format!("game:{}", id);
            hits.iter().any(|t| matches!(t.act, Action::Game) && t.tag == mine)
        };
        // a canvas shown on a layer that ignores taps (a map over a game: its target has no
        // size) keeps its picture but never has the frame: no touches, no keys, no pad
        let takes = |hits: &[Hit], id: &str| {
            let mine = format!("game:{}", id);
            hits.iter().any(|t| matches!(t.act, Action::Game) && t.tag == mine && t.w > 0 && t.h > 0)
        };
        let has_frame = self.game.as_ref().map(|g| g.page && g.path == self.path && on_screen(&self.hits, &g.id)).unwrap_or(false);
        if !has_frame {
            let hits = &self.hits;
            if let Some(i) = self.extra.iter().position(|g| takes(hits, &g.id)) {
                let stale = self.game.as_ref().map(|g| !(g.page && g.path == self.path && g.gl.is_some())).unwrap_or(true);
                let g = self.extra.remove(i);
                if let Some(old) = self.game.take() {
                    if !stale {
                        self.extra.push(old);
                    }
                }
                eprintln!("engine: page canvas {}x{} on {}: its drawing shown in its box{}", g.w, g.h, self.path, if g.gl.is_some() { " (3D, drawn by the engine)" } else { "" });
                self.game = Some(g);
            }
        }
        // a canvas drawn on before it had a box: its drawing, now that the layout shows it
        let mut k = 0;
        while k < self.cv_wait.len() {
            if !on_screen(&self.hits, &self.cv_wait[k].0) || self.extra.len() >= 8 {
                k += 1;
                continue;
            }
            let (id, w, h, keys, cmds) = self.cv_wait.remove(k);
            let mut g = crate::games::Game::for_page(&self.path, &id, w, h);
            g.keys = keys && !self.st.hw_kb && !self.framed;
            g.paint(&cmds);
            painted = true;
            let free = self.game.as_ref().map(|p| !(p.page && p.path == self.path)).unwrap_or(true);
            if free && takes(&self.hits, &g.id) {
                eprintln!("engine: page canvas {}x{} on {}: its drawing shown in its box", g.w, g.h, self.path);
                self.game = Some(g);
            } else {
                self.extra.push(g);
            }
        }
        for (id, w, h, keys, is_gl, cmds) in drawn {
            let shown = on_screen(&self.hits, &id);
            // the pad for a page that listens for keys where there is no keyboard; never in a
            // frame (its box is a part of the page around it, not a game's screen)
            let hw_kb = self.st.hw_kb || self.framed;
            let known = match self.game.as_mut() {
                Some(g) if g.page && g.path == self.path && g.id == id => Some(g),
                _ => self.extra.iter_mut().find(|g| g.path == self.path && g.id == id),
            };
            if let Some(g) = known {
                // the pad for a page that listens for keys, where there is no keyboard
                g.keys = keys && !hw_kb;
                let drew = if is_gl { g.paint_gl(&cmds, shown) } else { g.paint(&cmds) };
                painted |= drew && shown;
                continue;
            }
            // a 2D canvas is kept once it has a box of its own on the screen: not a hidden
            // one, not one on a layer that ignores taps (a page's background effect). Until
            // then its drawing waits (the newest only, once it is long: a canvas that keeps
            // drawing starts each frame afresh)
            if !is_gl && !shown {
                match self.cv_wait.iter_mut().find(|e| e.0 == id) {
                    Some(e) => {
                        if e.4.len() + cmds.len() > 400_000 || (e.1, e.2) != (w, h) {
                            e.4.clear();
                        } else {
                            e.4.push('\n');
                        }
                        e.4.push_str(&cmds);
                        e.1 = w;
                        e.2 = h;
                        e.3 = keys;
                    }
                    None => {
                        if self.cv_wait.len() < 8 && cmds.len() <= 400_000 {
                            self.cv_wait.push((id, w, h, keys, cmds));
                        }
                    }
                }
                continue;
            }
            self.cv_wait.retain(|e| e.0 != id);
            if self.extra.len() >= 8 {
                continue;
            }
            let mut g = crate::games::Game::for_page(&self.path, &id, w, h);
            g.keys = keys && !hw_kb;
            let drew = if is_gl { g.paint_gl(&cmds, shown) } else { g.paint(&cmds) };
            painted |= drew && shown;
            let free = self.game.as_ref().map(|p| !(p.page && p.path == self.path)).unwrap_or(true);
            if free && shown && takes(&self.hits, &g.id) {
                eprintln!("engine: page canvas {}x{} on {}: its drawing shown in its box{}", g.w, g.h, self.path, if is_gl { " (3D, drawn by the engine)" } else { "" });
                self.game = Some(g);
            } else {
                self.extra.push(g);
            }
        }
        // the pad is the frame's: one canvas of a page has it
        for g in self.extra.iter_mut() {
            g.keys = false;
        }
        if let Some(nav) = out.nav {
            if nav == "__back" {
                self.act(Action::Back, now_ms);
            } else if http::safe_path(&nav) {
                self.navigate(&nav, true, now_ms);
            }
        } else if let Some(id) = out.pick {
            // a file input of the page asks for a file: the engine's own chooser
            self.pick_open(&format!("js:{}", id));
        }
        changed || painted
    }

    /// Where the last layout put the page's elements, told to its scripts once per layout (and
    /// how far the page is scrolled, when only that moved): they can measure what they made, and
    /// those that watch sizes or scrolling hear of it. True when the page changed for it.
    #[cfg(quickjs)]
    fn js_geom(&mut self, now_ms: u64) -> bool {
        let (told, moved) = self.js_geom_tell();
        if told {
            return self.js_pump(now_ms) || moved;
        }
        moved
    }

    /// The telling itself (before any tap, key or timer reaches the scripts, so what they
    /// measure is the page as it is drawn): (something was told, the page was moved to its end).
    #[cfg(quickjs)]
    fn js_geom_tell(&mut self) -> (bool, bool) {
        if self.page_js.is_none() || self.picker.is_some() {
            return (false, false);
        }
        let Some((key, g, _x, _y)) = view::shown_geom() else { return (false, false) };
        let mut moved = false;
        if self.scroll_end && key != self.geom_sent.0 {
            // the end the scripts asked for, now that the layout knows where it is
            self.scroll_end = false;
            let before = self.st.scroll;
            self.st.scroll = i32::MAX / 4;
            self.clamp_scroll();
            moved = self.st.scroll != before;
        }
        let scroll = self.st.scroll;
        if key != self.geom_sent.0 {
            self.geom_sent = (key, scroll);
            if let Some(p) = self.page_js.as_mut() {
                p.geom(&g.json(scroll));
            }
            return (true, moved);
        }
        if scroll != self.geom_sent.1 {
            self.geom_sent.1 = scroll;
            if let Some(p) = self.page_js.as_mut() {
                p.scrolled(scroll);
            }
            return (true, moved);
        }
        (false, moved)
    }

    #[cfg(not(quickjs))]
    fn js_geom(&mut self, _now_ms: u64) -> bool {
        false
    }

    /// A finger or the mouse on a page whose scripts listen for pointers: "down", "move", "up"
    /// or "cancel" at a place on the screen. True while the page has taken the gesture.
    #[cfg(quickjs)]
    fn js_pointer(&mut self, t: &str, x: i32, y: i32, id: Option<&str>, now_ms: u64) -> bool {
        if t == "down" {
            self.js_geom_tell();
        }
        let (px, py) = match view::shown_geom() {
            Some((_, _, x0, y0)) => (x - x0, y - y0),
            None => (x, y),
        };
        let taken = match self.page_js.as_mut() {
            Some(p) => p.pointer(t, px, py, id, false),
            None => return false,
        };
        self.js_pump(now_ms);
        taken
    }

    #[cfg(not(quickjs))]
    fn js_pointer(&mut self, _t: &str, _x: i32, _y: i32, _id: Option<&str>, _now_ms: u64) -> bool {
        false
    }

    /// The text of the field that has the keyboard, on a page whose scripts hold it.
    #[cfg(quickjs)]
    fn js_field_text(&mut self) -> Option<String> {
        self.page_js.as_mut().and_then(|p| p.field_text())
    }

    #[cfg(not(quickjs))]
    fn js_field_text(&mut self) -> Option<String> {
        None
    }

    /// What the game frame has for the page (its canvas's place on the screen, touches on it,
    /// keys from a keyboard or the pad): told to the page's scripts as a browser tells them.
    /// True when the page changed or drew.
    #[cfg(quickjs)]
    fn js_game_events(&mut self, now_ms: u64) -> bool {
        // (the canvases beside the one with the frame are told where they are, too)
        let mut all: Vec<(String, Vec<String>)> = Vec::new();
        for g in self.game.iter_mut().chain(self.extra.iter_mut()) {
            if g.page {
                let evs = g.take_events(now_ms);
                if !evs.is_empty() {
                    all.push((g.id.clone(), evs));
                }
            }
        }
        if all.is_empty() {
            return false;
        }
        match self.page_js.as_mut() {
            Some(p) => {
                for (id, evs) in all.iter() {
                    for e in evs.iter() {
                        p.game_event(id, e);
                    }
                }
            }
            None => return false,
        }
        self.js_pump(now_ms)
    }

    #[cfg(not(quickjs))]
    fn js_game_events(&mut self, _now_ms: u64) -> bool {
        false
    }

    /// The chooser's answer for a file input of the page's own scripts.
    #[cfg(quickjs)]
    fn js_file(&mut self, id: &str, path: &str, now_ms: u64) {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        match self.page_js.as_mut() {
            Some(p) => p.file(id, path, size),
            None => return,
        }
        self.js_pump(now_ms);
    }

    #[cfg(not(quickjs))]
    fn js_file(&mut self, _id: &str, _path: &str, _now_ms: u64) {}

    #[cfg(quickjs)]
    fn js_set_html(&mut self, h: String) {
        if let Value::Obj(top) = &mut self.page {
            for (k, v) in top.iter_mut() {
                if k != "c" {
                    continue;
                }
                if let Value::Arr(kids) = v {
                    for kid in kids.iter_mut() {
                        if let Value::Obj(fields) = kid {
                            if fields.iter().any(|(fk, fv)| fk == "t" && matches!(fv, Value::Str(s) if s == "page")) {
                                for (fk, fv) in fields.iter_mut() {
                                    if fk == "html" {
                                        *fv = Value::Str(h.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // while the file chooser is open it keeps the screen: the changed page goes to the copy
        // the chooser puts back when it closes
        let fresh = self.composed(&self.page);
        match self.picker.as_mut() {
            Some(p) => p.2 = fresh,
            None => {
                self.tree_gen += 1;
                self.tree = fresh;
            }
        }
    }

    #[cfg(quickjs)]
    fn js_click(&mut self, id: &str, now_ms: u64) {
        self.js_geom_tell();
        match self.page_js.as_mut() {
            Some(p) => p.click(id),
            None => return,
        }
        self.js_pump(now_ms);
    }

    #[cfg(not(quickjs))]
    fn js_click(&mut self, _id: &str, _now_ms: u64) {
        self.st.toast = "This needs the page's own scripts (JavaScript), not in this build.".to_string();
    }

    /// A key for a field of a page running its own scripts: it goes to the document, where the
    /// field's text lives and the page's handlers hear it (keydown, input, keyup; Enter).
    #[cfg(quickjs)]
    fn js_key(&mut self, id: &str, k: &str, now_ms: u64) {
        self.js_geom_tell();
        let alive = match self.page_js.as_mut() {
            Some(p) => p.key(id, k),
            None => return,
        };
        self.js_focus_sent = id.to_string();
        if !alive {
            // the field is no longer in the page (its scripts rebuilt that part)
            self.st.focus.clear();
            self.js_focus_sent.clear();
        }
        self.js_pump(now_ms);
    }

    #[cfg(not(quickjs))]
    fn js_key(&mut self, _id: &str, _k: &str, _now_ms: u64) {}

    /// The page's scripts are told which field has the keyboard when that changed (a tap on a
    /// field, a tap away, Esc): they hear focus and blur, and change for a field left with new
    /// text; the page then shows the field outlined. True when the page changed.
    #[cfg(quickjs)]
    fn js_sync_focus(&mut self, tap: bool, now_ms: u64) -> bool {
        let want = self.st.focus.strip_prefix("js:").unwrap_or("").to_string();
        if want == self.js_focus_sent {
            return false;
        }
        let alive = match self.page_js.as_mut() {
            Some(p) => p.focus(&want, tap),
            None => {
                self.js_focus_sent = want;
                return false;
            }
        };
        self.js_focus_sent = want;
        if !alive {
            self.st.focus.clear();
            self.js_focus_sent.clear();
        }
        self.js_pump(now_ms)
    }

    #[cfg(not(quickjs))]
    fn js_sync_focus(&mut self, _tap: bool, _now_ms: u64) -> bool {
        false
    }

    /// The page's timers, when one is due. True when the page changed.
    #[cfg(quickjs)]
    fn js_tick(&mut self, now_ms: u64) -> bool {
        match self.page_js.as_mut() {
            Some(p) if p.next_ms.map(|t| t <= now_ms).unwrap_or(false) => p.tick(now_ms),
            _ => return false,
        }
        self.js_pump(now_ms)
    }

    #[cfg(not(quickjs))]
    fn js_tick(&mut self, _now_ms: u64) -> bool {
        false
    }

    /// The screen = the page's own content, then one card per loaded region.
    fn compose(&mut self) {
        self.tree_gen += 1;
        self.tree = self.composed(&self.page);
    }

    /// A page with the loaded regions as cards under it.
    fn composed(&self, page: &Value) -> Value {
        let mut kids: Vec<Value> = page.arr("c").to_vec();
        for r in self.regions.iter() {
            if let Some(v) = &r.view {
                if v.arr("c").is_empty() {
                    continue; // nothing native in this region (chrome only): no card
                }
                kids.push(json::obj(vec![
                    ("t", Value::Str("card".to_string())),
                    ("x", Value::Str(v.sd("x").to_string())),
                    ("c", Value::Arr(v.arr("c").to_vec())),
                ]));
            }
        }
        let mut items: Vec<(String, Value)> = match page {
            Value::Obj(o) => o.clone(),
            _ => Vec::new(),
        };
        items.retain(|(k, _)| k != "c");
        items.push(("c".to_string(), Value::Arr(kids)));
        Value::Obj(items)
    }

    /// The current page converted again for the monitor's width (its own layout: cards side by
    /// side where they fit). Called by the device loop after the panel's frame is out.
    pub fn fetch_hdmi(&mut self, w: i32, h: i32) {
        if self.web.is_some() {
            // a web page is laid out here for whatever screen draws it: the monitor's copy is it
            self.hdmi_page = Some(self.page.clone());
            self.hdmi_stale = false;
            return;
        }
        self.hdmi_stale = false;
        if self.picker.is_some() {
            self.hdmi_page = None;
            return;
        }
        let p = self.path.clone();
        let got = {
            // the request says the monitor's size and scale
            let _swap = crate::gfx::SizeSwap::to_at(w, h, crate::screen::monitor_ppi10(h));
            http::request(self.port, "GET", &p, None, "", &mut self.jar)
        };
        self.hdmi_page = match got {
            Ok(r) if (200..300).contains(&r.status) => json::parse(&r.body).ok().filter(|v| v.sd("t") == "screen"),
            _ => None,
        };
    }

    /// What the monitor shows: the page laid out for it (or the panel's when that fetch failed),
    /// no keyboard and no focus ring, the panel's scroll carried over in proportion.
    pub fn hdmi_view(&self, wall: Option<std::sync::Arc<crate::gfx::Wall>>, scroll: i32) -> (Value, view::State) {
        let tree = match &self.hdmi_page {
            Some(p) if self.picker.is_none() => self.composed(p),
            _ => self.tree.clone(),
        };
        let mut st = self.st.clone();
        st.focus.clear();
        st.kb_pin = false;
        st.wall = wall;
        st.scroll = scroll;
        st.geom = false;
        (tree, st)
    }

    /// Everything the monitor's picture depends on, the panel's scroll aside.
    pub fn hdmi_key(&self) -> String {
        format!("{}|{}", self.frame_key(), self.hdmi_page.is_some())
    }

    /// The wallpaper fitted to another size (the monitor's), from the same picture.
    /// The screen changed size (the monitor became the screen, the panel again, or the
    /// monitor's mode changed): the frame is drawn anew at the new size, the wallpaper fitted to
    /// it, a page's scripts told the new size; a view the app lays out is fetched again for it.
    pub fn screen_resized(&mut self) {
        if let Some(g) = self.games.as_mut() {
            g.resized();
        }
        self.last_frame = None;
        self.spare = None;
        self.geom_sent = (0, 0);
        self.st.wall = self.wall_for(crate::gfx::scr_w(), crate::gfx::scr_h());
        self.hdmi_page = None;
        self.hdmi_stale = true;
        // a page with scripts keeps running (a game, a form half filled) and is laid out again;
        // anything else is asked of the app again, for the new size
        #[cfg(quickjs)]
        let scripted = self.page_js.is_some();
        #[cfg(not(quickjs))]
        let scripted = false;
        if !scripted {
            self.refresh_now = true;
        }
    }

    pub fn wall_for(&self, w: i32, h: i32) -> Option<std::sync::Arc<crate::gfx::Wall>> {
        let b = self.wall_bytes.as_ref()?;
        let (iw, ih, rgba) = crate::images::decode_any(b)?;
        crate::gfx::wall_from(&rgba, iw, ih, w, h).map(std::sync::Arc::new)
    }

    /// GET a path as a view, following redirects that stay on this app.
    pub fn navigate(&mut self, path: &str, push: bool, now_ms: u64) {
        if self.web.is_some() {
            // the web window: an address on the web
            match crate::url::Url::parse(path) {
                Ok(u) => self.web_go(u, "GET", None, push, now_ms),
                Err(e) => self.st.toast = e,
            }
            return;
        }
        if push {
            // the app's page that plays a game pack: a pack that is on this device plays here
            if let Some(id) = self.native_game(path) {
                self.open_games(Some(&id), now_ms);
                return;
            }
        }
        let mut p = path.to_string();
        crate::images::forget_old();
        for _ in 0..MAX_REDIRECTS {
            let r = match http::request(self.port, "GET", &p, None, "", &mut self.jar) {
                Ok(r) => r,
                Err(e) => {
                    let t = msg_screen("Not reachable", &["The HOM3 app did not answer.", e.as_str()], true);
                    self.st.toast.clear();
                    self.show(t, &p, now_ms, false);
                    return;
                }
            };
            if (300..400).contains(&r.status) {
                match r.header("location").and_then(|l| http::local_location(l, self.port)) {
                    Some(next) => {
                        p = next;
                        continue;
                    }
                    None => {
                        self.st.toast = "Refused: that link leaves this device.".to_string();
                        return;
                    }
                }
            }
            if push && p != self.path {
                self.history.push(self.path.clone());
                self.back_cache.push((self.path.clone(), self.page.clone(), self.st.scroll));
                if self.history.len() > MAX_HISTORY {
                    self.history.remove(0);
                }
                if self.back_cache.len() > MAX_HISTORY {
                    self.back_cache.remove(0);
                }
            }
            self.st.toast.clear();
            let ctype = r.header("content-type").unwrap_or("").to_ascii_lowercase();
            if r.status == 404 && !(ctype.contains("json") && json::parse(&r.body).map(|v| v.sd("t") == "screen").unwrap_or(false)) {
                // a link to an address the app has no page for (a menu entry ahead of its page)
                eprintln!("engine: {}: the app has no page here (404)", p);
                let t = msg_screen(&p, &["The app has no page here.", "Nothing in the app answers this address (HTTP 404): the link that led here points to a page the app does not have."], true);
                self.show(t, &p, now_ms, false);
                return;
            }
            if ctype.contains("json") {
                match json::parse(&r.body) {
                    Ok(v) if v.sd("t") == "screen" => {
                        self.show(v, &p, now_ms, false);
                        return;
                    }
                    Ok(v) => {
                        let detail = v.s("detail").unwrap_or("").to_string();
                        let status = format!("HTTP {}", r.status);
                        if r.status == 401 || r.status == 403 {
                            eprintln!("engine: {} refused ({}): {}", p, r.status, String::from_utf8_lossy(&r.body).chars().take(300).collect::<String>());
                        }
                        let t = if r.status == 401 || r.status == 403 {
                            // the app keeps this page behind a room: its own unlock path when the
                            // answer names one, else Home leads to its door
                            match unlock_path(&v) {
                                Some(u) => {
                                    let mut t = msg_screen(&p, &["This page is locked.", detail.as_str()], true);
                                    if let Value::Obj(o) = &mut t {
                                        if let Some((_, Value::Arr(c))) = o.iter_mut().find(|(k, _)| k == "c") {
                                            c.push(Value::Obj(vec![
                                                ("t".to_string(), Value::Str("button".to_string())),
                                                ("x".to_string(), Value::Str("Unlock".to_string())),
                                                ("go".to_string(), Value::Str(u)),
                                                ("s".to_string(), Value::Str("primary".to_string())),
                                            ]));
                                        }
                                    }
                                    t
                                }
                                None => msg_screen(&p, &["This page is locked.", "Open its room from Home, then come back.", detail.as_str()], true),
                            }
                        } else {
                            msg_screen(&p, &["This page answered with data, not a screen.", status.as_str(), detail.as_str()], true)
                        };
                        self.show(t, &p, now_ms, false);
                        return;
                    }
                    Err(e) => {
                        let t = msg_screen(&p, &["The page's answer could not be read.", e.as_str()], true);
                        self.show(t, &p, now_ms, false);
                        return;
                    }
                }
            }
            let status = format!("HTTP {}", r.status);
            let t = msg_screen(&p, &["This page has no native view yet.", status.as_str()], true);
            self.show(t, &p, now_ms, false);
            return;
        }
        self.st.toast = "Too many redirects.".to_string();
    }

    fn post_ui(&mut self, path: &str, d: &Option<Value>, now_ms: u64) {
        let mut fields: Vec<(String, Value)> = Vec::new();
        collect(&self.tree, &self.st, &mut fields);
        let body = json::obj(vec![
            ("fields", Value::Obj(fields)),
            ("data", d.clone().unwrap_or(Value::Null)),
            ("from", Value::Str(self.path.clone())),
        ]);
        match http::request(self.port, "POST", path, Some(body.to_json().as_bytes()), "application/json", &mut self.jar) {
            Ok(r) => match json::parse(&r.body) {
                Ok(v) if v.sd("t") == "screen" => self.show(v, path, now_ms, false),
                _ => self.st.toast = format!("Saved? The app answered HTTP {}.", r.status),
            },
            Err(e) => self.st.toast = format!("Not sent: {}", e),
        }
    }

    /// The door and other direct API calls: the client posts JSON itself, so a
    /// session cookie the app sets lands in this client's memory only.
    fn post_api(&mut self, path: &str, tmpl: &Option<Value>, next: &Option<String>, enc: &Option<String>, now_ms: u64) {
        let body = fill(tmpl.as_ref().unwrap_or(&Value::Obj(Vec::new())), &self.st);
        let form = enc.as_deref() == Some("form");
        let bytes: Vec<u8> = if form { form_encode(&body).into_bytes() } else { body.to_json().into_bytes() };
        let ctype = if form { "application/x-www-form-urlencoded" } else { "application/json" };
        let result = http::request(self.port, "POST", path, Some(bytes.as_slice()), ctype, &mut self.jar);
        // whatever happened, secrets typed for this call are gone now
        let secret_names: Vec<String> = self.st.fields.iter().map(|(k, _)| k.clone()).filter(|k| {
            find_node(&self.tree, "field", k).map(|n| n.sd("s") == "secret").unwrap_or(false)
        }).collect();
        for k in secret_names {
            self.st.set_field(&k, String::new());
        }
        match result {
            Ok(r) if (200..300).contains(&r.status) => {
                self.st.focus.clear();
                let to = next.clone().filter(|p| http::safe_path(p)).unwrap_or_else(|| "/".to_string());
                self.history.clear();
                self.back_cache.clear();
                self.navigate(&to, false, now_ms);
            }
            Ok(r) => {
                let detail = refusal_text(&r.body);
                self.st.toast = detail.unwrap_or_else(|| format!("Refused (HTTP {})", r.status));
            }
            Err(e) => self.st.toast = format!("Not sent: {}", e),
        }
    }

    /// The page form `fid`: (action, method).
    fn form_def(&self, fid: &str) -> Option<(Option<String>, String)> {
        let mut all: Vec<&Value> = Vec::new();
        walk(&self.tree, &mut all);
        for n in all.iter() {
            if let Some(f) = n.get("form") {
                if f.sd("id") == fid {
                    let method = f.s("method").unwrap_or("get").to_ascii_lowercase();
                    return Some((f.s("action").map(|s| s.to_string()), method));
                }
            }
        }
        None
    }

    /// Submit a page form the way the browser would (no JavaScript involved).
    fn submit(&mut self, fid: &str, bn: &Option<String>, bv: &Option<String>, now_ms: u64) {
        let (action, method) = match self.form_def(fid) {
            Some(d) => d,
            None => {
                self.st.toast = "That form is no longer on screen.".to_string();
                return;
            }
        };
        let mut pairs = form_values(&self.tree, &self.st, fid);
        if let Some(n) = bn {
            pairs.push((n.clone(), bv.clone().unwrap_or_default()));
        }
        let here: String = self.path.split('?').next().unwrap_or("/").to_string();
        let target = action.filter(|a| http::safe_path(a)).unwrap_or(here);
        self.st.focus.clear();
        if method == "get" {
            let q = urlencode(&pairs);
            let to = if q.is_empty() { target } else { format!("{}?{}", target, q) };
            self.navigate(&to, true, now_ms);
            return;
        }
        if self.form_enc(fid) == "multipart" {
            let mut files: Vec<(String, String, Vec<u8>)> = Vec::new();
            let mut all: Vec<&Value> = Vec::new();
            walk(&self.tree, &mut all);
            let chosen: Vec<(String, String)> = all
                .iter()
                .filter(|n| n.sd("t") == "file" && n.sd("f") == fid)
                .filter_map(|n| self.st.file(n.sd("n")).map(|p| (n.sd("n").to_string(), p.to_string())))
                .collect();
            for (k, p) in chosen {
                match read_upload(&p) {
                    Ok(data) => files.push((k, p.rsplit('/').next().unwrap_or("file").to_string(), data)),
                    Err(e) => {
                        self.st.toast = e;
                        return;
                    }
                }
            }
            let (body, ctype) = http::multipart(&pairs, &files, now_ms);
            self.post_body(&target, body, &ctype, now_ms, false, None);
            return;
        }
        let body = urlencode(&pairs);
        self.post_form(&target, body, now_ms, false);
    }

    fn form_enc(&self, fid: &str) -> String {
        let mut all: Vec<&Value> = Vec::new();
        walk(&self.tree, &mut all);
        for n in all.iter() {
            if let Some(f) = n.get("form") {
                if f.sd("id") == fid {
                    return f.sd("enc").to_string();
                }
            }
        }
        String::new()
    }

    /// POST form-encoded to one of the app's routes, then show where it leads.
    fn post_form(&mut self, path: &str, body: String, now_ms: u64, reload: bool) {
        self.post_body(path, body.into_bytes(), "application/x-www-form-urlencoded", now_ms, reload, None)
    }

    /// POST a body to one of the app's routes, then show where it leads: the app's redirect,
    /// a returned page, `after` (where the page's own handler would have gone), or a reload.
    fn post_body(&mut self, path: &str, body: Vec<u8>, ctype: &str, now_ms: u64, reload: bool, after: Option<String>) {
        if self.pending_say_path.as_deref() != Some(path) {
            self.pending_say = None; // a message belongs to the send it was read from
        }
        let result = http::request(self.port, "POST", path, Some(body.as_slice()), ctype, &mut self.jar);
        let secret_names: Vec<String> = self.st.fields.iter().map(|(k, _)| k.clone()).filter(|k| {
            find_node(&self.tree, "field", k).map(|n| n.sd("s") == "secret").unwrap_or(false)
        }).collect();
        for k in secret_names {
            self.st.set_field(&k, String::new());
        }
        match result {
            Ok(r) if (300..400).contains(&r.status) => {
                match r.header("location").and_then(|l| http::local_location(l, self.port)) {
                    Some(to) => self.navigate(&to, true, now_ms),
                    None => self.st.toast = "Refused: that answer leads off this device.".to_string(),
                }
            }
            Ok(r) if (200..300).contains(&r.status) => {
                let said = said_text(self.pending_say.take(), &r.body);
                if let Some(to) = after.filter(|p| http::safe_path(p)) {
                    self.navigate(&to, true, now_ms);
                    if let Some(t) = said {
                        self.st.toast = t;
                    }
                    return;
                }
                let parsed = json::parse(&r.body).ok().filter(|v| v.sd("t") == "screen" && !v.truthy("partial"));
                match parsed {
                    Some(v) if !reload => {
                        let here = self.path.clone();
                        self.history.push(here);
                        self.show(v, path, now_ms, false);
                    }
                    _ => {
                        let here = self.path.clone();
                        let scroll = self.st.scroll;
                        self.navigate(&here, false, now_ms);
                        if self.path == here {
                            // the same page again: keep the place; a redirect (an unlock that
                            // leads to the next room's door) starts the new page at its top
                            self.st.scroll = scroll;
                            self.clamp_scroll();
                        }
                        self.st.toast = said.unwrap_or_else(|| "Done.".to_string());
                    }
                }
            }
            Ok(r) => {
                let detail = refusal_text(&r.body);
                self.st.toast = detail.unwrap_or_else(|| format!("Refused (HTTP {})", r.status));
            }
            Err(e) => self.st.toast = format!("Not sent: {}", e),
        }
    }

    /// Run a handler's steps in order; a step that is refused stops the rest. The last step's
    /// `after` (or the app's redirect) decides where the screen goes.
    fn send_steps(&mut self, list: &[Value], now_ms: u64) {
        self.st.focus.clear();
        let n = list.len();
        for (i, step) in list.iter().enumerate() {
            let action = step.sd("action").to_string();
            eprintln!("engine: send {} {} ({})", step.s("method").unwrap_or("post"), action, step.s("enc").unwrap_or("form"));
            if let Some(t) = step.s("say") {
                self.pending_say = Some(t.to_string());
                self.pending_say_path = Some(action.clone());
            }
            if let Some(sw) = step.get("swap") {
                // HTMX: the answer goes into its target, by the element's own method
                if let Some(t) = sw.s("target") {
                    let mode = sw.s("mode").unwrap_or("innerHTML").to_string();
                    let method = step.sd("method").to_ascii_uppercase();
                    let mut pairs: Vec<(String, String)> = Vec::new();
                    if let Some(Value::Obj(o)) = step.get("vals") {
                        for (k, x) in o.iter() {
                            let val = match x {
                                Value::Str(s) if s.starts_with('$') => self.st.field(&s[1..]).map(|v| v.to_string()).unwrap_or_default(),
                                Value::Str(s) => s.clone(),
                                Value::Int(n) => n.to_string(),
                                Value::Num(n) => format!("{}", n),
                                Value::Bool(b) => b.to_string(),
                                _ => String::new(),
                            };
                            pairs.push((k.clone(), val));
                        }
                    }
                    if let Some(f) = step.s("form") {
                        // HTMX sends the enclosing form's fields with the element's own values
                        let mut all: Vec<&Value> = Vec::new();
                        walk(&self.tree, &mut all);
                        for nd in all {
                            if nd.s("f") != Some(f) {
                                continue;
                            }
                            if let Some(nm) = nd.s("n") {
                                let val = match nd.sd("t") {
                                    "field" => self.st.field(nm).map(|v| v.to_string()).unwrap_or_else(|| nd.sd("v").to_string()),
                                    "select" => self.st.select(nm).map(|v| v.to_string()).unwrap_or_else(|| nd.sd("v").to_string()),
                                    _ => continue,
                                };
                                if !pairs.iter().any(|(k, _)| k == nm) {
                                    pairs.push((nm.to_string(), val));
                                }
                            }
                        }
                    }
                    let body = urlencode(&pairs);
                    let t = t.to_string();
                    if method == "GET" || method.is_empty() {
                        let sep = if action.contains('?') { '&' } else { '?' };
                        let url = if body.is_empty() { action.clone() } else { format!("{}{}{}", action, sep, body) };
                        self.swap(&url, &t, &mode, "GET", None, now_ms);
                    } else {
                        self.swap(&action, &t, &mode, &method, Some((body.into_bytes(), "application/x-www-form-urlencoded".to_string())), now_ms);
                    }
                    if i + 1 < n {
                        continue;
                    }
                    return;
                }
            }
            let get = step.sd("method").eq_ignore_ascii_case("get");
            // $file:REF values are files chosen for a file input; the rest fill from the page
            let mut file_refs: Vec<(String, String)> = Vec::new();
            let mut plain: Vec<(String, Value)> = Vec::new();
            if let Some(Value::Obj(o)) = step.get("vals") {
                for (k, x) in o.iter() {
                    match x {
                        Value::Str(s) if s.starts_with("$file:") => file_refs.push((k.clone(), s[6..].to_string())),
                        other => plain.push((k.clone(), other.clone())),
                    }
                }
            }
            let vals = fill_from(&Value::Obj(plain), &self.tree, &self.st);
            let last = i + 1 == n;
            let after = if last { step.s("after").map(|s| s.to_string()) } else { None };
            let form = step.sd("enc") != "json"; // HTMX steps carry no enc and post as a form
            let mut pairs: Vec<(String, String)> = Vec::new();
            if let Value::Obj(o) = &vals {
                for (k, x) in o.iter() {
                    let v = match x {
                        Value::Str(s) => s.clone(),
                        Value::Int(i) => i.to_string(),
                        Value::Bool(b) => b.to_string(),
                        Value::Num(f) => f.to_string(),
                        _ => continue,
                    };
                    pairs.push((k.clone(), v));
                }
            }
            if get {
                let q = urlencode(&pairs);
                let to = if q.is_empty() { action } else { format!("{}?{}", action, q) };
                if last {
                    self.navigate(&to, true, now_ms);
                }
                continue;
            }
            if step.sd("enc") == "file" {
                // the chosen file is the whole request body
                let chosen = file_refs.iter().find(|(k, _)| k == "$body").and_then(|(_, r)| self.st.file(r).map(|p| p.to_string()));
                match chosen {
                    Some(p) => match read_upload(&p) {
                        Ok(data) => self.post_body(&action, data, "application/octet-stream", now_ms, true, after),
                        Err(e) => {
                            self.st.toast = e;
                            return;
                        }
                    },
                    None => {
                        self.st.toast = "Choose a file first.".to_string();
                        return;
                    }
                }
            } else if step.sd("enc") == "multipart" || !file_refs.is_empty() {
                let mut files: Vec<(String, String, Vec<u8>)> = Vec::new();
                for (k, r) in file_refs.iter() {
                    match self.st.file(r).map(|p| p.to_string()) {
                        Some(p) => match read_upload(&p) {
                            Ok(data) => files.push((k.clone(), p.rsplit('/').next().unwrap_or("file").to_string(), data)),
                            Err(e) => {
                                self.st.toast = e;
                                return;
                            }
                        },
                        None => {
                            self.st.toast = "Choose a file first.".to_string();
                            return;
                        }
                    }
                }
                let (body, ctype) = http::multipart(&pairs, &files, now_ms);
                self.post_body(&action, body, &ctype, now_ms, true, after);
            } else if form {
                self.post_body(&action, urlencode(&pairs).into_bytes(), "application/x-www-form-urlencoded", now_ms, true, after);
            } else {
                self.post_body(&action, vals.to_json().into_bytes(), "application/json", now_ms, true, after);
            }
            if !last && (self.st.toast.starts_with("Refused") || self.st.toast.starts_with("Not sent")) {
                return;
            }
        }
    }

    pub fn act(&mut self, a: Action, now_ms: u64) {
        let a = if self.web.is_some() {
            match self.web_act(a, now_ms) {
                Some(rest) => rest,
                None => return,
            }
        } else {
            a
        };
        if let Action::Go(p) = &a {
            if let Some(rest) = p.strip_prefix("pick:") {
                let rest = rest.to_string();
                self.pick_step(&rest, now_ms);
                return;
            }
        }
        if let Action::Back = a {
            if self.picker.is_some() {
                self.pick_close();
                return;
            }
        }
        match a {
            Action::Pick { name } => self.pick_open(&name),
            Action::Submit { form, bn, bv } => self.submit(&form, &bn, &bv, now_ms),
            Action::Send { steps, confirm } => {
                let list: Vec<Value> = match steps {
                    Value::Arr(a) => a,
                    other => vec![other],
                };
                let key = list.first().map(|s| s.sd("action").to_string()).unwrap_or_default();
                if list.iter().any(|s| !http::safe_path(s.sd("action"))) {
                    self.st.toast = "Refused: that action leaves this device.".to_string();
                    return;
                }
                if let Some(q) = confirm {
                    let armed = matches!(&self.armed, Some((k, t)) if *k == key && now_ms.saturating_sub(*t) < 4000);
                    if !armed {
                        self.armed = Some((key.clone(), now_ms));
                        self.st.toast = format!("{} Tap again to confirm.", q);
                        return;
                    }
                }
                self.armed = None;
                self.send_steps(&list, now_ms);
            }
            Action::Swap { url, target, mode } => {
                self.swap(&url, &target, &mode, "GET", None, now_ms);
            }
            Action::Game => {}
            Action::GameClick(id) => {
                if let Some(g) = self.game.as_mut() {
                    g.click(&id);
                }
            }
            Action::Go(p) => {
                if let Some(rest) = p.strip_prefix("hom3games:") {
                    let id = rest.to_string();
                    self.open_games(if id.is_empty() { None } else { Some(&id) }, now_ms);
                } else if http::safe_path(&p) {
                    self.navigate(&p, true, now_ms);
                } else {
                    self.st.toast = "Refused: that link leaves this device.".to_string();
                }
            }
            Action::Back => {
                if let Some(p) = self.history.pop() {
                    // the page as it was: shown at once, then fetched again so it is current
                    let cached = self.back_cache.pop().filter(|(cp, _, _)| *cp == p);
                    match cached {
                        Some((_, page, scroll)) => {
                            self.st.toast.clear();
                            self.js_hold = true;
                            self.show(page, &p, now_ms, false);
                            self.js_hold = false;
                            self.st.scroll = scroll;
                            self.refresh_now = true;
                        }
                        None => self.navigate(&p, false, now_ms),
                    }
                }
            }
            Action::Post { path, d } => self.post_ui(&path, &d, now_ms),
            Action::Api { path, json, next, enc } => self.post_api(&path, &json, &next, &enc, now_ms),
            Action::Focus { name, secret, num } => {
                // the field's place on screen, from the last render, before the keyboard opens
                let rect = self.hits.iter().find(|h| matches!(&h.act, Action::Focus { name: n, .. } if *n == name)).map(|h| (h.y, h.h));
                self.st.focus = name.clone();
                self.st.kb_pin = num || (secret && name.to_ascii_lowercase().contains("pin"));
                self.st.shift = false;
                self.st.toast.clear();
                // the keyboard takes the bottom of the screen: bring the field above it
                if let Some((y, h)) = rect {
                    let bottom = scr_h() - self.kb_h();
                    if y + h > bottom - 16 {
                        self.st.scroll += y + h - (bottom - 16);
                        self.clamp_scroll();
                    }
                }
                // a field of a page running its own scripts: they hear the tap (focus, click)
                if name.starts_with("js:") {
                    self.js_sync_focus(true, now_ms);
                }
            }
            Action::Toggle { name, post, d, send } => {
                let cur = match find_node(&self.tree, "toggle", &name) {
                    Some(n) => self.st.toggle(&name).unwrap_or(n.truthy("on")),
                    None => self.st.toggle(&name).unwrap_or(false),
                };
                self.st.set_toggle(&name, !cur);
                if let Some(p) = post {
                    self.post_ui(&p, &d, now_ms);
                } else if let Some(sd) = send {
                    let list: Vec<Value> = match sd {
                        Value::Arr(a) => a,
                        other => vec![other],
                    };
                    if list.iter().any(|s| !http::safe_path(s.sd("action"))) {
                        self.st.toast = "Refused: that action leaves this device.".to_string();
                        return;
                    }
                    self.send_steps(&list, now_ms);
                }
            }
            Action::Select { name, opts, post, d } => {
                let vals: Vec<String> = opts.into_iter().flatten().collect();
                if vals.is_empty() {
                    return;
                }
                let cur = self.st.select(&name).map(|s| s.to_string())
                    .or_else(|| find_node(&self.tree, "select", &name).and_then(|n| n.s("v").map(|s| s.to_string())));
                let i = cur.and_then(|c| vals.iter().position(|v| *v == c)).map(|i| (i + 1) % vals.len()).unwrap_or(0);
                self.st.set_select(&name, vals[i].clone());
                if let Some(live) = find_node(&self.tree, "select", &name).and_then(|n| n.get("live")).cloned() {
                    self.fire_live(&name, &live, now_ms);
                }
                if let Some(p) = post {
                    self.post_ui(&p, &d, now_ms);
                }
            }
            Action::Key(k) => self.key(&k, now_ms),
            Action::JsClick(id) => self.js_click(&id, now_ms),
            // (a page's words become its own targets when it is laid out: never one here)
            // (a slider answers the finger itself: touch_event)
            Action::ScrollX { .. } | Action::ScrollY { .. } | Action::PageRun(_) | Action::Range { .. } => {}
        }
    }

    pub fn key(&mut self, k: &str, now_ms: u64) {
        // a field of a page in a frame has the keyboard: the key goes to that page (Shift is the
        // keyboard's own: its letters come to the frame as they are drawn)
        if let Some(id) = self.st.focus.strip_prefix("sub:").map(|t| t.to_string()) {
            if k == "shift" {
                self.st.shift = !self.st.shift;
                return;
            }
            self.st.shift = false;
            match self.sub_index(&id) {
                Some(i) => {
                    self.with_sub(i, |c| c.key(k, now_ms));
                    if let Some(j) = self.sub_index(&id) {
                        self.subs[j].dirty = true;
                    }
                }
                None => self.st.focus.clear(),
            }
            return;
        }
        // a field of a page running its own scripts: the key goes to the document, where the
        // field's text lives (typing adds to what it holds) and the page's handlers hear it
        let was = self.st.focus.clone();
        if let Some(id) = was.strip_prefix("js:") {
            if k == "shift" {
                self.st.shift = !self.st.shift;
            } else {
                self.js_key(id, k, now_ms);
                self.st.shift = false;
            }
            return;
        }
        self.key_typed(k, now_ms);
    }

    fn key_typed(&mut self, k: &str, now_ms: u64) {
        if self.st.focus.is_empty() {
            return;
        }
        let name = self.st.focus.clone();
        if let Some(live) = find_node(&self.tree, "field", &name).and_then(|n| n.get("live")).cloned() {
            if k == "enter" {
                self.live_due = None;
                self.fire_live(&name, &live, now_ms);
            } else if live.sd("on") == "typing" && k != "shift" {
                let delay = live.get("delay").and_then(|d| if let Value::Int(n) = d { Some(*n as u64) } else { None }).unwrap_or(300);
                self.live_due = Some((now_ms + delay, name.clone()));
            }
        }
        let mut v = self.st.field(&name).map(|s| s.to_string())
            .unwrap_or_else(|| find_node(&self.tree, "field", &name).map(|n| n.sd("v").to_string()).unwrap_or_default());
        match k {
            "back" => {
                v.pop();
                self.st.set_field(&name, v);
            }
            "shift" => self.st.shift = !self.st.shift,
            "enter" if name == crate::browse::ADDRESS => {
                self.st.focus.clear();
                match crate::browse::typed(&v) {
                    Ok(u) => self.web_go(u, "GET", None, true, now_ms),
                    Err(e) => self.st.toast = e,
                }
            }
            "enter" => {
                let node = find_node(&self.tree, "field", &name).cloned();
                self.st.focus.clear();
                if let Some(n) = node {
                    if let Some(api) = n.s("api") {
                        let a = Action::Api {
                            path: api.to_string(),
                            json: n.get("json").cloned(),
                            next: n.s("next").map(|s| s.to_string()),
                            enc: n.s("enc").map(|s| s.to_string()),
                        };
                        self.act(a, now_ms);
                    } else if let Some(p) = n.s("post") {
                        let a = Action::Post { path: p.to_string(), d: n.get("d").cloned() };
                        self.act(a, now_ms);
                    } else if let Some(f) = n.s("f") {
                        // Enter in a page form's field submits that form, as in the browser
                        let a = Action::Submit { form: f.to_string(), bn: None, bv: None };
                        self.act(a, now_ms);
                    } else if let Some(a) = self.enter_action(&name) {
                        // no form: the page's button that sends this field (Set PIN, Search, Send)
                        self.act(a, now_ms);
                    }
                }
            }
            _ => {
                if v.chars().count() < 256 {
                    v.push_str(k);
                    self.st.set_field(&name, v);
                }
                self.st.shift = false;
            }
        }
    }

    /// An HTMX tab: fetch the partial (converted) and put its content into the page's node
    /// with that id, in place; the page, scroll and typed values stay.
    fn swap(&mut self, url: &str, target: &str, mode: &str, method: &str, body: Option<(Vec<u8>, String)>, _now_ms: u64) {
        if !http::safe_path(url) {
            return;
        }
        let got = match &body {
            Some((b, ct)) => http::request(self.port, method, url, Some(b.as_slice()), ct, &mut self.jar),
            None => http::request(self.port, method, url, None, "", &mut self.jar),
        };
        let content = match got {
            Ok(r) if (200..300).contains(&r.status) => match json::parse(&r.body).ok().filter(|v| v.sd("t") == "screen") {
                Some(sc) => sc.arr("c").to_vec(),
                None if r.body.iter().all(|b| b.is_ascii_whitespace()) => Vec::new(), // an empty answer swaps in nothing
                None => {
                    self.st.toast = "That part did not load.".to_string();
                    return;
                }
            },
            Ok(r) => {
                self.st.toast = refusal_text(&r.body).unwrap_or_else(|| format!("Refused (HTTP {})", r.status));
                return;
            }
            Err(e) => {
                self.st.toast = e;
                return;
            }
        };
        if mode == "none" {
            return;
        }
        if swap_into(&mut self.page, target, mode, &content) {
            if let Some(hp) = self.hdmi_page.as_mut() {
                swap_into(hp, target, mode, &content);
            }
            self.compose();
        } else {
            self.st.toast = "That part has no place on this page.".to_string();
        }
    }

    /// A live field's HTMX fetch: its value (by its name) to its url, the answer into its target.
    fn fire_live(&mut self, name: &str, live: &Value, now_ms: u64) {
        let (url, target) = match (live.s("url"), live.s("target")) {
            (Some(u), Some(t)) => (u.to_string(), t.to_string()),
            _ => return,
        };
        let mode = live.s("mode").unwrap_or("innerHTML").to_string();
        let value = self.st.field(name).or_else(|| self.st.select(name)).map(|v| v.to_string())
            .or_else(|| find_node(&self.tree, "field", name).or_else(|| find_node(&self.tree, "select", name)).and_then(|n| n.s("v").map(|v| v.to_string())))
            .unwrap_or_default();
        let body = urlencode(&[(name.to_string(), value)]);
        let method = live.sd("method").to_ascii_uppercase();
        if method == "GET" || method.is_empty() {
            let sep = if url.contains('?') { '&' } else { '?' };
            self.swap(&format!("{}{}{}", url, sep, body), &target, &mode, "GET", None, now_ms);
        } else {
            self.swap(&url, &target, &mode, &method, Some((body.into_bytes(), "application/x-www-form-urlencoded".to_string())), now_ms);
        }
    }

    /// The button whose handler sends this field's value (its steps refer to `$name`), if one.
    fn enter_action(&self, name: &str) -> Option<Action> {
        let mut all: Vec<&Value> = Vec::new();
        walk(&self.tree, &mut all);
        let want = format!("${}", name);
        for n in all.iter() {
            if n.sd("t") != "button" {
                continue;
            }
            if let Some(Value::Arr(steps)) = n.get("send") {
                let refers = steps.iter().any(|s| match s.get("vals") {
                    Some(Value::Obj(o)) => o.iter().any(|(_, v)| matches!(v, Value::Str(x) if *x == want)),
                    _ => false,
                });
                if refers {
                    return Some(Action::Send { steps: Value::Arr(steps.clone()), confirm: n.s("confirm").map(|s| s.to_string()) });
                }
            }
        }
        None
    }

    /// Open the file chooser for one file input (over the page, which is kept as it was).
    fn pick_open(&mut self, name: &str) {
        let acc = find_node(&self.tree, "file", name).and_then(|n| n.s("acc")).unwrap_or("any").to_string();
        eprintln!("engine: chooser for {} on {} (types {})", name, self.path, acc);
        self.pick_all = false;
        let page = self.tree.clone();
        self.picker = Some((name.to_string(), None, page, self.st.scroll));
        self.st.focus.clear();
        self.pick_show();
    }

    fn pick_close(&mut self) {
        if let Some((_, _, page, scroll)) = self.picker.take() {
            self.tree = page;
            self.tree_gen += 1;
            self.st.scroll = scroll;
        }
    }

    /// pick:dir:PATH, pick:up, pick:file:PATH, pick:refresh, pick:close
    fn pick_step(&mut self, step: &str, now_ms: u64) {
        let (name, dir) = match &self.picker {
            Some((n, d, _, _)) => (n.clone(), d.clone()),
            None => return,
        };
        if step == "close" {
            self.pick_close();
            return;
        }
        if step == "all" {
            self.pick_all = true;
            self.pick_show();
            return;
        }
        if step == "refresh" {
            self.pick_show();
            return;
        }
        if step == "up" {
            let up = dir.as_deref().and_then(|d| {
                let root = media_root();
                let parent = std::path::Path::new(d).parent().map(|p| p.to_string_lossy().to_string())?;
                if inside_media(&parent).is_some() && parent.trim_end_matches('/') != root.trim_end_matches('/') { Some(parent) } else { None }
            });
            if let Some(p) = self.picker.as_mut() {
                p.1 = up;
            }
            self.pick_show();
            return;
        }
        if let Some(d) = step.strip_prefix("dir:") {
            if let Some(real) = inside_media(d) {
                if let Some(p) = self.picker.as_mut() {
                    p.1 = Some(real);
                }
            }
            self.pick_show();
            return;
        }
        if let Some(f) = step.strip_prefix("file:") {
            let real = match inside_media(f) {
                Some(r) => r,
                None => {
                    self.st.toast = "That file is not on a USB stick.".to_string();
                    return;
                }
            };
            self.pick_close();
            if let Some(id) = name.strip_prefix("js:") {
                // a file input of the page's own scripts: they hear of it and send it themselves
                eprintln!("engine: chosen {} for the page's own file input", real);
                let id = id.to_string();
                self.js_file(&id, &real, now_ms);
                return;
            }
            // the input it was chosen for, under its name and its id (handlers refer to the id)
            let node = find_node(&self.tree, "file", &name).cloned();
            eprintln!("engine: chosen {} for {}{}", real, name, if node.is_none() { " (its input is not on this page any more)" } else { "" });
            if node.is_none() {
                self.st.toast = "That file input is not on this page any more.".to_string();
            }
            self.st.set_file(&name, &real);
            if let Some(n) = &node {
                if let Some(id) = n.s("id") {
                    self.st.set_file(id, &real);
                }
                if let Some(Value::Arr(list)) = n.get("send") {
                    let list = list.clone();
                    self.send_steps(&list, now_ms);
                } else if n.s("f").is_none() {
                    let fname = real.rsplit('/').next().unwrap_or("file").to_string();
                    eprintln!("engine: file chosen for {} on {}, but the page sends it in a way the engine does not read yet", name, self.path);
                    self.st.toast = format!("{} chosen. This page sends files in a way the engine cannot use yet.", fname);
                }
            }
        }
    }

    /// The chooser's screen: the sticks, or one folder of one (folders first, then files).
    fn pick_show(&mut self) {
        let dir = self.picker.as_ref().and_then(|p| p.1.clone());
        let mut items: Vec<Value> = Vec::new();
        let title;
        match &dir {
            None => {
                title = "USB".to_string();
                let vols = media_volumes();
                if vols.is_empty() {
                    items.push(json::obj(vec![("t", Value::Str("text".into())), ("x", Value::Str("No USB stick found. Insert one, then Refresh.".into())), ("s", Value::Str("muted".into()))]));
                    items.push(item("Refresh", "pick:refresh"));
                }
                for (label, path) in vols {
                    items.push(item(&format!("{}/", label), &format!("pick:dir:{}", path)));
                }
            }
            Some(d) => {
                let root_c = std::fs::canonicalize(media_root()).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| media_root());
                title = d.strip_prefix(root_c.trim_end_matches('/')).unwrap_or(d).trim_start_matches('/').to_string();
                items.push(item("Up", "pick:up"));
                let entries = list_folder(d);
                if entries.is_empty() {
                    items.push(json::obj(vec![("t", Value::Str("text".into())), ("x", Value::Str("This folder is empty.".into())), ("s", Value::Str("muted".into()))]));
                }
                let accept = if self.pick_all { None } else {
                    self.picker.as_ref().and_then(|p| find_node(&p.2, "file", &p.0)).and_then(|n| n.s("acc").or_else(|| n.s("accept")).map(|a| a.to_string()))
                };
                let mut hidden = 0;
                for (nm, is_dir, size) in entries {
                    let path = format!("{}/{}", d.trim_end_matches('/'), nm);
                    if !is_dir && !accepts(accept.as_deref(), &nm) {
                        hidden += 1;
                        continue; // the input does not take this kind of file (accept=".zip")
                    }
                    if is_dir {
                        items.push(item(&format!("{}/", nm), &format!("pick:dir:{}", path)));
                    } else {
                        let mut it = item(&nm, &format!("pick:file:{}", path));
                        if let Value::Obj(o) = &mut it {
                            o.push(("r".to_string(), Value::Str(human_size(size))));
                        }
                        items.push(it);
                    }
                }
                if hidden > 0 {
                    // the page's own accept list hides these; a person can still choose otherwise
                    items.push(json::obj(vec![("t", Value::Str("text".into())), ("x", Value::Str(format!("Showing {} files only; {} others hidden.", accept.clone().unwrap_or_default(), hidden))), ("s", Value::Str("muted".into()))]));
                    items.push(item("Show all files", "pick:all"));
                }
            }
        }
        items.push(item("Cancel", "pick:close"));
        let card = json::obj(vec![("t", Value::Str("card".into())), ("x", Value::Str(title)), ("c", Value::Arr(items))]);
        let theme = self.tree.get("theme").cloned().unwrap_or(Value::Null);
        let mut scr = vec![("t", Value::Str("screen".into())), ("x", Value::Str("Choose a file".into())), ("c", Value::Arr(vec![card]))];
        if !matches!(theme, Value::Null) {
            scr.push(("theme", theme));
        }
        self.tree = json::obj(scr);
        self.tree_gen += 1;
        self.st.scroll = 0;
    }

    /// A deliberate tap (the PC script) is never a stale one.
    pub fn settle_now(&mut self) {
        self.settle_until = 0;
    }

    /// Tab: the next field on the screen (the first when none is focused).
    fn focus_next(&mut self) {
        let mut names: Vec<String> = Vec::new();
        let mut stack: Vec<&Value> = vec![&self.tree];
        while let Some(n) = stack.pop() {
            if n.sd("t") == "field" {
                if let Some(nm) = n.s("n") {
                    names.push(nm.to_string());
                }
            }
            for c in n.arr("c").iter().rev() {
                stack.push(c);
            }
        }
        if names.is_empty() {
            return;
        }
        let at = names.iter().position(|n| *n == self.st.focus);
        let next = match at {
            Some(i) => names[(i + 1) % names.len()].clone(),
            None => names[0].clone(),
        };
        self.st.focus = next;
        self.st.shift = false;
    }

    pub fn tap(&mut self, x: i32, y: i32, now_ms: u64) {
        let mut found: Option<Action> = None;
        for h in self.hits.iter().rev() {
            if matches!(h.act, Action::ScrollX { .. } | Action::ScrollY { .. }) {
                continue; // a region that scrolls answers drags, not taps
            }
            if x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h {
                found = Some(h.act.clone());
                break;
            }
        }
        match found {
            Some(a) => self.act(a, now_ms),
            None => {
                if !self.st.focus.is_empty() && y < scr_h() - self.kb_h() {
                    self.st.focus.clear(); // tap outside the keyboard closes it
                }
            }
        }
    }

    /// Touch from the panel (or a script). Returns true when the screen must be redrawn.
    pub fn touch(&mut self, t: Touch, now_ms: u64) -> bool {
        // the key that opens the GAMES screen (HOM3OS's GAMES tile sends it; Ctrl+G)
        if matches!(&t, Touch::Key(k) if k == "games") {
            if self.games.is_none() {
                self.open_games(None, now_ms);
            }
            return true;
        }
        if matches!(&t, Touch::Key(k) if k == "hidden" || k == "shown") {
            // HOM3OS's own screen is over this one, or gone again: a game waits for its player
            if let (Some(g), Touch::Key(k)) = (self.games.as_mut(), &t) {
                if k == "hidden" {
                    g.wait_for_player();
                }
            }
            return true;
        }
        if self.games.is_some() {
            return self.games_touch(t, now_ms);
        }
        let redraw = self.touch_event(t, now_ms);
        // the page's scripts hear when the keyboard's field changed (a tap away, Esc)
        let changed = self.js_sync_focus(false, now_ms);
        redraw || changed
    }

    fn touch_event(&mut self, t: Touch, now_ms: u64) -> bool {
        // a frame of the page (an iframe's page) takes a touch that starts in it, and the keys
        // while it was touched last
        if let Some(changed) = self.sub_route(&t, now_ms) {
            return changed;
        }
        // a slider takes the finger that comes down on it (its value follows it, the page does
        // not scroll)
        if let Some(changed) = self.range_touch(&t, now_ms) {
            return changed;
        }
        // a page's canvas takes a touch that starts on it where the page has nothing of its own
        // over it (as a tap would find it: a field, a button, a dialog laid over the canvas is
        // the page's), and keeps it until the finger lifts; the engine's own game takes the
        // touches in its box. Keys go to the field that has the keyboard, else to the canvas's
        // page (its key handlers), else to the engine's own game.
        if self.picker.is_none() {
            // where the page's view is (its canvases' touches are told in its own pixels)
            let at = view::shown_geom().map(|(_, _, x0, y0)| (x0, y0, crate::layout::sc()));
            match &t {
                Touch::Down(x, y) => {
                    if let Some(id) = self.canvas_under(*x, *y) {
                        if let Some(g) = self.game_by_id(&id) {
                            g.page_view(at);
                            if g.touch("start", *x, *y, now_ms) {
                                self.game_touch = Some(id);
                                return true;
                            }
                        }
                    }
                }
                Touch::Move(x, y) => {
                    if let Some(id) = self.game_touch.clone() {
                        if let Some(g) = self.game_by_id(&id) {
                            g.page_view(at);
                            g.touch("move", *x, *y, now_ms);
                            return true;
                        }
                        self.game_touch = None;
                    }
                }
                Touch::Up(x, y) => {
                    if let Some(id) = self.game_touch.take() {
                        if let Some(g) = self.game_by_id(&id) {
                            g.page_view(at);
                            g.touch("end", *x, *y, now_ms);
                            return true;
                        }
                    }
                }
                Touch::Key(k) | Touch::KeyUp(k) => {
                    let down = matches!(t, Touch::Key(_));
                    let typing = !self.st.focus.is_empty();
                    if !typing {
                        let pg = self.game.as_ref().map(|g| g.page).unwrap_or(false) || self.extra.iter().any(|g| g.page);
                        let g = if pg {
                            match self.game.as_mut().filter(|g| g.page) {
                                Some(g) => Some(g),
                                None => self.extra.iter_mut().find(|g| g.page),
                            }
                        } else {
                            self.game.as_mut()
                        };
                        if let Some(g) = g {
                            g.key_at(k, down, now_ms);
                            return true;
                        }
                    } else if !down {
                        // a field types on the key going down; its letting go is nothing
                        return false;
                    }
                }
                _ => {}
            }
        }
        match t {
            // (told so only while a native game has the screen: gamemenu.rs)
            Touch::KeyUp(_) | Touch::Fingers(_) | Touch::Code(..) | Touch::Mouse(..) | Touch::Click(..) => false,
            Touch::Key(k) if matches!(k.as_str(), "up" | "down" | "left" | "right") => {
                // arrows: the page scrolls (a field keeps its text)
                if !self.st.focus.is_empty() || self.picker.is_some() {
                    return false;
                }
                let step = (view::dp_gap() * 6).max(60);
                match k.as_str() {
                    "up" => self.st.scroll -= step,
                    "down" => self.st.scroll += step,
                    _ => return false,
                }
                self.fling = 0.0;
                self.clamp_scroll();
                true
            }
            Touch::Wheel(n) => {
                if self.picker.is_some() || n == 0 {
                    return false;
                }
                let step = (view::dp_gap() * 6).max(60);
                // over a box that scrolls inside itself: it moves first, the page once it has
                // reached its end
                let (px0, py0) = self.last_xy;
                let mut inner: Option<(String, i32)> = None;
                for h in self.hits.iter().rev() {
                    if let Action::ScrollY { key, max } = &h.act {
                        if px0 >= h.x && px0 < h.x + h.w && py0 >= h.y && py0 < h.y + h.h {
                            inner = Some((key.clone(), *max));
                            break;
                        }
                    }
                }
                if let Some((key, max)) = inner {
                    let at = self.st.scroll_x.iter().find(|e| e.0 == key).map(|e| e.1).unwrap_or(0);
                    let off = (at - n * step).max(0).min(max);
                    if off != at {
                        match self.st.scroll_x.iter().position(|e| e.0 == key) {
                            Some(i) => self.st.scroll_x[i].1 = off,
                            None => self.st.scroll_x.push((key, off)),
                        }
                        return true;
                    }
                }
                self.st.scroll -= n * step;
                self.fling = 0.0;
                self.clamp_scroll();
                true
            }
            Touch::Button(b) => {
                if b == "right" {
                    self.act(Action::Back, now_ms);
                    return true;
                }
                false
            }
            Touch::Key(k) => {
                match k.as_str() {
                    "esc" => self.st.focus.clear(),
                    "tab" => self.focus_next(),
                    "paste" => {
                        // Ctrl+V: what was copied last is typed into the field that has the keyboard
                        if self.st.focus.is_empty() || self.clipboard.is_empty() {
                            return false;
                        }
                        let text = self.clipboard.clone();
                        for ch in text.chars().filter(|c| !c.is_control()).take(4096) {
                            self.key(&ch.to_string(), now_ms);
                        }
                    }
                    "copy" => {
                        // Ctrl+C: the whole text of the field that has the keyboard (never a secret one)
                        if self.st.focus.is_empty() {
                            return false;
                        }
                        let name = self.st.focus.clone();
                        let text = if name.starts_with("js:") {
                            self.js_field_text()
                        } else if find_node(&self.tree, "field", &name).map(|n| n.sd("s") == "secret").unwrap_or(false) {
                            None
                        } else {
                            self.st.field(&name).map(|t| t.to_string())
                        };
                        match text {
                            Some(t) if !t.is_empty() => {
                                self.clipboard = t;
                                self.st.toast = "Copied.".to_string();
                            }
                            _ => return false,
                        }
                    }
                    _ => {
                        if self.st.focus.is_empty() {
                            return false;
                        }
                        self.key(&k, now_ms);
                    }
                }
                true
            }
            Touch::Down(x, y) => {
                if now_ms < self.settle_until {
                    self.down = None; // aimed at the page before this one
                    return false;
                }
                self.down = Some((x, y, y, now_ms, self.st.scroll));
                self.dragging = false;
                self.sx_drag = false;
                self.down_sx = None;
                for h in self.hits.iter().rev() {
                    if let Action::ScrollX { key, max } = &h.act {
                        if x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h {
                            let at = self.st.scroll_x.iter().find(|e| e.0 == *key).map(|e| e.1).unwrap_or(0);
                            self.down_sx = Some((key.clone(), *max, at));
                            break;
                        }
                    }
                }
                self.sy_drag = false;
                self.down_sy = None;
                self.last_xy = (x, y);
                for h in self.hits.iter().rev() {
                    if let Action::ScrollY { key, max } = &h.act {
                        if x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h {
                            let at = self.st.scroll_x.iter().find(|e| e.0 == *key).map(|e| e.1).unwrap_or(0);
                            self.down_sy = Some((key.clone(), *max, at.max(0).min(*max)));
                            break;
                        }
                    }
                }
                self.last_move = Some((y, now_ms));
                self.vel = 0.0;
                self.fling = 0.0; // a touch stops the glide
                // a page whose scripts listen for pointers hears the finger come down on the
                // element under it (the one a tap there would reach)
                self.ptr_live = false;
                self.ptr_taken = false;
                if self.ptr_wanted && self.picker.is_none() && self.on_page(x, y) {
                    let id = self.js_target(x, y);
                    self.ptr_live = true;
                    self.ptr_taken = self.js_pointer("down", x, y, id.as_deref(), now_ms);
                    return self.ptr_taken;
                }
                false
            }
            Touch::Move(x, y) => {
                if self.ptr_live {
                    // the page's scripts follow the finger; once they take the gesture (a drag
                    // of their own) the engine neither scrolls nor taps for it
                    if self.ptr_taken {
                        self.js_pointer("move", x, y, None, now_ms);
                        self.last_xy = (x, y);
                        return true;
                    }
                    let far = match self.down {
                        Some((x0, y0, ..)) => (y - y0).abs() > TAP_SLOP || (x - x0).abs() > TAP_SLOP,
                        None => false,
                    };
                    if self.js_pointer("move", x, y, None, now_ms) {
                        self.ptr_taken = true;
                        self.dragging = false;
                        self.last_xy = (x, y);
                        return true;
                    }
                    if far {
                        // the engine scrolls with this finger: the page is told its pointer is gone
                        self.js_pointer("cancel", x, y, None, now_ms);
                        self.ptr_live = false;
                    }
                }
                if let Some((x0, y0, _ly, t0, s0)) = self.down {
                    if !self.dragging && ((y - y0).abs() > TAP_SLOP || (x - x0).abs() > TAP_SLOP) {
                        self.dragging = true;
                        // sideways over a strip that scrolls sideways: the strip moves, not the page
                        self.sx_drag = self.down_sx.is_some() && (x - x0).abs() > (y - y0).abs();
                        // up or down over a box that scrolls inside itself: the box moves, unless
                        // it is already at that end (then the page does)
                        self.sy_drag = false;
                        if !self.sx_drag {
                            if let Some((_, max, at)) = &self.down_sy {
                                let room = if y < y0 { *at < *max } else { *at > 0 };
                                self.sy_drag = room && (y - y0).abs() >= (x - x0).abs();
                            }
                        }
                    }
                    if self.dragging && self.sy_drag {
                        if let Some((key, max, at)) = self.down_sy.clone() {
                            let off = (at - (y - y0)).max(0).min(max);
                            match self.st.scroll_x.iter().position(|e| e.0 == key) {
                                Some(i) => self.st.scroll_x[i].1 = off,
                                None => self.st.scroll_x.push((key, off)),
                            }
                        }
                        self.last_xy = (x, y);
                        return true;
                    }
                    if self.dragging && self.sx_drag {
                        if let Some((key, max, at)) = self.down_sx.clone() {
                            let off = (at - (x - x0)).max(0).min(max);
                            match self.st.scroll_x.iter().position(|e| e.0 == key) {
                                Some(i) => self.st.scroll_x[i].1 = off,
                                None => self.st.scroll_x.push((key, off)),
                            }
                        }
                        return true;
                    }
                    if self.dragging {
                        if let Some((ly, lt)) = self.last_move {
                            let dt = now_ms.saturating_sub(lt);
                            if dt > 0 {
                                let inst = (y - ly) as f64 / dt as f64;
                                self.vel = 0.7 * inst + 0.3 * self.vel;
                            }
                        }
                        self.last_move = Some((y, now_ms));
                        self.st.scroll = s0 - (y - y0);
                        self.clamp_scroll();
                        self.down = Some((x0, y0, y, t0, s0));
                        return true;
                    }
                }
                false
            }
            Touch::Up(x, y) => {
                if self.ptr_live {
                    self.ptr_live = false;
                    let took = self.js_pointer("up", x, y, None, now_ms) || self.ptr_taken;
                    self.ptr_taken = false;
                    if took {
                        // the page's own drag ends here: no tap, no glide
                        self.down = None;
                        self.down_sx = None;
                        self.down_sy = None;
                        self.dragging = false;
                        self.sx_drag = false;
                        self.sy_drag = false;
                        self.last_xy = (x, y);
                        return true;
                    }
                }
                let d = self.down.take();
                self.down_sx = None;
                self.down_sy = None;
                self.last_xy = (x, y);
                if self.sx_drag || self.sy_drag {
                    // a drag over a box that scrolls: it neither taps nor glides the page
                    self.sx_drag = false;
                    self.sy_drag = false;
                    self.dragging = false;
                    return true;
                }
                if let Some((x0, y0, _ly, t0, s0)) = d {
                    if !self.dragging && (x - x0).abs() <= TAP_SLOP && (y - y0).abs() <= TAP_SLOP && now_ms.saturating_sub(t0) <= TAP_MS {
                        self.tap(x0, y0, now_ms);
                        return true;
                    }
                    // pulled down from the top of the page: reload it
                    if self.dragging && s0 == 0 && self.st.scroll == 0 && y - y0 >= PULL_REFRESH_PX && self.st.focus.is_empty() {
                        self.dragging = false;
                        self.vel = 0.0;
                        let p = self.path.clone();
                        self.navigate(&p, false, now_ms);
                        self.st.toast = "Refreshed.".to_string();
                        return true;
                    }
                }
                if self.dragging && self.vel.abs() > 0.3 {
                    self.fling = -self.vel; // keep gliding the way the finger went
                    self.fling_ms = now_ms;
                }
                self.dragging = false;
                false
            }
        }
    }

    /// A finger on a slider: down on one, it has the finger until it lifts; its value is where
    /// the finger is along it (the thumb's middle runs from half a thumb in at each end).
    fn range_touch(&mut self, t: &Touch, now_ms: u64) -> Option<bool> {
        if self.picker.is_some() {
            return None;
        }
        match t {
            Touch::Down(x, y) => {
                let h = self.hits.iter().rev().find(|h| !matches!(h.act, Action::ScrollX { .. } | Action::ScrollY { .. }) && *x >= h.x && *x < h.x + h.w && *y >= h.y && *y < h.y + h.h)?;
                let Action::Range { name, min, max, step } = h.act.clone() else { return None };
                if now_ms < self.settle_until {
                    return Some(false);
                }
                self.range = Some((name, (h.x, h.y, h.w, h.h), min, max, step));
                self.range_set(*x, "start", now_ms);
                Some(true)
            }
            Touch::Move(x, _) => {
                self.range.as_ref()?;
                self.range_set(*x, "move", now_ms);
                Some(true)
            }
            Touch::Up(x, _) => {
                self.range.as_ref()?;
                self.range_set(*x, "end", now_ms);
                self.range = None;
                Some(true)
            }
            _ => None,
        }
    }

    /// The slider under the finger set to where the finger is: the page's scripts hear input
    /// (and change as the finger lifts on a new value); a page without scripts keeps it as the
    /// field's value (its form sends it).
    fn range_set(&mut self, x: i32, phase: &str, now_ms: u64) {
        let Some((name, (rx, _, rw, rh), min, max, step)) = self.range.clone() else { return };
        let r = crate::layout::range_thumb_r(rh);
        let span = (rw - 2 * r).max(1);
        let frac = ((x - rx - r) as f64 / span as f64).clamp(0.0, 1.0);
        let v = crate::layout::range_snap(min, max, step, min + frac * (max - min));
        // as few decimals as its step and min are written with
        let dec = |n: f64| -> usize {
            let t = format!("{}", n);
            t.split_once('.').map(|(_, f)| f.len()).unwrap_or(0).min(10)
        };
        let p = 10f64.powi(dec(step).max(dec(min)) as i32);
        let text = format!("{}", (v * p).round() / p);
        if let Some(id) = name.strip_prefix("js:") {
            let id = id.to_string();
            self.js_range(&id, &text, phase, now_ms);
        } else {
            self.st.set_field(&name, text);
        }
    }

    #[cfg(quickjs)]
    fn js_range(&mut self, id: &str, value: &str, phase: &str, now_ms: u64) {
        if let Some(p) = self.page_js.as_mut() {
            p.range(id, value, phase);
        }
        self.js_pump(now_ms);
    }

    #[cfg(not(quickjs))]
    fn js_range(&mut self, _id: &str, _value: &str, _phase: &str, _now_ms: u64) {}

    /// The point is in the page's own part of the screen (not the engine's bands or keyboard).
    fn on_page(&self, x: i32, y: i32) -> bool {
        let top = scr_h() - self.view_h() - self.kb_h();
        let bottom = scr_h() - self.kb_h();
        x >= 0 && x < crate::gfx::scr_w() && y >= top && y < bottom
    }

    /// The element of the page's scripts a tap at this point would reach (its number).
    fn js_target(&self, x: i32, y: i32) -> Option<String> {
        for h in self.hits.iter().rev() {
            if matches!(h.act, Action::ScrollX { .. } | Action::ScrollY { .. }) {
                continue;
            }
            if x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h {
                return match &h.act {
                    Action::JsClick(id) => Some(id.clone()),
                    Action::Focus { name, .. } => name.strip_prefix("js:").map(|t| t.to_string()),
                    _ => None,
                };
            }
        }
        None
    }

    // ------------------------------------------------------------------ the GAMES screen

    /// The device's own packs: beside the app's data, unless the board or the environment says.
    fn games_folder(&mut self) -> String {
        if self.games_dir.is_none() {
            self.games_dir = Some(crate::gamemenu::games_dir());
        }
        self.games_dir.clone().unwrap_or_default()
    }

    /// Show the GAMES screen over the page; with an id, that pack's game at once.
    pub fn open_games(&mut self, id: Option<&str>, now_ms: u64) {
        let dir = self.games_folder();
        let mut g = crate::gamemenu::Games::new(&dir, &media_root());
        g.theme = view::theme_index(self.tree.s("theme"), self.st.theme);
        g.keyboard = self.st.hw_kb;
        g.tick(now_ms);
        self.games_dir = Some(g.folder());
        if let Some(id) = id {
            g.start_id(id);
            g.direct = g.playing();
        }
        // whatever the page was in the middle of is let go
        self.down = None;
        self.dragging = false;
        self.fling = 0.0;
        self.st.focus.clear();
        self.games = Some(Box::new(g));
    }

    fn games_touch(&mut self, t: Touch, now_ms: u64) -> bool {
        let Some(g) = self.games.as_mut() else { return false };
        let changed = g.touch(t, now_ms);
        self.games_end(now_ms) || changed
    }

    /// The GAMES screen was closed: the page comes back as it was. (In the app's place there is
    /// no page: the device loop ends.)
    fn games_end(&mut self, now_ms: u64) -> bool {
        if !self.games.as_ref().map(|g| g.closed && !g.alone).unwrap_or(false) {
            return false;
        }
        self.games = None;
        self.last_frame = None;
        self.pending_key = None;
        self.settle_until = now_ms + SETTLE_MS;
        self.hdmi_stale = true;
        true
    }

    /// The app's page that plays a pack in a browser (/arcade/play/<id>): when that pack is on
    /// this device the engine plays it itself.
    fn native_game(&mut self, path: &str) -> Option<String> {
        let id = path.split(['?', '#']).next()?.strip_prefix("/arcade/play/")?.trim_end_matches('/').to_string();
        let dir = self.games_folder();
        if !self.framed && crate::gamemenu::Games::has(&dir, &id) {
            Some(id)
        } else {
            None
        }
    }

    /// Something is moving (a finger on the glass or a glide): draw every frame.
    pub fn busy(&self) -> bool {
        if let Some(g) = &self.games {
            return g.busy();
        }
        self.down.is_some() || self.fling != 0.0 || self.subs.iter().any(|s| s.c.busy())
    }

    /// Milliseconds until a region or the page wants refreshing (0 = now).
    pub fn next_due_ms(&self, now_ms: u64) -> u64 {
        if let Some(g) = &self.games {
            return g.next_due_ms();
        }
        let mut next: u64 = 1000;
        if crate::images::waiting() {
            return 0; // pictures to fetch, a few at a time
        }
        if (self.game.is_some() || !self.extra.is_empty()) && self.picker.is_none() {
            next = 16; // a game runs at the panel's rate
        }
        if view::pages_pending() {
            next = next.min(16); // a page's new layout is coming: shown as soon as it is ready
        }
        if let Some((due, _)) = &self.live_due {
            next = next.min(due.saturating_sub(now_ms)); // a live field's fetch on time
        }
        for r in self.regions.iter() {
            if r.last_ms == 0 {
                return 0;
            }
            let wait = region_wait(r);
            let due = r.last_ms + wait;
            next = next.min(due.saturating_sub(now_ms));
        }
        if self.refresh_ms > 0 && self.st.focus.is_empty() {
            next = next.min((self.last_load_ms + self.refresh_ms).saturating_sub(now_ms));
        }
        // the page's frames: each one's own clock; one whose box is known starts at once
        for s in self.subs.iter() {
            if s.started {
                next = next.min(s.c.next_due_ms(now_ms));
            } else if s.size.0 >= SUB_MIN && s.size.1 >= SUB_MIN {
                next = 0;
            }
        }
        next
    }

    /// Advance a glide: scroll on, slow down, stop at the ends.
    fn glide(&mut self, now_ms: u64) -> bool {
        if self.fling == 0.0 {
            return false;
        }
        let dt = now_ms.saturating_sub(self.fling_ms).min(50);
        self.fling_ms = now_ms;
        if dt == 0 {
            return false;
        }
        let before = self.st.scroll;
        self.st.scroll += (self.fling * dt as f64) as i32;
        self.clamp_scroll();
        self.fling *= 0.996f64.powi(dt as i32);
        if self.fling.abs() < 0.05 || self.st.scroll == before {
            self.fling = 0.0;
        }
        self.st.scroll != before
    }

    /// The app's images the last render asked for: fetch a few, decode, redraw.
    fn load_images(&mut self) -> bool {
        let mut changed = false;
        for src in crate::images::wanted().into_iter().take(3) {
            if !http::safe_path(&src) {
                crate::images::fail(&src);
                continue;
            }
            match http::request(self.port, "GET", &src, None, "", &mut self.jar) {
                Ok(r) if (200..300).contains(&r.status) => crate::images::store(&src, &r.body),
                _ => crate::images::fail(&src),
            }
            changed = true;
        }
        changed
    }

    /// Timers: the page's own refresh (never while typing), then each region on its own schedule.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        // (the page under the GAMES screen waits as it is)
        if let Some(g) = self.games.as_mut() {
            let changed = g.tick(now_ms);
            return self.games_end(now_ms) || changed;
        }
        // the app's Portal opening or closing a web window; the window's fetches (a page in a
        // frame opens none)
        let webbed = if self.framed { false } else { self.web_watch(now_ms) | self.web_tick(now_ms) };
        if webbed && self.web.is_none() {
            return true;
        }
        // a page laid out on the layout thread meanwhile: the frame shows it
        let laid = view::pages_arrived() || webbed;
        let geom = self.js_geom(now_ms);
        let ev = self.js_game_events(now_ms);
        let page = self.tick_inner(now_ms);
        let js = self.js_tick(now_ms);
        let subs = self.subs_tick(now_ms);
        page || js || ev || geom || laid || subs
    }

    fn tick_inner(&mut self, now_ms: u64) -> bool {
        let mut game_drew = false;
        if self.picker.is_none() {
            if let Some(g) = self.game.as_mut() {
                let port = self.port;
                let jar = &mut self.jar;
                game_drew = g.tick(now_ms, &mut |u: &str| fetch_local(port, jar, u));
                if let Some(t) = g.toast.take() {
                    self.st.toast = t;
                    game_drew = true;
                }
                if g.reload {
                    g.reload = false;
                    self.game = None;
                    let here = self.path.clone();
                    self.navigate(&here, false, now_ms);
                    return true;
                }
            }
        }
        self.tick_page(now_ms) || game_drew
    }

    fn tick_page(&mut self, now_ms: u64) -> bool {
        // a live field whose typing has paused: its fetch now (HTMX keyup changed delay:N)
        if let Some((due, name)) = self.live_due.clone() {
            if now_ms >= due {
                self.live_due = None;
                if let Some(live) = find_node(&self.tree, "field", &name).and_then(|n| n.get("live")).cloned() {
                    self.fire_live(&name, &live, now_ms);
                    return true;
                }
            }
        }
        let glided = self.glide(now_ms);
        let imaged = self.load_images();
        if self.picker.is_some() {
            return glided || imaged; // the chooser covers the page: nothing refreshes under it
        }
        let due = self.refresh_ms > 0 && self.st.focus.is_empty() && now_ms.saturating_sub(self.last_load_ms) >= self.refresh_ms;
        if due || self.refresh_now {
            self.refresh_now = false;
            let scroll = self.st.scroll;
            let p = self.path.clone();
            self.last_load_ms = now_ms;
            if let Ok(r) = http::request(self.port, "GET", &p, None, "", &mut self.jar) {
                if (200..300).contains(&r.status) {
                    if let Ok(v) = json::parse(&r.body) {
                        if v.sd("t") == "screen" {
                            self.show(v, &p, now_ms, true);
                            self.st.scroll = scroll;
                            self.clamp_scroll();
                            return true;
                        }
                    }
                } else if (300..400).contains(&r.status) {
                    // the session ended (lock, restart): back through the door
                    self.navigate(&p, false, now_ms);
                    return true;
                }
            }
        }
        let mut changed = false;
        let mut fetched = 0usize;
        for i in 0..self.regions.len() {
            if fetched >= REGIONS_PER_TICK {
                break;
            }
            let wait = region_wait(&self.regions[i]);
            let due = self.regions[i].last_ms == 0 || now_ms.saturating_sub(self.regions[i].last_ms) >= wait;
            if !due {
                continue;
            }
            fetched += 1;
            self.regions[i].last_ms = now_ms.max(1);
            let go = self.regions[i].go.clone();
            match http::request(self.port, "GET", &go, None, "", &mut self.jar) {
                Ok(r) if (200..300).contains(&r.status) => {
                    let view = json::parse(&r.body).ok().filter(|v| v.sd("t") == "screen");
                    match view {
                        Some(v) => {
                            self.regions[i].view = Some(v);
                            self.regions[i].bad = false;
                            changed = true;
                        }
                        None => self.regions[i].bad = true, // not a native view: ask again later, not every 2 s
                    }
                }
                Ok(r) if (300..400).contains(&r.status) => {
                    let p = self.path.clone();
                    self.navigate(&p, false, now_ms);
                    return true;
                }
                _ => {}
            }
        }
        if changed {
            let scroll = self.st.scroll;
            self.compose();
            self.st.scroll = scroll;
        }
        changed || glided || imaged
    }
}

// ----------------------------------------------------------------------------- the page's frames

impl Client {
    fn sub_index(&self, id: &str) -> Option<usize> {
        self.subs.iter().position(|s| s.id == id)
    }

    /// Run f on frame i's client: at its box's size, with the view's page state its own, and
    /// with the app's session, storage and clipboard (a frame's page is the same app's: one
    /// browser, one set of cookies and storage). What its page says shows on the panel; a field
    /// of it that takes the keyboard brings up the panel's keyboard for it. A fault in its page
    /// closes that frame (logged) and the page around it carries on. None when there is no such
    /// frame or it faulted.
    fn with_sub<R>(&mut self, i: usize, f: impl FnOnce(&mut Client) -> R) -> Option<R> {
        if i >= self.subs.len() {
            return None;
        }
        let mut sub = self.subs.remove(i);
        let (w, h) = (sub.size.0.max(SUB_MIN), sub.size.1.max(SUB_MIN));
        let focus0 = sub.c.st.focus.clone();
        let ran = {
            let _swap = crate::gfx::SizeSwap::to(w, h);
            view::slot_swap(&mut sub.slot);
            std::mem::swap(&mut self.jar, &mut sub.c.jar);
            std::mem::swap(&mut self.page_store, &mut sub.c.page_store);
            std::mem::swap(&mut self.page_session, &mut sub.c.page_session);
            std::mem::swap(&mut self.clipboard, &mut sub.c.clipboard);
            sub.c.st.hw_kb = self.st.hw_kb;
            let c = &mut sub.c;
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(c)));
            std::mem::swap(&mut self.clipboard, &mut sub.c.clipboard);
            std::mem::swap(&mut self.page_session, &mut sub.c.page_session);
            std::mem::swap(&mut self.page_store, &mut sub.c.page_store);
            std::mem::swap(&mut self.jar, &mut sub.c.jar);
            view::slot_swap(&mut sub.slot);
            ran
        };
        let mine = format!("sub:{}", sub.id);
        let r = match ran {
            Ok(r) => r,
            Err(_) => {
                eprintln!("engine: frame on {}: its page {} hit a fault: the frame is closed, the page around it carries on", self.path, sub.src);
                if self.st.focus == mine {
                    self.st.focus.clear();
                }
                if self.sub_keys.as_deref() == Some(sub.id.as_str()) {
                    self.sub_keys = None;
                }
                if self.sub_touch.as_deref() == Some(sub.id.as_str()) {
                    self.sub_touch = None;
                }
                return None;
            }
        };
        // what the frame's page says shows on the panel (the frame has no messages of its own)
        if !sub.c.st.toast.is_empty() {
            self.st.toast = std::mem::take(&mut sub.c.st.toast);
        }
        // a field of the frame's page took the keyboard (a tap on it, its scripts' focus()), or
        // the one that had it let it go
        if !sub.c.st.focus.is_empty() && sub.c.st.focus != focus0 {
            self.st.focus = mine;
            self.st.kb_pin = sub.c.st.kb_pin;
            self.st.shift = false;
            self.sub_keys = Some(sub.id.clone());
            // a frame in the page's flow: the page scrolls its field above the keyboard (one in
            // a pinned box is lifted over it as it is drawn: sub_lift)
            if !sub.pinned && self.kb_h() > 0 {
                let name = sub.c.st.focus.clone();
                let field = sub.c.hits.iter().find(|h| matches!(&h.act, Action::Focus { name: n, .. } if *n == name)).map(|h| (h.y, h.h));
                if let (Some((_, ay, _, _)), Some((fy, fh))) = (sub.at, field) {
                    let bottom = ay + fy + fh;
                    let room = scr_h() - self.kb_h() - 16;
                    if bottom > room {
                        self.st.scroll += bottom - room;
                        self.clamp_scroll();
                    }
                }
            }
        } else if sub.c.st.focus.is_empty() && self.st.focus == mine {
            self.st.focus.clear();
        }
        self.subs.insert(i, sub);
        Some(r)
    }

    /// The page's frames as its scripts have them now (the page runtime tells them when they
    /// change): a new one gets a client of its own (its page fetched once the layout has given
    /// it a box), one whose address changed goes there, one that is gone ends. Only this
    /// device's own pages are shown in a frame, MAX_SUBS at most, and a page in a frame shows
    /// none of its own.
    #[cfg_attr(not(quickjs), allow(dead_code))]
    fn subs_set(&mut self, list: Vec<(String, String)>, now_ms: u64) {
        if self.framed {
            if !list.is_empty() {
                eprintln!("engine: frame page {}: a frame inside a frame is not shown", self.path);
            }
            return;
        }
        let gone: Vec<String> = self.subs.iter().filter(|s| !list.iter().any(|(id, _)| *id == s.id)).map(|s| s.id.clone()).collect();
        for id in gone {
            self.sub_end(&id);
        }
        for (id, src) in list {
            if !crate::layout::frame_id(&id) {
                continue;
            }
            let local = http::safe_path(&src);
            match self.sub_index(&id) {
                Some(i) if self.subs[i].src == src => {}
                Some(i) => {
                    if !local {
                        self.sub_say(&id, &format!("{} is not a page of this device: its box stays empty", src));
                        self.sub_end(&id);
                        continue;
                    }
                    self.subs[i].src = src.clone();
                    if self.subs[i].started {
                        eprintln!("engine: frame on {}: now {}", self.path, src);
                        self.with_sub(i, |c| c.navigate(&src, false, now_ms));
                        if let Some(j) = self.sub_index(&id) {
                            self.subs[j].dirty = true;
                        }
                    }
                }
                None => {
                    if !local {
                        if !src.is_empty() && src != "about:blank" {
                            self.sub_say(&id, &format!("{} is not a page of this device: its box stays empty", src));
                        }
                        continue;
                    }
                    if self.subs.len() >= MAX_SUBS {
                        self.sub_say(&id, &format!("{} not shown (a page shows {} frames at most)", src, MAX_SUBS));
                        continue;
                    }
                    self.subs.push(Sub::new(&id, &src, self.port));
                }
            }
        }
    }

    /// Why a frame of the page stays empty, said in the log once a page.
    #[cfg_attr(not(quickjs), allow(dead_code))]
    fn sub_say(&mut self, id: &str, why: &str) {
        let key = format!("{} {}", id, why);
        if self.sub_said.contains(&key) || self.sub_said.len() >= 32 {
            return;
        }
        self.sub_said.push(key);
        eprintln!("engine: frame on {}: {}", self.path, why);
    }

    /// A frame of the page ends (its iframe was taken out, or the page changed).
    fn sub_end(&mut self, id: &str) {
        if let Some(i) = self.sub_index(id) {
            let s = self.subs.remove(i);
            if s.started {
                eprintln!("engine: frame on {}: {} closed", self.path, s.src);
            }
        }
        if self.st.focus == format!("sub:{}", id) {
            self.st.focus.clear();
        }
        if self.sub_keys.as_deref() == Some(id) {
            self.sub_keys = None;
        }
        if self.sub_touch.as_deref() == Some(id) {
            self.sub_touch = None;
        }
    }

    /// Every frame ends (a new document).
    fn subs_clear(&mut self) {
        let ids: Vec<String> = self.subs.iter().map(|s| s.id.clone()).collect();
        for id in ids {
            self.sub_end(&id);
        }
        self.sub_said.clear();
    }

    /// The frames' clocks: a frame whose box's size is known has its page fetched; the others
    /// run (their scripts' timers, their canvases, their own refreshes). True when one changed.
    fn subs_tick(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        let ids: Vec<String> = self.subs.iter().map(|s| s.id.clone()).collect();
        for id in ids {
            let Some(i) = self.sub_index(&id) else { continue };
            if !self.subs[i].started {
                let (w, h) = self.subs[i].size;
                if w < SUB_MIN || h < SUB_MIN {
                    continue;
                }
                self.subs[i].started = true;
                let src = self.subs[i].src.clone();
                eprintln!("engine: frame on {}: {} shown in its box ({}x{})", self.path, src, w, h);
                self.with_sub(i, |c| c.navigate(&src, false, now_ms));
            } else if self.with_sub(i, |c| c.tick(now_ms)) != Some(true) {
                continue;
            }
            if let Some(j) = self.sub_index(&id) {
                self.subs[j].dirty = true;
                changed = true;
            }
        }
        changed
    }

    /// Each frame's picture, drawn at its box's size where it changed since (before the page
    /// around it is drawn: the view then shows each in its box).
    fn subs_draw(&mut self) {
        let ids: Vec<String> = self
            .subs
            .iter()
            .filter(|s| s.started && (s.dirty || s.pic.is_none()) && s.size.0 >= SUB_MIN && s.size.1 >= SUB_MIN)
            .map(|s| s.id.clone())
            .collect();
        for id in ids {
            let Some(i) = self.sub_index(&id) else { continue };
            let (w, h) = self.subs[i].size;
            if let Some(cv) = self.with_sub(i, |c| c.render()) {
                if let Some(j) = self.sub_index(&id) {
                    self.subs[j].pic = Some((cv, w, h));
                    self.subs[j].dirty = false;
                }
            }
        }
    }

    /// How much higher what is pinned is drawn: the keyboard is up for a field of a frame in a
    /// pinned box (the First Mate panel's PIN) and would cover it; 0 otherwise.
    fn sub_lift(&self) -> i32 {
        let Some(id) = self.st.focus.strip_prefix("sub:") else { return 0 };
        if self.kb_h() == 0 {
            return 0;
        }
        let Some(s) = self.subs.iter().find(|s| s.id == id && s.pinned) else { return 0 };
        let Some((_, ay, _, _)) = s.at else { return 0 };
        let name = &s.c.st.focus;
        let Some(h) = s.c.hits.iter().find(|h| matches!(&h.act, Action::Focus { name: n, .. } if n == name)) else { return self.st.lift };
        // where the frame is when nothing is lifted, and its field's bottom there
        let base = ay + self.st.lift;
        let bottom = base + h.y + h.h;
        (bottom + crate::gfx::dp(16) - (scr_h() - self.kb_h())).max(0).min(base.max(0))
    }

    /// The frames' pictures, lent to the view for the frame about to be drawn.
    fn subs_lend(&mut self) {
        let pics: Vec<view::SubPic> = self.subs.iter_mut().map(|s| view::SubPic { id: s.id.clone(), pic: s.pic.take(), at: None, pinned: false }).collect();
        view::lend_subs(pics);
    }

    /// The pictures back, each frame with the box the frame drew it in: a box of a new size has
    /// its page laid out and drawn at that size next.
    fn subs_back(&mut self) {
        for p in view::take_subs() {
            let Some(s) = self.subs.iter_mut().find(|s| s.id == p.id) else { continue };
            s.pic = p.pic;
            s.at = p.at;
            s.pinned = p.pinned;
            if let Some((_, _, w, h)) = p.at {
                if w >= SUB_MIN && h >= SUB_MIN && (w, h) != s.size {
                    s.size = (w, h);
                    s.dirty = true;
                }
            }
        }
    }

    /// The frame whose box is the topmost target at this place (what the page lays over a frame
    /// is found first, as a tap would find it).
    fn sub_under(&self, x: i32, y: i32) -> Option<String> {
        let top = self.hits.iter().rev().find(|h| !matches!(h.act, Action::ScrollX { .. } | Action::ScrollY { .. }) && x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h)?;
        if !matches!(top.act, Action::Game) {
            return None;
        }
        let id = top.tag.strip_prefix("game:")?;
        self.subs.iter().find(|s| s.id == id && s.started && s.at.is_some()).map(|s| s.id.clone())
    }

    /// The place is on the engine's keyboard (its keys type into whatever field has it).
    fn on_keys(&self, x: i32, y: i32) -> bool {
        self.hits.iter().rev().find(|h| x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h).map(|h| matches!(h.act, Action::Key(_))).unwrap_or(false)
    }

    /// The frame that had the keys gives them up: its field, if one had the keyboard, loses it
    /// (its page's scripts hear the blur).
    fn sub_blur(&mut self, now_ms: u64) {
        let Some(id) = self.sub_keys.take() else { return };
        if self.st.focus == format!("sub:{}", id) {
            self.st.focus.clear();
        }
        let Some(i) = self.sub_index(&id) else { return };
        if self.subs[i].c.st.focus.is_empty() {
            return;
        }
        self.with_sub(i, |c| {
            c.st.focus.clear();
            c.js_sync_focus(false, now_ms);
        });
        if let Some(j) = self.sub_index(&id) {
            self.subs[j].dirty = true;
        }
    }

    /// A touch or a key for a frame of the page: a touch that starts in a frame is its page's
    /// until the finger lifts, told in the frame's own place (its box's top left is its 0, 0);
    /// a keyboard's keys go to the frame touched last (or whose field has the keyboard) until a
    /// touch lands on the page around it. None: the page's own.
    fn sub_route(&mut self, t: &Touch, now_ms: u64) -> Option<bool> {
        if self.subs.is_empty() || self.picker.is_some() {
            return None;
        }
        let id = match t {
            Touch::Down(x, y) => match self.sub_under(*x, *y) {
                Some(id) => {
                    self.last_xy = (*x, *y);
                    if self.sub_keys.as_deref() != Some(id.as_str()) {
                        self.sub_blur(now_ms);
                    }
                    // the panel's own field gives the keyboard up to the frame
                    if !self.st.focus.is_empty() && !self.st.focus.starts_with("sub:") {
                        self.st.focus.clear();
                    }
                    self.sub_touch = Some(id.clone());
                    self.sub_keys = Some(id.clone());
                    id
                }
                None => {
                    // a touch on the page around the frames (not on the keyboard): the frame that
                    // had the keys gives them up
                    if !self.on_keys(*x, *y) {
                        self.sub_blur(now_ms);
                    }
                    return None;
                }
            },
            Touch::Move(x, y) | Touch::Up(x, y) => {
                let id = self.sub_touch.clone()?;
                self.last_xy = (*x, *y);
                if matches!(t, Touch::Up(..)) {
                    self.sub_touch = None;
                }
                id
            }
            Touch::Key(_) | Touch::KeyUp(_) => self.sub_keys.clone().or_else(|| self.st.focus.strip_prefix("sub:").map(|s| s.to_string()))?,
            Touch::Wheel(_) => {
                let (x, y) = self.last_xy;
                self.sub_under(x, y)?
            }
            Touch::Fingers(_) | Touch::Code(..) | Touch::Mouse(..) | Touch::Click(..) => return None,
            Touch::Button(_) => return None,
        };
        let i = self.sub_index(&id)?;
        let (ax, ay) = self.subs[i].at.map(|a| (a.0, a.1)).unwrap_or((0, 0));
        let inner = match t {
            Touch::Down(x, y) => Touch::Down(x - ax, y - ay),
            Touch::Move(x, y) => Touch::Move(x - ax, y - ay),
            Touch::Up(x, y) => Touch::Up(x - ax, y - ay),
            other => other.clone(),
        };
        let changed = self.with_sub(i, |c| c.touch(inner, now_ms)).unwrap_or(false);
        if changed {
            if let Some(j) = self.sub_index(&id) {
                self.subs[j].dirty = true;
            }
        }
        Some(changed)
    }

    /// For the PC's checks: the frames' pages as they are now (each one's screen, as JSON), and
    /// how many are shown.
    pub fn sub_trees(&self) -> String {
        self.subs.iter().map(|s| s.c.tree.to_json()).collect::<Vec<_>>().join("\n")
    }

    /// For the PC's checks: the tags of the targets of the Nth frame's page.
    pub fn sub_tags(&self, n: usize) -> Vec<String> {
        self.subs.iter().filter(|s| s.started && s.pic.is_some()).nth(n).map(|s| s.c.hits.iter().map(|h| format!("{} {:?}", h.tag, h.act)).collect()).unwrap_or_default()
    }

    /// For the PC's checks: the box on the screen of the Nth frame shown.
    pub fn sub_box(&self, n: usize) -> Option<(i32, i32, i32, i32)> {
        self.subs.iter().filter(|s| s.started && s.pic.is_some()).nth(n).and_then(|s| s.at)
    }

    pub fn subs_shown(&self) -> usize {
        self.subs.iter().filter(|s| s.started && s.pic.is_some()).count()
    }

    /// For the PC's checks: where on the screen the target with this tag in a frame's page is
    /// (its middle), as a finger would find it.
    pub fn sub_hit(&self, n: usize, tag: &str) -> Option<(i32, i32)> {
        let s = self.subs.iter().filter(|s| s.started && s.pic.is_some()).nth(n)?;
        let (ax, ay, _, _) = s.at?;
        let h = s.c.hits.iter().rev().find(|h| h.tag == tag)?;
        Some((ax + h.x + h.w / 2, ay + h.y + h.h / 2))
    }
}

// ------------------------------------------------------------------------------ the web window

/// The address as the window's bar shows it: (host, the rest).
fn bar_parts(u: &crate::url::Url) -> (String, String) {
    let rest = u.target();
    (u.host_port(), if rest == "/" { String::new() } else { rest })
}

impl Client {
    /// The facts the bar draws (view.rs): where, how safely, and what the buttons can do.
    fn web_bar(&self) -> Value {
        let Some(w) = self.web.as_ref() else { return Value::Null };
        let shown = w.loading.clone().or_else(|| w.url.clone());
        let (host, rest) = shown.as_ref().map(bar_parts).unwrap_or_default();
        let lock = match (&shown, &w.tls) {
            (Some(u), Some(_)) if u.https() && w.loading.is_none() => "tls",
            (Some(u), _) if u.https() => "https",
            (Some(_), _) => "plain",
            _ => "",
        };
        json::obj(vec![
            ("host", Value::Str(host)),
            ("rest", Value::Str(rest)),
            ("lock", Value::Str(lock.to_string())),
            ("back", Value::Bool(!w.back.is_empty())),
            ("fwd", Value::Bool(!w.fwd.is_empty())),
            ("loading", Value::Bool(w.loading.is_some())),
        ])
    }

    /// The bar's facts into the screen shown (after a fetch starts or ends).
    fn web_bar_set(&mut self) {
        let bar = self.web_bar();
        if let Value::Obj(o) = &mut self.page {
            o.retain(|(k, _)| k != "web");
            o.push(("web".to_string(), bar));
        }
        self.compose();
    }

    fn web_show(&mut self, mut tree: Value, at: &str, now_ms: u64, keep: bool) {
        if let Value::Obj(o) = &mut tree {
            o.retain(|(k, _)| k != "web");
            o.push(("web".to_string(), Value::Null));
        }
        self.show(tree, at, now_ms, keep);
        self.web_bar_set();
    }

    /// Whether the page's own scripts are running (the checks: never in the web window).
    pub fn js_running(&self) -> bool {
        #[cfg(quickjs)]
        {
            self.page_js.is_some()
        }
        #[cfg(not(quickjs))]
        {
            false
        }
    }

    /// The app's session: this client's own, or, in the web window, the app client's under it
    /// (the window's own requests to the app borrow it; nothing the window shows has it).
    pub fn app_jar(&mut self) -> &mut Jar {
        match self.under.as_mut() {
            Some(u) => &mut u.jar,
            None => &mut self.jar,
        }
    }

    /// The web window opens over the app (the Portal's web mode). This client becomes the
    /// window; the app's client waits under it, as it was, until the window closes.
    pub fn open_web(&mut self, url: &str, downloads: &str, token: &str, now_ms: u64) {
        if self.web.is_some() {
            if let Ok(u) = crate::url::Url::parse(url) {
                self.web_go(u, "GET", None, true, now_ms);
            }
            return;
        }
        let mut w = Client::new(self.port);
        // the app's session stays with the app's client, under the window: the window's own
        // requests to the app (its control line, /ui/web; the screensaver's sky) borrow it
        // from there (app_jar), and nothing the window shows can reach it
        w.row_copy = self.row_copy;
        w.blit = self.blit;
        w.settle_pages = self.settle_pages;
        w.st.hw_kb = self.st.hw_kb;
        w.st.theme = self.st.theme;
        w.st.geom = false;
        w.wall_tried = true;
        w.web_poll = self.web_poll;
        w.web = Some(Box::new(crate::browse::Session::new(downloads, token)));
        let app = std::mem::replace(self, w);
        self.under = Some(Box::new(app));
        match crate::url::Url::parse(url) {
            Ok(u) => {
                eprintln!("engine: web window opened ({})", crate::browse::site_code(&u.host));
                self.web_go(u, "GET", None, false, now_ms);
            }
            Err(e) => {
                eprintln!("engine: web window opened on an address it cannot open");
                let t = crate::browse::notice("Not opened", &[e], &[("Close", "hom3web:close")]);
                self.web_show(t, "hom3web:error", now_ms, false);
            }
        }
    }

    /// The window closes: what it held goes with it (cookies, connections, pages, fetched
    /// files); the app is shown as it was; the opener (the app's Portal) hears.
    pub fn close_web(&mut self, now_ms: u64) {
        let Some(app) = self.under.take() else { return };
        let token = self.web.as_ref().map(|w| w.token.clone()).unwrap_or_default();
        let hw = self.st.hw_kb;
        let poll = self.web_poll;
        let window = std::mem::replace(self, *app);
        drop(window);
        // the pictures of the pages the window showed go with it; the app's own page is
        // laid out again
        view::forget_pages();
        self.st.hw_kb = hw;
        self.web_poll = poll;
        self.last_frame = None;
        self.spare = None;
        self.hdmi_stale = true;
        self.settle_until = now_ms + SETTLE_MS;
        if !token.is_empty() {
            let body = json::obj(vec![("data", json::obj(vec![("closed", Value::Str(token))]))]);
            let _ = http::request(self.port, "POST", "/ui/web", Some(body.to_json().as_bytes()), "application/json", &mut self.jar);
        }
        eprintln!("engine: web window closed (everything it held is gone)");
    }

    /// The app's Portal asks for a window (or to close one): looked for once a second while
    /// its page or a window is shown.
    fn web_watch(&mut self, now_ms: u64) -> bool {
        let portal = self.path == "/portal" || self.path.starts_with("/portal?") || self.path.starts_with("/portal/");
        if !(portal || self.web.is_some()) || now_ms < self.web_poll {
            return false;
        }
        self.web_poll = now_ms + 1000;
        let port = self.port;
        let r = match http::request(port, "GET", "/ui/web", None, "", self.app_jar()) {
            Ok(r) if (200..300).contains(&r.status) => r,
            _ => return false,
        };
        let v = match json::parse(&r.body) {
            Ok(v) => v,
            Err(_) => return false,
        };
        let Some(node) = find_kind(&v, "web").cloned() else { return false };
        if let Some(tok) = node.s("close") {
            if self.web.as_ref().map(|w| w.token == tok).unwrap_or(false) {
                self.close_web(now_ms);
                return true;
            }
        }
        if let Some(open) = node.get("open") {
            let (url, dl, tok) = (open.sd("url").to_string(), open.sd("downloads").to_string(), open.sd("token").to_string());
            if !url.is_empty() {
                if self.web.is_some() {
                    // one window at a time: the earlier one closes first
                    self.close_web(now_ms);
                }
                self.open_web(&url, &dl, &tok, now_ms);
                return true;
            }
        }
        false
    }

    /// Go somewhere in the window (the page shown goes behind, for Back, when push).
    fn web_go(&mut self, u: crate::url::Url, method: &str, body: Option<(Vec<u8>, String)>, push: bool, now_ms: u64) {
        let referer = self.web.as_ref().and_then(|w| w.url.clone());
        self.web_start(crate::browse::Want::Nav { method: method.to_string(), url: u, body, referer, secret: false, ok_http: false }, push, now_ms);
    }

    /// A page fetch started in the window (the page shown now kept for Back when `push`).
    fn web_start(&mut self, want: crate::browse::Want, push: bool, now_ms: u64) {
        let page = self.page.clone();
        let scroll = self.st.scroll;
        let Some(w) = self.web.as_mut() else { return };
        if push {
            if let Some(cur) = w.shown(&page, scroll) {
                w.back.push(cur);
                if w.back.len() > 60 {
                    w.back.remove(0);
                }
                w.fwd.clear();
            }
        }
        w.insecure = None;
        w.start(want);
        w.refresh = None;
        self.st.toast.clear();
        self.st.focus.clear();
        self.last_load_ms = now_ms;
        self.web_bar_set();
    }

    /// Back or forward to a page shown before: as it was (its parts are still here).
    fn web_step(&mut self, back: bool, now_ms: u64) {
        let page = self.page.clone();
        let scroll = self.st.scroll;
        let Some(w) = self.web.as_mut() else { return };
        let entry = if back { w.back.pop() } else { w.fwd.pop() };
        let Some(to) = entry else { return };
        if let Some(cur) = w.shown(&page, scroll) {
            if back {
                w.fwd.push(cur);
            } else {
                w.back.push(cur);
            }
        }
        w.stop();
        w.restore(&to);
        self.web_show(to.tree.clone(), &to.url.href(), now_ms, false);
        self.st.scroll = to.scroll;
        self.clamp_scroll();
    }

    /// An action in the window. None when done here; else the action the client does as for
    /// any page (fields, dropdowns, keys).
    fn web_act(&mut self, a: Action, now_ms: u64) -> Option<Action> {
        match a {
            Action::Go(p) => {
                match p.as_str() {
                    "hom3web:close" => self.close_web(now_ms),
                    "hom3web:back" => self.web_step(true, now_ms),
                    "hom3web:forward" => self.web_step(false, now_ms),
                    "hom3web:stop" => {
                        if let Some(w) = self.web.as_mut() {
                            w.stop();
                        }
                        self.web_bar_set();
                    }
                    "hom3web:reload" => {
                        let cur = self.web.as_ref().and_then(|w| w.url.clone());
                        if let Some(u) = cur {
                            self.web_go(u, "GET", None, false, now_ms);
                        }
                    }
                    "hom3web:save" => {
                        let ask = self.web.as_mut().and_then(|w| w.ask.take());
                        if let Some((u, name, _, _)) = ask {
                            let referer = self.web.as_ref().and_then(|w| w.url.clone());
                            if let Some(w) = self.web.as_mut() {
                                w.start(crate::browse::Want::Save { url: u, name: name.clone(), referer });
                            }
                            let t = crate::browse::notice("Saving", &[format!("Saving {}...", name)], &[("Stop", "hom3web:stop"), ("Back", "hom3web:back")]);
                            self.web_show(t, "hom3web:saving", now_ms, false);
                        }
                    }
                    "hom3web:http" => {
                        // the person's yes to plain http: the site opens so in this window (a
                        // password form's yes is for that one sending)
                        let want = self.web.as_mut().and_then(|w| w.insecure.take());
                        if let Some(crate::browse::Want::Nav { method, url, body, referer, secret, .. }) = want {
                            if !secret {
                                if let Some(w) = self.web.as_ref() {
                                    w.allow_http(&url.site());
                                }
                            }
                            eprintln!("engine: web: {} opened over plain http (the person said yes)", crate::browse::site_code(&url.host));
                            self.web_start(crate::browse::Want::Nav { method, url, body, referer, secret, ok_http: true }, false, now_ms);
                        }
                    }
                    "hom3web:nosave" => {
                        if let Some(w) = self.web.as_mut() {
                            w.ask = None;
                        }
                        self.web_step(true, now_ms);
                    }
                    other if other.starts_with("http://") || other.starts_with("https://") => match crate::url::Url::parse(other) {
                        Ok(u) => {
                            // the same page with another fragment: no fetch
                            let same = self.web.as_ref().and_then(|w| w.url.as_ref()).map(|c| c.page() == u.page() && u.frag.is_some()).unwrap_or(false);
                            if !same {
                                self.web_go(u, "GET", None, true, now_ms);
                            }
                        }
                        Err(e) => self.st.toast = e,
                    },
                    _ => self.st.toast = "That link is not opened here.".to_string(),
                }
                None
            }
            Action::Back => {
                if self.web.as_ref().map(|w| w.back.is_empty()).unwrap_or(true) {
                    self.close_web(now_ms);
                } else {
                    self.web_step(true, now_ms);
                }
                None
            }
            Action::Submit { form, bn, bv } => {
                let want = self.web.as_ref().and_then(|w| w.submit(&form, &self.st, &bn, &bv));
                match want {
                    Some(want @ crate::browse::Want::Nav { .. }) => self.web_start(want, true, now_ms),
                    _ => self.st.toast = "That form cannot be sent.".to_string(),
                }
                None
            }
            Action::Toggle { name, .. } => {
                let group = self.web.as_ref().map(|w| w.radio_group(&name)).unwrap_or_default();
                if group.is_empty() {
                    return Some(Action::Toggle { name, post: None, d: None, send: None });
                }
                // a radio button: on, and the others of its group off
                for k in group.iter() {
                    self.st.set_toggle(k, false);
                }
                self.st.set_toggle(&name, true);
                None
            }
            Action::Focus { name, secret, num } => {
                if name == crate::browse::ADDRESS {
                    // typing starts afresh (the keyboard has no selection to type over)
                    self.st.set_field(&name, String::new());
                }
                Some(Action::Focus { name, secret, num })
            }
            Action::Select { name, opts, .. } => Some(Action::Select { name, opts, post: None, d: None }),
            Action::Key(k) => Some(Action::Key(k)),
            Action::ScrollX { .. } | Action::ScrollY { .. } | Action::PageRun(_) | Action::Range { .. } => Some(a),
            // nothing else comes from a web page; nothing reaches the app from one
            _ => None,
        }
    }

    /// What the window's fetch has to say: the page, its images, a file, a failure.
    fn web_tick(&mut self, now_ms: u64) -> bool {
        let Some(w) = self.web.as_mut() else { return false };
        let msgs = w.poll();
        let mut changed = false;
        // pictures that came in: the page is laid out again once, after the messages
        let mut pictures: Option<usize> = None;
        for m in msgs {
            changed = true;
            match m {
                crate::browse::Msg::Page(b) => {
                    let sid;
                    {
                        let Some(w) = self.web.as_mut() else { return true };
                        w.url = Some(b.url.clone());
                        w.title = b.title.clone();
                        w.tls = b.tls.clone();
                        w.forms = b.forms.clone();
                        w.controls = b.controls.clone();
                        w.images = 0;
                        w.status = b.status;
                        w.ask = None;
                        w.refresh = b.refresh.as_ref().filter(|(secs, _)| *secs <= 10).map(|(secs, u)| (now_ms + *secs as u64 * 1000, u.clone()));
                        sid = w.sid;
                    }
                    // the log names a site by its code for this boot (browse::site_code); the
                    // certificate by its issuer only
                    let how = match &b.tls {
                        Some(t) => format!("{} {} {}, certificate by {}", t.version, t.suite, t.group, t.issuer),
                        None => "plain http".to_string(),
                    };
                    eprintln!("engine: web: {} ({}; HTTP {}; {} kB of page)", crate::browse::site_code(&b.url.host), how, b.status, b.html.len().div_ceil(1024));
                    // a new page: the pictures decoded for the last one go
                    crate::layout::web_pictures_forget(sid);
                    let tree = crate::browse::screen(&b, sid, 0);
                    self.web_show(tree, &b.url.href(), now_ms, false);
                }
                crate::browse::Msg::Images(n) => {
                    if let Some(w) = self.web.as_mut() {
                        w.images = n;
                    }
                    pictures = Some(n);
                }
                crate::browse::Msg::File(u, name, size, mime) => {
                    let size_s = size.map(|n| if n >= 1 << 20 { format!("{:.1} MB", n as f64 / 1048576.0) } else { format!("{} kB", n.div_ceil(1024)) }).unwrap_or_else(|| "size not given".to_string());
                    let lines = vec![
                        format!("Save {}?", name),
                        format!("{}, {}", if mime.is_empty() { "a file".to_string() } else { mime.clone() }, size_s),
                        format!("From {}", u.host),
                        "It goes to the Portal's downloads folder.".to_string(),
                    ];
                    let page = self.page.clone();
                    let scroll = self.st.scroll;
                    if let Some(w) = self.web.as_mut() {
                        if let Some(cur) = w.shown(&page, scroll) {
                            w.back.push(cur);
                            w.fwd.clear();
                        }
                        w.ask = Some((u.clone(), name, size, mime));
                        w.loading = None;
                    }
                    let t = crate::browse::notice("Save this file?", &lines, &[("Save", "hom3web:save"), ("Don't save", "hom3web:nosave")]);
                    self.web_show(t, &u.href(), now_ms, false);
                }
                crate::browse::Msg::Saved(path, n) => {
                    eprintln!("engine: web: a file saved ({} bytes)", n);
                    let name = path.rsplit('/').next().unwrap_or("").to_string();
                    let t = crate::browse::notice("Saved", &[format!("{} saved", name), format!("{} bytes, in the Portal's downloads folder", n)], &[("Back to the page", "hom3web:back")]);
                    if let Some(w) = self.web.as_mut() {
                        w.loading = None;
                    }
                    self.web_show(t, "hom3web:saved", now_ms, false);
                }
                crate::browse::Msg::Insecure(want, why) => {
                    let crate::browse::Want::Nav { url, secret, .. } = want.as_ref() else { continue };
                    let (url, secret) = (url.clone(), *secret);
                    eprintln!("engine: web: {} has no secure version: asked", crate::browse::site_code(&url.host));
                    if let Some(w) = self.web.as_mut() {
                        w.loading = None;
                        w.url = Some(url.clone());
                        w.tls = None;
                        w.insecure = Some(*want);
                    }
                    let t = if secret {
                        crate::browse::notice(
                            "A password over plain http",
                            &[format!("This form sends a password to {} without encryption.", url.host), "Anyone on the way could read it, and change what comes back.".to_string(), why.replace(&url.host, "The site")],
                            &[("Send it anyway", "hom3web:http"), ("Don't send", "hom3web:back")],
                        )
                    } else {
                        crate::browse::notice(
                            "No secure version",
                            &[format!("{} did not open over https, the encrypted way.", url.host), format!("Over https: {}", why), "Over plain http, what you see and send there can be read and changed on the way. The window asks once for each site, until it closes.".to_string()],
                            &[("Open over plain http", "hom3web:http"), ("Back", "hom3web:back")],
                        )
                    };
                    self.web_show(t, &url.href(), now_ms, false);
                }
                crate::browse::Msg::Failed(e, u) => {
                    eprintln!("engine: web: {} not opened: {}", crate::browse::site_code(&u.host), e.replace(&u.host, &crate::browse::site_code(&u.host)));
                    if let Some(w) = self.web.as_mut() {
                        w.loading = None;
                        w.url = Some(u.clone());
                        w.tls = None;
                    }
                    let t = crate::browse::notice("Not opened", &[format!("{} could not be opened.", u.host), e], &[("Try again", "hom3web:reload"), ("Back", "hom3web:back")]);
                    self.web_show(t, &u.href(), now_ms, false);
                }
                crate::browse::Msg::Note(t) => self.st.toast = t,
                crate::browse::Msg::Done => {
                    if let Some(w) = self.web.as_mut() {
                        w.loading = None;
                        w.rx = None;
                    }
                    self.web_bar_set();
                }
            }
        }
        if let Some(n) = pictures {
            set_page_gen(&mut self.page, n as i64);
            self.compose();
        }
        // a page that sends itself on (meta refresh) when its time comes
        let due = self.web.as_ref().and_then(|w| w.refresh.clone()).filter(|(at, _)| now_ms >= *at && self.web.as_ref().map(|w| w.loading.is_none()).unwrap_or(false));
        if let Some((_, u)) = due {
            if let Some(w) = self.web.as_mut() {
                w.refresh = None;
            }
            self.web_go(u, "GET", None, false, now_ms);
            changed = true;
        }
        changed
    }

    /// The window's cookies, for the PC checks.
    pub fn web_cookies(&self) -> usize {
        self.web.as_ref().map(|w| w.cookies()).unwrap_or(0)
    }
}

/// The page node's image generation (laid out again when its images arrive).
fn set_page_gen(v: &mut Value, n: i64) {
    if let Value::Obj(o) = v {
        if o.iter().any(|(k, val)| k == "t" && matches!(val, Value::Str(t) if t == "page")) {
            o.retain(|(k, _)| k != "gen");
            o.push(("gen".to_string(), Value::Int(n)));
            return;
        }
        for (_, val) in o.iter_mut() {
            set_page_gen(val, n);
        }
    } else if let Value::Arr(a) = v {
        for val in a.iter_mut() {
            set_page_gen(val, n);
        }
    }
}
