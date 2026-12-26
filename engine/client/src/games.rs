//! The game frame: a game's own surface painted from drawing commands and scaled into its box
//! on the page, a status line for its live texts, an on-screen pad for key games held while
//! pressed, its touches and keys, its saves. A page's 2D canvas is shown through it: what the
//! page's scripts draw is recorded by the page runtime and painted here.

use crate::gfx::{dp, Canvas, SizeSwap};
use crate::json::{self, Value};
use crate::text::{self, Style};

/// Device pixels per CSS pixel for games (the panel has about twice a desktop's density).
const CSS: i32 = 2;
/// Lines of a game's console shown on the engine's console, at most.
#[allow(dead_code)]
const MAX_LOG_LINES: usize = 40;

/// Why game pages cannot run here, or None when they can.
pub fn unavailable() -> Option<&'static str> {
    Some("Native games are not built yet.")
}

/// The part of the game box the game's canvas is drawn in, the status line and the pad.
fn status_h() -> i32 {
    dp(44)
}
fn pad_h() -> i32 {
    dp(190)
}

#[allow(dead_code)]
pub struct Game {
    pub path: String,
    pub id: String,
    pub w: i32,
    pub h: i32,
    cv: Canvas,
    /// a page's 2D canvas: the same drawing over white (`cv` is it over black). Where the two
    /// agree the canvas is solid; where they differ, what is under it shows through by that
    /// much, as a canvas nothing was drawn on, or one cleared, shows the page
    lt: Option<Canvas>,
    bg: u32,
    texts: Vec<(String, String, bool)>,
    pub keys: bool,
    listens: String,
    pub frames: u64,
    t0: u64,
    last: u64,
    images: Vec<(String, usize, usize, Vec<u8>)>,
    queued: Vec<String>,
    store: String,
    pub box_rect: (i32, i32, i32, i32),
    canvas_rect: (i32, i32, i32, i32),
    pad: Vec<(String, i32, i32, i32, i32)>,
    held: Vec<String>,
    down: Option<(i32, i32, u64, bool)>,
    logged: usize,
    pub toast: Option<String>,
    pub reload: bool,
    /// the picture is a canvas of the page on the screen, drawn by the page's own scripts (the
    /// page runtime sends its drawing commands and takes this frame's events)
    pub page: bool,
    /// a 3D canvas: the context its calls are played on (its picture is the frame's)
    pub gl: Option<Box<crate::gl::Gl>>,
    gl_said: u64,
    /// a page's canvas: where the page's view is on the screen and its scale (its touches are
    /// told to the page in its own CSS pixels, as the page measures the canvas)
    view: Option<(i32, i32, f64)>,
    /// keys held: each with the frame count at its press
    pressed: Vec<(String, u64)>,
    /// the frame count when the finger went down on the canvas
    touch_frames: u64,
    /// releases that came before the page drew a frame since their press, held back until it
    /// has (or 250 ms passed): a press shorter than one frame of a slow page still moves it,
    /// as a quick device's would. (frame count, time, the event, the key or "" for a touch)
    later: Vec<(u64, u64, String, String)>,
    /// said once in the log: a key, a touch reached the page's game
    said_key: bool,
    said_touch: bool,
}

fn surface(w: i32, h: i32, bg: u32) -> Canvas {
    let _g = SizeSwap::to(w, h);
    Canvas::new(bg)
}

/// Where a page's own canvas game keeps what it saves (not a game pack's saves: gamerun.rs).
fn store_file(path: &str) -> String {
    let key: String = path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("/etc/hom3os/games/{}.json", key.trim_matches('_'))
}

/// How far along a gradient the point is (0 at its start, 1 at its end, beyond either too):
/// along the line from (g0, g1) to (g3, g4), or, for a radial one, between the circle of radius
/// g2 about (g0, g1) and the circle of radius g5 about (g3, g4) as a canvas has it (the circle
/// furthest along that passes through the point). None where a radial gradient paints nothing.
fn gradient_at(radial: bool, g: &[f64], x: f64, y: f64) -> Option<f64> {
    let (dx, dy) = (g[3] - g[0], g[4] - g[1]);
    let (px, py) = (x - g[0], y - g[1]);
    if !radial {
        let len2 = dx * dx + dy * dy;
        return if len2 <= 0.0 { None } else { Some((px * dx + py * dy) / len2) };
    }
    let (r0, dr) = (g[2], g[5] - g[2]);
    let a = dx * dx + dy * dy - dr * dr;
    let b = px * dx + py * dy + r0 * dr;
    let c = px * px + py * py - r0 * r0;
    if a.abs() < 1e-9 {
        // the circles grow as fast as they move: one answer
        if b.abs() < 1e-12 {
            return None;
        }
        let t = c / (2.0 * b);
        return if r0 + t * dr >= 0.0 { Some(t) } else { None };
    }
    let disc = b * b - a * c;
    if disc < 0.0 {
        return None;
    }
    let root = disc.sqrt();
    let (t1, t2) = ((b + root) / a, (b - root) / a);
    let (hi, lo) = if t1 >= t2 { (t1, t2) } else { (t2, t1) };
    if r0 + hi * dr >= 0.0 {
        Some(hi)
    } else if r0 + lo * dr >= 0.0 {
        Some(lo)
    } else {
        None
    }
}

/// The colour a gradient's stops give at t: the first stop's before it, the last one's after,
/// between two stops their colours and their alphas each mixed straight (as a canvas does).
fn stop_colour(stops: &[(f64, [f64; 4])], t: f64) -> [f64; 4] {
    let first = match stops.first() {
        Some(s) => s,
        None => return [0.0; 4],
    };
    if t <= first.0 {
        return first.1;
    }
    for w in stops.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if t <= b.0 {
            let span = b.0 - a.0;
            if span <= 0.0 {
                return b.1;
            }
            let k = (t - a.0) / span;
            return [a.1[0] + (b.1[0] - a.1[0]) * k, a.1[1] + (b.1[1] - a.1[1]) * k, a.1[2] + (b.1[2] - a.1[2]) * k, a.1[3] + (b.1[3] - a.1[3]) * k];
        }
    }
    stops.last().map(|s| s.1).unwrap_or([0.0; 4])
}

fn hex_rgba(s: &str) -> (u32, u32) {
    let v = u32::from_str_radix(s.get(0..8).unwrap_or("000000ff"), 16).unwrap_or(0xff);
    (v >> 8, v & 0xff)
}

fn f(s: Option<&str>) -> f64 {
    s.and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0)
}

impl Game {

    /// A native game for a page (none are built yet; the page says so).
    pub fn start(_node: &Value, _path: &str, _now: u64, _fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<Game, String> {
        Err(unavailable().unwrap_or("").to_string())
    }



    fn call(&mut self, _f: &str, _arg: &str) -> String {
        String::new()
    }

    /// The frame for a canvas of the page on the screen (its number in the page, its own size).
    pub fn for_page(path: &str, id: &str, w: i32, h: i32) -> Game {
        let (w, h) = (w.max(1).min(4096), h.max(1).min(4096));
        Game {
            path: path.to_string(),
            id: id.to_string(),
            w,
            h,
            cv: surface(w, h, 0x000000),
            lt: Some(surface(w, h, 0x00ff_ffff)),
            bg: 0x000000,
            texts: Vec::new(),
            keys: false,
            listens: String::new(),
            frames: 0,
            t0: 0,
            last: 0,
            images: Vec::new(),
            queued: Vec::new(),
            store: store_file(path),
            box_rect: (0, 0, 0, 0),
            canvas_rect: (0, 0, 0, 0),
            pad: Vec::new(),
            held: Vec::new(),
            down: None,
            logged: 0,
            toast: None,
            reload: false,
            page: true,
            gl: None,
            gl_said: 0,
            view: None,
            pressed: Vec::new(),
            touch_frames: 0,
            later: Vec::new(),
            said_key: false,
            said_touch: false,
        }
    }

    /// What the page called on its 3D canvas since last time, played. True when its picture
    /// changed. A canvas with no box on the screen keeps its state and draws nothing.
    pub fn paint_gl(&mut self, cmds: &str, shown: bool) -> bool {
        // (a 3D canvas has its own alpha: no second surface)
        self.lt = None;
        let gl = self.gl.get_or_insert_with(|| Box::new(crate::gl::Gl::new()));
        gl.visible = shown;
        let drew = gl.exec(cmds);
        for n in gl.take_notes() {
            eprintln!("engine: page 3d: {}", n);
        }
        self.w = gl.w as i32;
        self.h = gl.h as i32;
        // how long a frame takes here, said now and then (the board's log shows what it can do)
        if gl.frames >= self.gl_said {
            eprintln!("engine: page 3d: {}x{} on {}: {:.0} ms a frame ({} draws)", gl.w, gl.h, self.path, gl.last_ms, gl.draws);
            self.gl_said = if self.gl_said == 0 { 30 } else { self.gl_said * 4 };
        }
        if drew {
            self.frames += 1;
        }
        drew
    }

    /// How long its last 3D frame took to draw, in ms (0 for a 2D canvas).
    pub fn frame_ms(&self) -> u64 {
        self.gl.as_ref().map(|g| g.last_ms.max(0.0) as u64).unwrap_or(0)
    }

    /// What the page drew on its canvas since last time, painted onto the picture. True when
    /// anything was drawn.
    pub fn paint(&mut self, cmds: &str) -> bool {
        let drew = self.apply(cmds, &mut |_u: &str| None::<Vec<u8>>);
        if drew {
            self.frames += 1;
        }
        drew
    }

    /// The frame's events for the page's scripts (the canvas's place, touches, keys), in order;
    /// a held-back release once the page has drawn a frame since its press (or 250 ms passed).
    pub fn take_events(&mut self, now: u64) -> Vec<String> {
        self.due(now);
        std::mem::take(&mut self.queued)
    }

    fn due(&mut self, now: u64) {
        let f = self.frames;
        let mut i = 0;
        while i < self.later.len() {
            if self.later[i].0 < f || now.saturating_sub(self.later[i].1) >= 250 {
                let e = self.later.remove(i);
                self.queued.push(e.2);
            } else {
                i += 1;
            }
        }
    }

    /// One frame of the game when its time has come (the panel's rate at most): timers, the
    /// animation frame, and what it drew. True when the picture changed.
    pub fn tick(&mut self, now: u64, fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> bool {
        if self.page {
            return false; // the page's own scripts run its frames and take its events
        }
        if now.saturating_sub(self.last) < 16 {
            return false;
        }
        self.last = now;
        self.due(now);
        let mut drew = false;
        for e in std::mem::take(&mut self.queued) {
            let cmds = self.call("__h3_event", &e);
            drew |= self.apply(&cmds, fetch);
        }
        let t = now.saturating_sub(self.t0);
        let cmds = self.call("__h3_tick", &t.to_string());
        drew |= self.apply(&cmds, fetch);
        if drew {
            self.frames += 1;
        }
        drew
    }

    /// The game's commands painted onto its surface. True when anything was drawn.
    fn apply(&mut self, cmds: &str, fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> bool {
        if cmds.is_empty() {
            return false;
        }
        let mut drew = false;
        let (gw, gh) = (self.w, self.h);
        let _g = SizeSwap::to(gw, gh);
        for line in cmds.split('\n') {
            let mut it = line.split(' ');
            let op = it.next().unwrap_or("");
            match op {
                "R" | "C" => {
                    let x = f(it.next());
                    let y = f(it.next());
                    let w = f(it.next());
                    let h = f(it.next());
                    let x0 = (x.round() as i32).max(0);
                    let y0 = (y.round() as i32).max(0);
                    let x1 = ((x + w).round() as i32).min(gw);
                    let y1 = ((y + h).round() as i32).min(gh);
                    if x1 <= x0 || y1 <= y0 {
                        continue;
                    }
                    if op == "C" {
                        self.cv.fill(x0, y0, x1 - x0, y1 - y0, self.bg);
                        if let Some(lt) = self.lt.as_mut() {
                            lt.fill(x0, y0, x1 - x0, y1 - y0, 0x00ff_ffff);
                        }
                    } else {
                        let (rgb, a) = hex_rgba(it.next().unwrap_or(""));
                        for cv in std::iter::once(&mut self.cv).chain(self.lt.as_mut()) {
                            if a >= 255 {
                                cv.fill(x0, y0, x1 - x0, y1 - y0, rgb);
                            } else if a > 0 {
                                for yy in y0..y1 {
                                    for xx in x0..x1 {
                                        cv.blend(xx, yy, rgb, a);
                                    }
                                }
                            }
                        }
                    }
                    drew = true;
                }
                "P" => {
                    let (rgb, a) = hex_rgba(it.next().unwrap_or(""));
                    let k = f(it.next()) as usize;
                    let mut polys: Vec<Vec<(f64, f64)>> = Vec::with_capacity(k.min(4096));
                    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                    for _ in 0..k.min(4096) {
                        let n = f(it.next()) as usize;
                        let mut pts = Vec::with_capacity(n.min(65536));
                        for _ in 0..n.min(65536) {
                            let px = f(it.next());
                            let py = f(it.next());
                            minx = minx.min(px);
                            miny = miny.min(py);
                            maxx = maxx.max(px);
                            maxy = maxy.max(py);
                            pts.push((px, py));
                        }
                        if pts.len() >= 3 {
                            polys.push(pts);
                        }
                    }
                    if polys.is_empty() || a == 0 {
                        continue;
                    }
                    let bx0 = (minx.floor() as i32).max(0);
                    let by0 = (miny.floor() as i32).max(0);
                    let bx1 = (maxx.ceil() as i32 + 1).min(gw);
                    let by1 = (maxy.ceil() as i32 + 1).min(gh);
                    if bx1 <= bx0 || by1 <= by0 {
                        continue;
                    }
                    let rgb3 = ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
                    for cv in std::iter::once(&mut self.cv).chain(self.lt.as_mut()) {
                        crate::svg::fill_polys(cv, &polys, rgb3, a as f64 / 255.0, (bx0, by0, bx1 - bx0, by1 - by0));
                    }
                    drew = true;
                }
                "Q" => {
                    // a polygon filled with a gradient: its kind, its line or circles, its
                    // stops (offset and colour, in order), then the polygon as for P
                    let radial = it.next() == Some("R");
                    let g: Vec<f64> = (0..6).map(|_| f(it.next())).collect();
                    let ns = (f(it.next()) as usize).min(256);
                    let mut stops: Vec<(f64, [f64; 4])> = Vec::with_capacity(ns);
                    for _ in 0..ns {
                        let off = f(it.next()).max(0.0).min(1.0);
                        let (rgb, a) = hex_rgba(it.next().unwrap_or(""));
                        stops.push((off, [((rgb >> 16) & 255) as f64, ((rgb >> 8) & 255) as f64, (rgb & 255) as f64, a as f64 / 255.0]));
                    }
                    let k = f(it.next()) as usize;
                    let mut polys: Vec<Vec<(f64, f64)>> = Vec::with_capacity(k.min(4096));
                    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                    for _ in 0..k.min(4096) {
                        let n = f(it.next()) as usize;
                        let mut pts = Vec::with_capacity(n.min(65536));
                        for _ in 0..n.min(65536) {
                            let px = f(it.next());
                            let py = f(it.next());
                            minx = minx.min(px);
                            miny = miny.min(py);
                            maxx = maxx.max(px);
                            maxy = maxy.max(py);
                            pts.push((px, py));
                        }
                        if pts.len() >= 3 {
                            polys.push(pts);
                        }
                    }
                    if polys.is_empty() || stops.is_empty() {
                        continue;
                    }
                    let bx0 = (minx.floor() as i32).max(0);
                    let by0 = (miny.floor() as i32).max(0);
                    let bx1 = (maxx.ceil() as i32 + 1).min(gw);
                    let by1 = (maxy.ceil() as i32 + 1).min(gh);
                    if bx1 <= bx0 || by1 <= by0 {
                        continue;
                    }
                    let paint = |x: f64, y: f64| -> (f64, f64, f64, f64) {
                        match gradient_at(radial, &g, x, y) {
                            Some(t) => {
                                let c = stop_colour(&stops, t);
                                (c[0], c[1], c[2], c[3])
                            }
                            None => (0.0, 0.0, 0.0, 0.0),
                        }
                    };
                    for cv in std::iter::once(&mut self.cv).chain(self.lt.as_mut()) {
                        crate::svg::fill_polys_with(cv, &polys, (bx0, by0, bx1 - bx0, by1 - by0), &paint);
                    }
                    drew = true;
                }
                "O" => {
                    // an outline: its colour, its width, whether it closes, then its points;
                    // each stretch is painted as a thin four-cornered shape, ends squared
                    let (rgb, a) = hex_rgba(it.next().unwrap_or(""));
                    let half = f(it.next()).max(1.0) / 2.0;
                    let closed = it.next() == Some("1");
                    let n = (f(it.next()) as usize).min(65536);
                    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(n);
                    for _ in 0..n {
                        let px = f(it.next());
                        let py = f(it.next());
                        pts.push((px, py));
                    }
                    if a == 0 || pts.len() < 2 {
                        continue;
                    }
                    let rgb3 = ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
                    let k = pts.len();
                    let last = if closed { k } else { k - 1 };
                    for i in 0..last {
                        let (ax, ay) = pts[i];
                        let (bx, by) = pts[(i + 1) % k];
                        let (dx, dy) = (bx - ax, by - ay);
                        let len = (dx * dx + dy * dy).sqrt();
                        if len < 1e-6 {
                            continue;
                        }
                        let (nx, ny) = (-dy / len * half, dx / len * half);
                        let (ex, ey) = (dx / len * half, dy / len * half);
                        let quad = vec![(ax - ex + nx, ay - ey + ny), (bx + ex + nx, by + ey + ny), (bx + ex - nx, by + ey - ny), (ax - ex - nx, ay - ey - ny)];
                        let (mut minx, mut miny, mut maxx, mut maxy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                        for q in quad.iter() {
                            minx = minx.min(q.0);
                            miny = miny.min(q.1);
                            maxx = maxx.max(q.0);
                            maxy = maxy.max(q.1);
                        }
                        let bx0 = (minx.floor() as i32).max(0);
                        let by0 = (miny.floor() as i32).max(0);
                        let bx1 = (maxx.ceil() as i32 + 1).min(gw);
                        let by1 = (maxy.ceil() as i32 + 1).min(gh);
                        if bx1 <= bx0 || by1 <= by0 {
                            continue;
                        }
                        for cv in std::iter::once(&mut self.cv).chain(self.lt.as_mut()) {
                            crate::svg::fill_polys(cv, std::slice::from_ref(&quad), rgb3, a as f64 / 255.0, (bx0, by0, bx1 - bx0, by1 - by0));
                        }
                    }
                    drew = true;
                }
                "T" => {
                    let x = f(it.next());
                    let y = f(it.next());
                    let px = f(it.next());
                    let (rgb, a) = hex_rgba(it.next().unwrap_or(""));
                    let align = it.next().unwrap_or("left").to_string();
                    let base = it.next().unwrap_or("alphabetic").to_string();
                    let weight = it.next().unwrap_or("normal");
                    let kind = match weight {
                        "bold" => 1,
                        "mono" => 2,
                        _ => 0,
                    };
                    let s: Vec<&str> = it.collect();
                    let s = s.join(" ");
                    if a == 0 || s.is_empty() {
                        continue;
                    }
                    let st = Style::Px(kind, px.round().max(9.0).min(64.0) as u16);
                    let tw = text::width(&s, st);
                    let lx = match align.as_str() {
                        "center" => x - tw as f64 / 2.0,
                        "right" | "end" => x - tw as f64,
                        _ => x,
                    };
                    let top = match base.as_str() {
                        "top" | "hanging" => y,
                        "middle" => y - text::line_h(st) as f64 / 2.0,
                        "bottom" | "ideographic" => y - text::line_h(st) as f64,
                        _ => y - text::ascent(st) as f64,
                    };
                    for cv in std::iter::once(&mut self.cv).chain(self.lt.as_mut()) {
                        text::draw(cv, &s, lx.round() as i32, top.round() as i32, st, rgb);
                    }
                    drew = true;
                }
                "I" => {
                    let url = it.next().unwrap_or("").to_string();
                    let v: Vec<f64> = (0..9).map(|_| f(it.next())).collect();
                    if self.blit_image(&url, &v) {
                        drew = true;
                    }
                }
                "L" => {
                    let url = it.next().unwrap_or("").to_string();
                    let ev = match fetch(&url).and_then(|b| crate::images::decode_any(&b)) {
                        Some((iw, ih, rgba)) => {
                            self.images.retain(|(u, _, _, _)| *u != url);
                            if self.images.len() >= 64 {
                                self.images.remove(0);
                            }
                            self.images.push((url.clone(), iw, ih, rgba));
                            json::obj(vec![("type", Value::Str("imgload".into())), ("url", Value::Str(url)), ("w", Value::Int(iw as i64)), ("h", Value::Int(ih as i64))])
                        }
                        None => json::obj(vec![("type", Value::Str("imgerror".into())), ("url", Value::Str(url))]),
                    };
                    self.queued.push(ev.to_json());
                }
                "X" => {
                    let id = it.next().unwrap_or("").to_string();
                    let s: Vec<&str> = it.collect();
                    let s = s.join(" ");
                    match self.texts.iter_mut().find(|t| t.0 == id) {
                        Some(t) => t.1 = s,
                        None => self.texts.push((id, s, true)),
                    }
                    drew = true;
                }
                "V" => {
                    let id = it.next().unwrap_or("").to_string();
                    let on = it.next() != Some("0");
                    if let Some(t) = self.texts.iter_mut().find(|t| t.0 == id) {
                        t.2 = on;
                    }
                    drew = true;
                }
                "S" => {
                    let s: Vec<&str> = it.collect();
                    let s = s.join(" ");
                    if let Some(dir) = std::path::Path::new(&self.store).parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    if std::fs::write(&self.store, s.as_bytes()).is_err() {
                        eprintln!("engine: game {}: its save could not be written to {}", self.path, self.store);
                    }
                }
                "A" => {
                    let s: Vec<&str> = it.collect();
                    self.toast = Some(s.join(" "));
                }
                "E" => {
                    self.listens = it.next().unwrap_or("").to_string();
                }
                "W" => {
                    let nw = f(it.next()).round().max(1.0).min(4096.0) as i32;
                    let nh = f(it.next()).round().max(1.0).min(4096.0) as i32;
                    if (nw, nh) != (self.w, self.h) {
                        self.w = nw;
                        self.h = nh;
                        self.cv = surface(nw, nh, self.bg);
                        if self.lt.is_some() {
                            self.lt = Some(surface(nw, nh, 0x00ff_ffff));
                        }
                        drew = true;
                    }
                    // the rest of this batch draws at the new size
                    return drew | self.apply_rest(cmds, line, fetch);
                }
                "G" => self.reload = true,
                _ => {}
            }
        }
        drew
    }

    /// After a resize inside a batch: the batch's commands after that line, at the new size.
    fn apply_rest(&mut self, cmds: &str, line: &str, fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> bool {
        let start = line.as_ptr() as usize - cmds.as_ptr() as usize + line.len();
        if start + 1 >= cmds.len() {
            return false;
        }
        let rest = cmds[start + 1..].to_string();
        self.apply(&rest, fetch)
    }

    fn blit_image(&mut self, url: &str, v: &[f64]) -> bool {
        let (sx, sy, sw, sh, dx, dy, dw, dh, alpha) = (v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8]);
        let img = match self.images.iter().find(|(u, _, _, _)| u == url) {
            Some(i) => i,
            None => return false,
        };
        let (iw, ih) = (img.1 as f64, img.2 as f64);
        if dw <= 0.0 || dh <= 0.0 || sw <= 0.0 || sh <= 0.0 || iw <= 0.0 || ih <= 0.0 {
            return false;
        }
        let x0 = (dx.round() as i32).max(0);
        let y0 = (dy.round() as i32).max(0);
        let x1 = ((dx + dw).round() as i32).min(self.w);
        let y1 = ((dy + dh).round() as i32).min(self.h);
        let ga = alpha.max(0.0).min(1.0);
        let rgba = &img.3;
        for y in y0..y1 {
            let syf = sy + (y as f64 + 0.5 - dy) * sh / dh;
            let syi = syf.floor().max(0.0).min(ih - 1.0) as usize;
            for x in x0..x1 {
                let sxf = sx + (x as f64 + 0.5 - dx) * sw / dw;
                let sxi = sxf.floor().max(0.0).min(iw - 1.0) as usize;
                let i = (syi * img.1 + sxi) * 4;
                if i + 3 >= rgba.len() {
                    continue;
                }
                let a = (rgba[i + 3] as f64 * ga) as u32;
                if a == 0 {
                    continue;
                }
                let c = ((rgba[i] as u32) << 16) | ((rgba[i + 1] as u32) << 8) | rgba[i + 2] as u32;
                for cv in std::iter::once(&mut self.cv).chain(self.lt.as_mut()) {
                    if a >= 255 {
                        cv.fill(x, y, 1, 1, c);
                    } else {
                        cv.blend(x, y, c, a);
                    }
                }
            }
        }
        true
    }

    /// The game drawn into its box on the screen: the live texts on a line at the top, the
    /// canvas scaled to fit (its shape kept), the pad under it for games played with keys.
    pub fn compose(&mut self, screen: &mut Canvas, rect: (i32, i32, i32, i32), clip: (i32, i32, i32, i32)) {
        let (bx, by, bw, bh) = rect;
        self.box_rect = rect;
        let sw = crate::gfx::scr_w();
        let sh = crate::gfx::scr_h();
        // the part of the screen the box may be drawn on (x0, y0, x1, y1)
        let (kx0, ky0, kx1, ky1) = (clip.0.max(0), clip.1.max(0), clip.2.min(sw), clip.3.min(sh));
        let saved_clip = screen.get_clip();
        screen.restore_clip((kx0, ky0, kx1.max(kx0), ky1.max(ky0)));
        // a page's canvas has the page's own score and messages around it: no status line
        let top = if self.page { 0 } else { status_h() };
        // the pad: under the canvas in the frame's own box; over the bottom of a page's canvas
        // (the page's layout gave the canvas its box, and a browser fills that box)
        let pad_drawn = if self.keys { pad_h().min(bh / 3) } else { 0 };
        let pad = if self.page { 0 } else { pad_drawn };
        let (aw, ah) = (bw, (bh - top - pad).max(1));
        let (dw, dh, dx, dy) = if self.page {
            (bw.max(1), bh.max(1), bx, by)
        } else {
            let scale = (aw as f64 / self.w as f64).min(ah as f64 / self.h as f64);
            let dw = ((self.w as f64 * scale).round() as i32).max(1);
            let dh = ((self.h as f64 * scale).round() as i32).max(1);
            (dw, dh, bx + (aw - dw) / 2, by + top + (ah - dh) / 2)
        };
        if (dx, dy, dw, dh) != self.canvas_rect {
            self.canvas_rect = (dx, dy, dw, dh);
            // where the canvas is, in the game's CSS pixels (getBoundingClientRect, touches); a
            // page's canvas is measured where the page's layout has it, as its other elements
            let r = json::obj(vec![
                ("x", Value::Int((dx / CSS) as i64)),
                ("y", Value::Int((dy / CSS) as i64)),
                ("w", Value::Int((dw / CSS) as i64)),
                ("h", Value::Int((dh / CSS) as i64)),
            ]);
            let mut f = vec![("type", Value::Str("resize".into())), ("area_w", Value::Int((bw / CSS) as i64)), ("area_h", Value::Int((ah / CSS) as i64))];
            if !self.page {
                f.push(("rect", r));
            }
            let ev = json::obj(f);
            self.queued.push(ev.to_json());
        }
        if let Some(gl) = self.gl.as_ref() {
            // a 3D canvas: its own picture, smoothed where it is scaled, laid over the page
            // by its alpha when it has one (a browser reads its colours as already
            // multiplied by their alpha unless the page said otherwise)
            let px = gl.pixels();
            let (gw, gh) = (gl.buf_size().0 as i32, gl.buf_size().1 as i32);
            let same = (dw, dh) == (gw, gh);
            let (fx, fy) = (gw as f32 / dw as f32, gh as f32 / dh as f32);
            for y in dy.max(ky0)..(dy + dh).min(ky1) {
                let out_row = (y * sw) as usize;
                let v = ((y - dy) as f32 + 0.5) * fy - 0.5;
                let (y0, ty) = ((v.floor() as i32).max(0).min(gh - 1), v - v.floor());
                let y1 = (y0 + 1).min(gh - 1);
                for x in dx.max(kx0)..(dx + dw).min(kx1) {
                    let c = if same {
                        px[((y - dy) * gw + (x - dx)) as usize]
                    } else {
                        let u = ((x - dx) as f32 + 0.5) * fx - 0.5;
                        let (x0, tx) = ((u.floor() as i32).max(0).min(gw - 1), u - u.floor());
                        let x1 = (x0 + 1).min(gw - 1);
                        let (a, b, c2, d) = (px[(y0 * gw + x0) as usize], px[(y0 * gw + x1) as usize], px[(y1 * gw + x0) as usize], px[(y1 * gw + x1) as usize]);
                        let mix = |sh: u32| {
                            let f = |p: u32| ((p >> sh) & 255) as f32;
                            let top = f(a) + (f(b) - f(a)) * tx;
                            let bot = f(c2) + (f(d) - f(c2)) * tx;
                            ((top + (bot - top) * ty) + 0.5) as u32
                        };
                        (mix(24) << 24) | (mix(16) << 16) | (mix(8) << 8) | mix(0)
                    };
                    let o = match screen.px.get_mut(out_row + x as usize) {
                        Some(o) => o,
                        None => continue,
                    };
                    let a = c >> 24;
                    if !gl.alpha || a >= 255 {
                        *o = c & 0x00FF_FFFF;
                    } else {
                        let under = *o;
                        let ch = |sh: u32| {
                            let (s, d) = ((c >> sh) & 255, (under >> sh) & 255);
                            let v = if gl.pma { s + d * (255 - a) / 255 } else { (s * a + d * (255 - a)) / 255 };
                            v.min(255)
                        };
                        *o = (ch(16) << 16) | (ch(8) << 8) | ch(0);
                    }
                }
            }
        }
        // a 2D canvas, nearest-neighbour (crisp at the scales games are drawn for); a page's
        // lets what is under it through where nothing solid was drawn on it
        let src = if self.gl.is_some() { &[][..] } else { &self.cv.px[..] };
        let light = self.lt.as_ref().map(|l| &l.px[..]);
        let (gw, gh) = (self.w as i64, self.h as i64);
        for y in dy.max(ky0)..(dy + dh).min(ky1) {
            let syi = (((y - dy) as i64 * gh) / dh as i64).min(gh - 1).max(0);
            let row = (syi * gw) as usize;
            let out_row = (y * sw) as usize;
            for x in dx.max(kx0)..(dx + dw).min(kx1) {
                let sxi = (((x - dx) as i64 * gw) / dw as i64).min(gw - 1).max(0) as usize;
                if let (Some(p), Some(o)) = (src.get(row + sxi), screen.px.get_mut(out_row + x as usize)) {
                    let l = light.and_then(|l| l.get(row + sxi)).copied().unwrap_or(*p);
                    if l == *p {
                        *o = *p;
                        continue;
                    }
                    // how much of what is under shows: the most the two surfaces differ by
                    let d = |sh: u32| ((l >> sh) & 255).saturating_sub((*p >> sh) & 255);
                    let through = d(16).max(d(8)).max(d(0));
                    let under = *o;
                    let ch = |sh: u32| (((*p >> sh) & 255) + ((under >> sh) & 255) * through / 255).min(255);
                    *o = (ch(16) << 16) | (ch(8) << 8) | ch(0);
                }
            }
        }
        // the live texts: score, lives, messages the page shows and hides
        let line: Vec<String> = self.texts.iter().filter(|t| t.2 && !t.1.trim().is_empty()).map(|t| t.1.trim().to_string()).collect();
        if !line.is_empty() {
            let s = line.join("  \u{b7}  ");
            text::draw(screen, &s, bx + dp(12), by + dp(10), Style::Ui, 0xE8E8E8);
        }
        // the pad: arrows on the left, A (Space) and B (Enter) on the right
        self.pad.clear();
        if self.keys {
            let pad = pad_drawn;
            let py = by + bh - pad;
            let s = (pad / 3).max(dp(40));
            let cx = bx + bw / 4;
            let cy = py + pad / 2;
            let keys = [("up", cx - s / 2, cy - s * 3 / 2), ("left", cx - s * 3 / 2, cy - s / 2), ("right", cx + s / 2, cy - s / 2), ("down", cx - s / 2, cy + s / 2)];
            for (k, x, y) in keys.iter() {
                self.pad.push((k.to_string(), *x, *y, s, s));
            }
            let r = s * 5 / 4;
            self.pad.push((" ".to_string(), bx + bw * 3 / 4 - r / 2 + r / 2, cy - r / 2 + r / 3, r, r));
            self.pad.push(("enter".to_string(), bx + bw * 3 / 4 - r - r / 4, cy - r / 2 - r / 3, r, r));
            for (k, x, y, w, h) in self.pad.iter() {
                let held = self.held.iter().any(|h| h == k);
                screen.round_rect(*x + 3, *y + 3, *w - 6, *h - 6, dp(14), if held { 0x4A4A4A } else { 0x262626 });
                let (mx, my, q) = ((*x + *w / 2) as f64, (*y + *h / 2) as f64, (*w as f64) * 0.2);
                let tri: Option<Vec<(f64, f64)>> = match k.as_str() {
                    "up" => Some(vec![(mx, my - q), (mx + q, my + q * 0.7), (mx - q, my + q * 0.7)]),
                    "down" => Some(vec![(mx, my + q), (mx - q, my - q * 0.7), (mx + q, my - q * 0.7)]),
                    "left" => Some(vec![(mx - q, my), (mx + q * 0.7, my - q), (mx + q * 0.7, my + q)]),
                    "right" => Some(vec![(mx + q, my), (mx - q * 0.7, my + q), (mx - q * 0.7, my - q)]),
                    _ => None,
                };
                match tri {
                    Some(t) => crate::svg::fill_polys(screen, &[t], (220, 220, 220), 1.0, (*x, *y, *w, *h)),
                    None => {
                        let label = if k == " " { "A" } else { "B" };
                        let tw = text::width(label, Style::Ui);
                        text::draw(screen, label, *x + (*w - tw) / 2, *y + (*h - text::line_h(Style::Ui)) / 2, Style::Ui, 0xDDDDDD);
                    }
                }
            }
        }
        screen.restore_clip(saved_clip);
    }

    /// A touch in the game's box: on the canvas, the page's touch, pointer and mouse events
    /// (in its CSS pixels); on the pad, its keys held while pressed. True when it was the game's.
    /// Where the page's view is on the screen (x, y) and its scale, for a page's canvas.
    pub fn page_view(&mut self, at: Option<(i32, i32, f64)>) {
        self.view = at;
    }

    pub fn touch(&mut self, kind: &str, x: i32, y: i32, now: u64) -> bool {
        let (bx, by, bw, bh) = self.box_rect;
        let inside = |r: (i32, i32, i32, i32)| x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3;
        if kind == "start" && !inside((bx, by, bw, bh)) {
            return false;
        }
        if kind == "start" {
            if let Some((k, _, _, _, _)) = self.pad.iter().find(|(_, px, py, pw, ph)| inside((*px, *py, *pw, *ph))).cloned() {
                self.key(&k, true);
                self.held.push(k);
                return true;
            }
        }
        if kind == "end" && !self.held.is_empty() {
            for k in std::mem::take(&mut self.held) {
                self.key(&k, false);
            }
            return true;
        }
        let on_canvas = inside(self.canvas_rect);
        match kind {
            "start" if on_canvas => self.down = Some((x, y, now, true)),
            "start" => return true,
            _ => {}
        }
        let (tracking, tap) = match self.down {
            Some((x0, y0, t0, _)) => (true, kind == "end" && (x - x0).abs() < dp(16) && (y - y0).abs() < dp(16) && now.saturating_sub(t0) < 400),
            None => (false, false),
        };
        if !tracking {
            return inside((bx, by, bw, bh));
        }
        if kind == "end" {
            self.down = None;
        }
        // a page's canvas: in the page's CSS pixels in its view, where the page has the canvas
        let (ex, ey) = match self.view {
            Some((x0, y0, sc)) if self.page && sc > 0.0 => ((x - x0) as f64 / sc, (y - y0) as f64 / sc),
            _ => (x as f64 / CSS as f64, y as f64 / CSS as f64),
        };
        let ev = json::obj(vec![
            ("type", Value::Str(kind.to_string())),
            ("x", Value::Num(ex)),
            ("y", Value::Num(ey)),
            ("id", Value::Int(0)),
            ("tap", Value::Bool(tap)),
        ]);
        if kind == "start" {
            self.touch_frames = self.frames;
            if !self.said_touch {
                self.said_touch = true;
                eprintln!("engine: game on {}: a touch reaches it (at {:.0},{:.0} of the page)", self.path, ex, ey);
            }
        }
        if kind == "end" && self.frames <= self.touch_frames {
            self.later.push((self.touch_frames, now, ev.to_json(), String::new()));
        } else {
            self.queued.push(ev.to_json());
        }
        true
    }

    /// A key pressed or let go (a hardware keyboard or the pad).
    pub fn key(&mut self, k: &str, down: bool) {
        self.key_at(k, down, 0);
    }

    /// A key at a time (ms): a release before the page drew a frame since the press waits for
    /// one (see `later`).
    pub fn key_at(&mut self, k: &str, down: bool, now: u64) {
        let ev = json::obj(vec![("type", Value::Str(if down { "keydown" } else { "keyup" }.into())), ("key", Value::Str(k.to_string()))]).to_json();
        if !self.said_key {
            self.said_key = true;
            eprintln!("engine: game on {}: the keyboard reaches it ({})", self.path, k);
        }
        if down {
            // pressed again before its held-back release went out: that release is moot
            self.later.retain(|l| l.3 != k);
            self.pressed.retain(|p| p.0 != k);
            self.pressed.push((k.to_string(), self.frames));
            self.queued.push(ev);
            return;
        }
        let at = self.pressed.iter().position(|p| p.0 == k).map(|i| self.pressed.remove(i).1);
        match at {
            Some(f) if self.frames <= f => self.later.push((f, now, ev, k.to_string())),
            _ => self.queued.push(ev),
        }
    }

    /// A tap on one of the page's buttons the game listens to (Start, Restart).
    pub fn click(&mut self, id: &str) {
        let ev = json::obj(vec![("type", Value::Str("click".into())), ("target", Value::Str(id.to_string()))]);
        self.queued.push(ev.to_json());
    }

    /// The event types the page listens to (for the console line and the pad).
    pub fn listens(&self) -> &str {
        &self.listens
    }

    /// The box the frame was last drawn in on the screen (x, y, w, h).
    pub fn box_rect(&self) -> (i32, i32, i32, i32) {
        self.box_rect
    }

    /// The live texts shown (score, lives, messages), as the status line has them.
    pub fn status(&self) -> String {
        let v: Vec<&str> = self.texts.iter().filter(|t| t.2 && !t.1.trim().is_empty()).map(|t| t.1.trim()).collect();
        v.join(" | ")
    }
}
