//! The GAMES screen, HOM3OS's own: the packs on the device and on USB sticks as tiles, what a
//! pack is and how it is played, and the game itself with a pad under it (or beside it), a
//! keyboard and a mouse where there are any. Drawn by the engine alone, with no page and no
//! server, so it runs over the app (which waits where it was) or in the app's place, from
//! HOM3OS's startup menu. The device loop (lib.rs) draws it and hands it touches as it does
//! the app's pages; on the monitor it is laid out for the monitor, and with a panel and a
//! monitor both there the picture goes to the monitor and the panel becomes the pad.

use std::sync::{Arc, Mutex};

use crate::app::Touch;
use crate::gamepack::{self, Manifest, Pack};
use crate::gamerun::{self, Run, State};
use crate::gfx::{self, dp, ellipsize, scr_h, scr_w, text_w, wrap, Canvas};
use crate::json;
use crate::text::{line_h, Style};
use crate::theme::{Theme, THEMES};
use crate::view::{dp_bar_h, dp_btn_h, dp_gap, dp_pad, dp_radius, theme_index, BAND};

/// Packs kept on the device: at most this large each, unless HOM3OS says otherwise
/// (HOM3_GAMES_MAX_MIB); it writes what the app keeps to the card whole.
const KEEP_MIB: u64 = 16;
/// How often the folders are looked at while the tiles show.
const LOOK_MS: u64 = 1500;
const MAX_TILES: usize = 120;
/// The key that holds the game and brings its menu up (F12), whatever the game does with others.
const HOLD_KEY: i32 = 88;

#[derive(Clone, Debug, PartialEq)]
enum Do {
    Close,
    Tiles,
    Open(String),
    Play(String),
    Keep(String),
    Remove(String),
    ClearSaves(String),
    Hold,
    Resume,
    Mute,
    Restart,
    Leave,
}

/// Something that answers a tap.
#[derive(Clone)]
struct Spot {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    act: Do,
}

struct Tile {
    path: String,
    file: String,
    man: Manifest,
    bytes: u64,
    /// the stick it is on; None: on the device
    stick: Option<String>,
    icon: Option<(usize, usize, Vec<u8>)>,
    bad: Option<String>,
}

#[derive(Clone, PartialEq)]
enum Page {
    Tiles,
    One(String),
    Play,
}

/// Keeping a pack: the copy runs on its own thread.
struct Job {
    from: String,
    name: String,
    state: Arc<Mutex<(u64, u64, Option<Result<String, String>>)>>,
}

type Rect = (i32, i32, i32, i32);

/// Where everything is while a game shows.
#[derive(Clone, Default)]
struct Lay {
    pic: Rect,
    /// centre and radius
    stick: Option<(i32, i32, i32)>,
    /// centre, radius, label, key
    round: Vec<(i32, i32, i32, String, i32)>,
    small: Vec<(Rect, String, i32)>,
    /// the pad lies over the picture (a wide screen that is touched)
    over: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hold {
    Stick,
    Round,
    Small(usize),
    /// on the picture; where it was last
    Pic(i32, i32),
    /// on something that is not the game's
    Spot,
}

struct Playing {
    run: Run,
    path: String,
    /// the newest picture and its number
    px: Vec<u32>,
    pw: i32,
    ph: i32,
    seq: u64,
    fingers: Vec<(i32, i32, i32, Hold)>,
    /// keys held by the pad, and by a keyboard
    pad: Vec<i32>,
    keys: Vec<i32>,
    buttons: [bool; 3],
    shift: bool,
    muted: bool,
    /// parts of a thousandth of the picture's width not told yet
    rest: (i32, i32),
    began: u64,
    over: Option<String>,
    scale: Option<Scale>,
}

/// A picture scaled to a box: whole pixels stay whole, only the edges between them are mixed.
pub struct Scale {
    from: (i32, i32),
    to: (i32, i32),
    xs: Vec<(u32, u32, u32)>,
    ys: Vec<(u32, u32, u32)>,
    a: Vec<u32>,
    b: Vec<u32>,
    /// which source rows `a` and `b` hold
    has: (i64, i64),
}

fn steps(s: i32, d: i32) -> Vec<(u32, u32, u32)> {
    let k = d as f64 / s as f64;
    (0..d)
        .map(|i| {
            let u = ((i as f64 + 0.5) / k - 0.5).max(0.0);
            let i0 = (u.floor() as i32).min(s - 1);
            let f = u - i0 as f64;
            // (enlarged: the mix is one screen pixel wide, at the edge between two source pixels)
            let f = if k > 1.0 { ((f - 0.5) * k + 0.5).clamp(0.0, 1.0) } else { f };
            let w = (f * 256.0).round() as u32;
            let i1 = (i0 + 1).min(s - 1);
            if w == 256 {
                (i1 as u32, i1 as u32, 0)
            } else {
                (i0 as u32, i1 as u32, w)
            }
        })
        .collect()
}

#[inline]
fn mixed(a: u32, b: u32, w: u32) -> u32 {
    let v = 256 - w;
    let rb = ((a & 0x00FF_00FF) * v + (b & 0x00FF_00FF) * w) >> 8 & 0x00FF_00FF;
    let g = ((a & 0x0000_FF00) * v + (b & 0x0000_FF00) * w) >> 8 & 0x0000_FF00;
    rb | g
}

impl Scale {
    pub fn new(from: (i32, i32), to: (i32, i32)) -> Scale {
        let to = (to.0.max(1), to.1.max(1));
        Scale { from, to, xs: steps(from.0.max(1), to.0), ys: steps(from.1.max(1), to.1), a: vec![0; to.0 as usize], b: vec![0; to.0 as usize], has: (-1, -1) }
    }

    fn row(xs: &[(u32, u32, u32)], src: &[u32], out: &mut [u32]) {
        for (o, (i, j, w)) in out.iter_mut().zip(xs.iter()) {
            let a = src[*i as usize];
            *o = if *w == 0 { a } else { mixed(a, src[*j as usize], *w) };
        }
    }

    /// Draw `src` at x, y of a surface `dw` pixels wide (inside it whole).
    pub fn draw(&mut self, src: &[u32], dst: &mut [u32], dw: i32, x: i32, y: i32) {
        let (sw, tw) = (self.from.0 as usize, self.to.0 as usize);
        if src.len() < sw * self.from.1 as usize || x < 0 || y < 0 || x + self.to.0 > dw || (y + self.to.1) as usize * dw as usize > dst.len() {
            return;
        }
        self.has = (-1, -1);
        for ry in 0..self.to.1 as usize {
            let (i, j, w) = self.ys[ry];
            let (i, j) = (i as i64, j as i64);
            if self.has.0 != i {
                if self.has.1 == i {
                    std::mem::swap(&mut self.a, &mut self.b);
                    self.has = (self.has.1, self.has.0);
                } else {
                    Scale::row(&self.xs, &src[i as usize * sw..(i as usize + 1) * sw], &mut self.a);
                    self.has.0 = i;
                }
            }
            if w > 0 && self.has.1 != j {
                Scale::row(&self.xs, &src[j as usize * sw..(j as usize + 1) * sw], &mut self.b);
                self.has.1 = j;
            }
            let at = (y as usize + ry) * dw as usize + x as usize;
            let out = &mut dst[at..at + tw];
            if w == 0 {
                out.copy_from_slice(&self.a);
            } else {
                for (o, (a, b)) in out.iter_mut().zip(self.a.iter().zip(self.b.iter())) {
                    *o = mixed(*a, *b, w);
                }
            }
        }
    }
}

/// The largest box of a picture's shape inside a box.
fn fit(pw: i32, ph: i32, aspect: (i32, i32), r: Rect) -> Rect {
    let (aw, ah) = if aspect.0 > 0 { (aspect.0 as f64, aspect.1 as f64) } else { (pw.max(1) as f64, ph.max(1) as f64) };
    let k = (r.2 as f64 / aw).min(r.3 as f64 / ah);
    let (w, h) = (((aw * k).round() as i32).clamp(1, r.2.max(1)), ((ah * k).round() as i32).clamp(1, r.3.max(1)));
    (r.0 + (r.2 - w) / 2, r.1 + (r.3 - h) / 2, w, h)
}

fn inside(r: Rect, x: i32, y: i32) -> bool {
    x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3
}

fn dist2(x: i32, y: i32, cx: i32, cy: i32) -> i64 {
    let (dx, dy) = ((x - cx) as i64, (y - cy) as i64);
    dx * dx + dy * dy
}

fn size_words(n: u64) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    } else {
        format!("{} KB", (n + 1023) / 1024)
    }
}

/// The folder of the device's own packs: HOM3_GAMES_DIR (HOM3OS gives it to every program), else
/// `games` in the app's data folder. The app's store reads the same two.
pub fn games_dir() -> String {
    if let Ok(d) = std::env::var("HOM3_GAMES_DIR") {
        if !d.trim().is_empty() {
            return d.trim_end_matches('/').to_string();
        }
    }
    let data = std::env::var("LLM_OPS_DATA_DIR").unwrap_or_else(|_| "data".to_string());
    format!("{}/games", data.trim_end_matches('/'))
}

/// The most MiB a pack kept on the device may be: HOM3_GAMES_MAX_MIB (1 to 1024), else KEEP_MIB.
fn keep_mib() -> u64 {
    std::env::var("HOM3_GAMES_MAX_MIB").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|n| (1..=1024).contains(n)).unwrap_or(KEEP_MIB)
}

pub struct Games {
    dir: String,
    media: String,
    keep_mib: u64,
    /// a board's image runs this in the app's place: closing it ends the program
    pub alone: bool,
    /// opened by a page's link to one game: leaving the game goes back to that page
    pub direct: bool,
    pub theme: usize,
    page: Page,
    tiles: Vec<Tile>,
    seen: String,
    looked: u64,
    scroll: i32,
    content_h: i32,
    spots: Vec<Spot>,
    /// the spot the keyboard is on
    at: Option<usize>,
    play: Option<Playing>,
    job: Option<Job>,
    toast: Option<(String, u64)>,
    armed: Option<(Do, u64)>,
    down: Option<(i32, i32, i32, bool)>,
    now: u64,
    dirty: bool,
    pub closed: bool,
    /// a USB keyboard is attached: no pad
    pub keyboard: bool,
    /// the picture goes to a monitor beside this screen: (its size)
    pub tv: Option<(i32, i32)>,
    tv_scale: Option<Scale>,
    tv_seq: u64,
    /// the last frame, whose picture alone changes from one to the next
    front: Option<Canvas>,
    front_key: String,
    lay: Lay,
}

impl Games {
    pub fn new(dir: &str, media: &str) -> Games {
        let (dir, keep_mib) = (dir.to_string(), keep_mib());
        eprintln!("engine: games: installed in {} (packs of up to {} MiB), USB sticks under {}", dir, keep_mib, media);
        Games {
            dir,
            media: media.to_string(),
            keep_mib,
            alone: false,
            direct: false,
            theme: 0,
            page: Page::Tiles,
            tiles: Vec::new(),
            seen: String::new(),
            looked: 0,
            scroll: 0,
            content_h: 0,
            spots: Vec::new(),
            at: None,
            play: None,
            job: None,
            toast: None,
            armed: None,
            down: None,
            now: 0,
            dirty: true,
            closed: false,
            keyboard: false,
            tv: None,
            tv_scale: None,
            tv_seq: 0,
            front: None,
            front_key: String::new(),
            lay: Lay::default(),
        }
    }

    /// The app's theme as it is kept beside the packs' folder (data/ui_prefs.json), for a
    /// screen that shows without the app.
    pub fn theme_from_app(&mut self) {
        let p = std::path::Path::new(&self.dir).parent().map(|p| p.join("ui_prefs.json"));
        if let Some(t) = p.and_then(|p| std::fs::read_to_string(p).ok()).filter(|t| t.len() < 1 << 20) {
            if let Ok(v) = json::parse(t.as_bytes()) {
                self.theme = theme_index(v.s("theme"), self.theme);
            }
        }
    }

    fn t(&self) -> &'static Theme {
        &THEMES[self.theme % THEMES.len()]
    }

    /// Whether a pack with this id is on the device (the app's play page is then left to it).
    pub fn has(dir: &str, id: &str) -> bool {
        gamepack::id_ok(id) && std::path::Path::new(&format!("{}/{}{}", dir, id, gamepack::EXT)).is_file()
    }

    pub fn folder(&self) -> String {
        self.dir.clone()
    }

    // --------------------------------------------------------------- what there is

    /// The folders that may hold packs: (folder, the stick's name).
    fn folders(&self) -> Vec<(String, Option<String>)> {
        let mut out = vec![(self.dir.clone(), None)];
        let mut real: Vec<std::path::PathBuf> = Vec::new();
        let mut vols: Vec<String> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.media) {
            for e in rd.filter_map(|e| e.ok()) {
                let n = e.file_name().to_string_lossy().to_string();
                if !n.starts_with('.') && std::path::Path::new(&format!("{}/{}", self.media, n)).is_dir() {
                    vols.push(n);
                }
            }
        }
        vols.sort();
        for v in vols {
            let p = format!("{}/{}", self.media, v);
            // (/media/usb is another name of the first stick)
            match std::fs::canonicalize(&p) {
                Ok(r) if !real.contains(&r) => real.push(r),
                _ => continue,
            }
            out.push((p.clone(), Some(v.clone())));
            for f in ["games", "Games", "GAMES", "hom3games"] {
                let q = format!("{}/{}", p, f);
                match std::fs::canonicalize(&q) {
                    Ok(r) if !real.contains(&r) && r.is_dir() => {
                        real.push(r);
                        out.push((q, Some(v.clone())));
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// Look at the folders; the tiles are made again when what is in them changed.
    fn look(&mut self) {
        let folders = self.folders();
        let mut sig = String::new();
        for (d, _) in &folders {
            sig.push_str(d);
            sig.push('|');
            if let Ok(rd) = std::fs::read_dir(d) {
                let mut v: Vec<String> = rd
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_name().to_string_lossy().to_ascii_lowercase().ends_with(gamepack::EXT))
                    .take(400)
                    .map(|e| format!("{}:{}", e.file_name().to_string_lossy(), e.metadata().map(|m| m.len()).unwrap_or(0)))
                    .collect();
                v.sort();
                sig.push_str(&v.join(","));
            }
            sig.push('\n');
        }
        if sig == self.seen {
            return;
        }
        self.seen = sig;
        let mut tiles = Vec::new();
        for (d, stick) in &folders {
            for (file, p) in gamepack::list(d) {
                if tiles.len() >= MAX_TILES {
                    break;
                }
                let path = format!("{}/{}", d, file);
                tiles.push(match p {
                    Ok(p) => Tile { path, file, bytes: p.bytes, stick: stick.clone(), icon: p.icon(), bad: None, man: p.man },
                    Err(e) => Tile { path, file, bytes: 0, stick: stick.clone(), icon: None, bad: Some(e), man: Manifest::default() },
                });
            }
        }
        let (here, there) = (tiles.iter().filter(|t| t.stick.is_none() && t.bad.is_none()).count(), tiles.iter().filter(|t| t.stick.is_some() && t.bad.is_none()).count());
        eprintln!("engine: games: {} installed, {} on USB", here, there);
        for t in tiles.iter().filter(|t| t.bad.is_some()) {
            eprintln!("engine: games: {}: {}", t.file, t.bad.clone().unwrap_or_default());
        }
        self.tiles = tiles;
        if let Page::One(p) = &self.page {
            if !self.tiles.iter().any(|t| t.path == *p) {
                self.page = Page::Tiles;
                self.scroll = 0;
            }
        }
        self.at = None;
        self.dirty = true;
    }

    fn tile(&self, path: &str) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.path == path)
    }

    fn saves_dir(&self, id: &str) -> String {
        format!("{}/saves/{}", self.dir, id)
    }

    fn saves_size(&self, id: &str) -> (usize, u64) {
        let mut n = (0, 0);
        if let Ok(rd) = std::fs::read_dir(self.saves_dir(id)) {
            for e in rd.filter_map(|e| e.ok()) {
                n.0 += 1;
                n.1 += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
        n
    }

    fn say(&mut self, s: &str) {
        eprintln!("engine: games: says: {}", s);
        self.toast = Some((s.to_string(), self.now));
        self.dirty = true;
    }

    // --------------------------------------------------------------- doing

    fn act(&mut self, a: Do) {
        self.dirty = true;
        let sure = matches!(&self.armed, Some((d, t)) if *d == a && self.now.saturating_sub(*t) < 4000);
        self.armed = None;
        match a {
            Do::Close => self.closed = true,
            Do::Tiles => {
                self.page = Page::Tiles;
                self.scroll = 0;
                self.at = None;
            }
            Do::Open(p) => {
                self.page = Page::One(p);
                self.scroll = 0;
                self.at = None;
            }
            Do::Play(p) => self.start(&p),
            Do::Keep(p) => self.keep(&p),
            Do::Remove(p) => {
                if !sure {
                    self.armed = Some((Do::Remove(p), self.now));
                    return;
                }
                let Some(t) = self.tile(&p).filter(|t| t.stick.is_none()) else { return };
                let name = t.man.name.clone();
                match std::fs::remove_file(&p) {
                    Ok(()) => self.say(&format!("{} removed. Its saves are kept.", if name.is_empty() { "The pack".to_string() } else { name })),
                    Err(e) => self.say(&format!("Not removed: {}", e)),
                }
                self.look();
            }
            Do::ClearSaves(id) => {
                if !sure {
                    self.armed = Some((Do::ClearSaves(id), self.now));
                    return;
                }
                if gamepack::id_ok(&id) {
                    if let Ok(rd) = std::fs::read_dir(self.saves_dir(&id)) {
                        for e in rd.filter_map(|e| e.ok()) {
                            let _ = std::fs::remove_file(e.path());
                        }
                    }
                    self.say("Saves cleared.");
                }
            }
            Do::Hold => self.hold(true),
            Do::Resume => self.hold(false),
            Do::Mute => {
                if let Some(p) = self.play.as_mut() {
                    p.muted = !p.muted;
                    p.run.set_volume(if p.muted { 0.0 } else { 1.0 });
                }
            }
            Do::Restart => {
                let p = self.play.as_ref().map(|p| p.path.clone());
                self.end_play();
                if let Some(p) = p {
                    self.start(&p);
                }
            }
            Do::Leave => {
                self.end_play();
                if self.direct {
                    self.closed = true;
                    return;
                }
                self.page = Page::Tiles;
                self.scroll = 0;
                self.at = None;
            }
        }
    }

    /// Start the pack at `path`.
    pub fn start(&mut self, path: &str) {
        self.end_play();
        let stick = !path.starts_with(&format!("{}/", self.dir));
        let run = Pack::open(path).and_then(|p| {
            let saves = self.saves_dir(&p.man.id);
            Run::start(p, saves, stick)
        });
        match run {
            Ok(run) => {
                eprintln!("engine: games: {} {} from {}", run.man.id, run.man.version, if stick { "USB" } else { "the installed pack" });
                self.play = Some(Playing {
                    run,
                    path: path.to_string(),
                    px: Vec::new(),
                    pw: 0,
                    ph: 0,
                    seq: 0,
                    fingers: Vec::new(),
                    pad: Vec::new(),
                    keys: Vec::new(),
                    buttons: [false; 3],
                    shift: false,
                    muted: false,
                    rest: (0, 0),
                    began: self.now,
                    over: None,
                    scale: None,
                });
                self.page = Page::Play;
                self.at = None;
                self.front = None;
                self.tv_seq = 0;
                self.dirty = true;
            }
            Err(e) => self.say(&format!("The game did not start: {}", e)),
        }
    }

    /// Start the pack of this id kept on the device (a link of the app's to its play page).
    pub fn start_id(&mut self, id: &str) {
        let p = format!("{}/{}{}", self.dir, id, gamepack::EXT);
        self.start(&p);
    }

    fn end_play(&mut self) {
        if let Some(mut p) = self.play.take() {
            let (fps, mean, worst) = p.run.speed();
            let s = self.now.saturating_sub(p.began) / 1000;
            eprintln!("engine: games: {} quit after {}:{:02}; {} frames in its last second, {:.2} ms of work a frame ({:.2} ms at most)", p.run.man.id, s / 60, s % 60, fps, mean, worst);
            p.run.close();
        }
        self.front = None;
    }

    fn hold(&mut self, on: bool) {
        let Some(p) = self.play.as_mut() else { return };
        if p.over.is_some() || (on && p.run.paused()) {
            return;
        }
        if on {
            // whatever is held is let go: the game hears no key go up while it is held
            let mut all = std::mem::take(&mut p.pad);
            all.append(&mut p.keys);
            all.dedup();
            for k in all {
                p.run.event([gamerun::KEY_UP, k, 0, 0]);
            }
            for (i, b) in p.buttons.iter_mut().enumerate() {
                if std::mem::take(b) {
                    p.run.event([gamerun::BUTTON, i as i32, 0, 0]);
                }
            }
            p.fingers.clear();
            let (fps, mean, worst) = p.run.speed();
            eprintln!("engine: games: {} paused; {} frames in the last second, {:.2} ms of work a frame ({:.2} ms at most)", p.run.man.id, fps, mean, worst);
        }
        p.run.pause(on);
        self.at = None;
        self.down = None;
        self.front = None;
        self.dirty = true;
    }

    fn keep(&mut self, path: &str) {
        if self.job.is_some() {
            self.say("One install at a time.");
            return;
        }
        let Some(t) = self.tile(path) else { return };
        let (id, name, bytes) = (t.man.id.clone(), t.man.name.clone(), t.bytes);
        let most = self.keep_mib << 20;
        if bytes > most {
            self.say(&format!("{} is {}; up to {} MB can be installed here. It plays from the USB stick.", name, size_words(bytes), self.keep_mib));
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&self.dir) {
            self.say(&format!("Not installed: {}", e));
            return;
        }
        let state = Arc::new(Mutex::new((0u64, bytes, None)));
        let (s2, from, to) = (state.clone(), path.to_string(), format!("{}/{}{}", self.dir, id, gamepack::EXT));
        let done = std::thread::Builder::new().name("keep".to_string()).spawn(move || {
            let step = |a: u64, b: u64| {
                if let Ok(mut g) = s2.lock() {
                    g.0 = a;
                    g.1 = b;
                }
                true
            };
            let r = gamepack::copy_checked(&from, &to, most, &step);
            if let Ok(mut g) = s2.lock() {
                g.2 = Some(r);
            }
        });
        match done {
            Ok(_) => self.job = Some(Job { from: path.to_string(), name, state }),
            Err(e) => self.say(&format!("Not installed: {}", e)),
        }
        self.dirty = true;
    }

    // --------------------------------------------------------------- the loop's side

    /// A game is on the screen and running: every finger, key and mouse move is wanted as it is.
    pub fn raw(&self) -> bool {
        self.page == Page::Play && self.play.as_ref().map(|p| p.over.is_none() && !p.run.paused()).unwrap_or(false)
    }

    /// A game is on the screen, running, held or over.
    pub fn playing(&self) -> bool {
        self.page == Page::Play && self.play.is_some()
    }

    /// With the picture on the monitor: whether the panel itself has something new to draw (a
    /// button lit, the game held or over), beside the picture.
    pub fn panel_wants(&self) -> bool {
        self.front.is_none() || self.front_key != self.key_now()
    }

    /// The mouse's dot is not drawn: the game takes its movement as looking around.
    pub fn hides_dot(&self) -> bool {
        self.raw() && self.play.as_ref().map(|p| p.run.man.look).unwrap_or(false)
    }

    pub fn busy(&self) -> bool {
        self.raw() || self.down.map(|d| d.3).unwrap_or(false)
    }

    pub fn next_due_ms(&self) -> u64 {
        if self.dirty || self.raw() {
            0
        } else if self.job.is_some() {
            100
        } else {
            500
        }
    }

    pub fn resized(&mut self) {
        self.front = None;
        self.at = None;
        self.scroll = 0;
        self.dirty = true;
    }

    /// The presented frame comes back: the next one only changes its picture.
    pub fn kept(&mut self, cv: Canvas) {
        self.front = Some(cv);
    }

    pub fn tick(&mut self, now: u64) -> bool {
        self.now = now;
        if self.page != Page::Play && (self.looked == 0 || now.saturating_sub(self.looked) >= LOOK_MS) {
            self.looked = now.max(1);
            self.look();
        }
        // (the tiles show "Tap again" and the toast for a while)
        if matches!(&self.toast, Some((_, t)) if now.saturating_sub(*t) >= 5000) {
            self.toast = None;
            self.dirty = true;
        }
        if matches!(&self.armed, Some((_, t)) if now.saturating_sub(*t) >= 4000) {
            self.armed = None;
            self.dirty = true;
        }
        if let Some(j) = &self.job {
            let done = j.state.lock().map(|mut g| g.2.take()).unwrap_or(Some(Err("its thread had a fault".to_string())));
            if let Some(r) = done {
                let name = j.name.clone();
                self.job = None;
                match r {
                    Ok(sha) => {
                        eprintln!("engine: games: {} installed; SHA-256 {}", name, sha);
                        self.say(&format!("{} is installed.", name));
                    }
                    Err(e) => self.say(&format!("{} was not installed: {}", name, e)),
                }
                self.look();
            }
            self.dirty = true;
        }
        if let Some(p) = self.play.as_mut() {
            if p.over.is_none() {
                match p.run.state() {
                    State::Ended(0) => p.over = Some("The game ended.".to_string()),
                    State::Ended(c) => p.over = Some(format!("The game ended ({}).", c)),
                    State::Failed(w) => p.over = Some(format!("The game stopped: {}.", w.trim_end_matches('.'))),
                    _ => {}
                }
                if p.over.is_some() {
                    self.at = None;
                    self.front = None;
                    self.dirty = true;
                }
            }
            if p.run.seq() != p.seq {
                self.dirty = true;
            }
        }
        std::mem::take(&mut self.dirty)
    }

    // --------------------------------------------------------------- touches, keys, the mouse

    fn tap(&mut self, x: i32, y: i32) {
        let hit = self.spots.iter().rev().find(|s| inside((s.x, s.y, s.w, s.h), x, y)).map(|s| s.act.clone());
        if let Some(a) = hit {
            self.act(a);
        }
    }

    /// Keys on the tiles and the menus: the arrows go to the nearest thing that way.
    fn go(&mut self, k: &str) {
        self.dirty = true;
        if self.spots.is_empty() {
            return;
        }
        let Some(i) = self.at.filter(|i| *i < self.spots.len()) else {
            // (the first of the page, not the way back in the bar)
            self.at = Some(if self.page != Page::Play && self.spots.len() > 1 { 1 } else { 0 });
            return;
        };
        let c = |s: &Spot| ((s.x * 2 + s.w) as i64, (s.y * 2 + s.h) as i64);
        let (x, y) = c(&self.spots[i]);
        let mut best: Option<(i64, usize)> = None;
        for (j, s) in self.spots.iter().enumerate() {
            let (a, b) = c(s);
            let (dx, dy) = (a - x, b - y);
            let (along, across) = match k {
                "left" => (-dx, dy.abs()),
                "right" => (dx, dy.abs()),
                "up" => (-dy, dx.abs()),
                _ => (dy, dx.abs()),
            };
            if j == i || along <= 0 {
                continue;
            }
            let d = along + across * 3;
            if best.map(|(b, _)| d < b).unwrap_or(true) {
                best = Some((d, j));
            }
        }
        if let Some((_, j)) = best {
            self.at = Some(j);
            // it is brought into view
            let s = &self.spots[j];
            let top = BAND + dp_bar_h();
            if self.page != Page::Play && s.y >= top - scr_h() * 4 {
                if s.y + s.h > scr_h() - dp_gap() {
                    self.scroll += s.y + s.h - (scr_h() - dp_gap());
                } else if s.y < top + dp_gap() && j > 0 {
                    self.scroll -= top + dp_gap() - s.y;
                }
                self.clamp();
            }
        }
    }

    fn clamp(&mut self) {
        let room = scr_h() - BAND - dp_bar_h();
        self.scroll = self.scroll.clamp(0, (self.content_h - room).max(0));
    }

    fn back(&mut self) {
        match self.page {
            Page::Tiles => self.act(Do::Close),
            Page::One(_) => self.act(Do::Tiles),
            Page::Play => {
                let over = self.play.as_ref().map(|p| p.over.is_some()).unwrap_or(true);
                self.act(if over { Do::Leave } else { Do::Resume })
            }
        }
    }

    /// The game is held until its player goes on: another screen is over this one.
    pub fn wait_for_player(&mut self) {
        self.hold(true);
    }

    pub fn touch(&mut self, t: Touch, now: u64) -> bool {
        self.now = now;
        if self.raw() {
            self.game_touch(t);
            return std::mem::take(&mut self.dirty);
        }
        match t {
            Touch::Down(x, y) => self.down = Some((x, y, self.scroll, false)),
            Touch::Move(x, y) => {
                if let Some((dx, dy, s0, moved)) = self.down {
                    if moved || (y - dy).abs() > crate::app::TAP_SLOP || (x - dx).abs() > crate::app::TAP_SLOP {
                        self.down = Some((dx, dy, s0, true));
                        if self.page != Page::Play {
                            let was = self.scroll;
                            self.scroll = s0 - (y - dy);
                            self.clamp();
                            self.dirty |= was != self.scroll;
                        }
                    }
                }
            }
            Touch::Up(x, y) => {
                if let Some((_, _, _, false)) = self.down.take() {
                    self.at = None;
                    self.tap(x, y);
                }
            }
            Touch::Wheel(n) => {
                if self.page != Page::Play {
                    self.scroll -= n * dp(90);
                    self.clamp();
                    self.dirty = true;
                }
            }
            Touch::Button(b) if b == "right" => self.back(),
            Touch::Key(k) => match k.as_str() {
                "up" | "down" | "left" | "right" => self.go(&k),
                "tab" => self.go("down"),
                "enter" | " " => {
                    if let Some(a) = self.at.and_then(|i| self.spots.get(i)).map(|s| s.act.clone()) {
                        self.act(a);
                    } else {
                        self.go("down");
                    }
                }
                "esc" | "back" => self.back(),
                _ => {}
            },
            _ => {}
        }
        std::mem::take(&mut self.dirty)
    }

    /// The touches of a game being played.
    fn game_touch(&mut self, t: Touch) {
        match t {
            // one finger only (a script, or a screen that tells no more)
            Touch::Down(x, y) | Touch::Move(x, y) => self.fingers(&[(0, x, y)]),
            Touch::Up(_, _) => self.fingers(&[]),
            Touch::Fingers(list) => self.fingers(&list),
            Touch::Code(k, down) => self.code(k, down),
            Touch::Mouse(dx, dy, x, y) => {
                let look = self.play.as_ref().map(|p| p.run.man.look).unwrap_or(false);
                if look {
                    self.look_by(dx, dy);
                } else {
                    let pressed = self.play.as_ref().map(|p| p.buttons[0]).unwrap_or(false);
                    self.point(x, y, pressed);
                }
            }
            Touch::Click(b, down, x, y) => {
                if down && b == 0 {
                    // the bar and the pad answer the mouse as they do a finger
                    if let Some(s) = self.spots.iter().rev().find(|s| inside((s.x, s.y, s.w, s.h), x, y)) {
                        let a = s.act.clone();
                        self.act(a);
                        return;
                    }
                }
                let look = self.play.as_ref().map(|p| p.run.man.look).unwrap_or(false);
                if !look {
                    self.point(x, y, down && b == 0);
                }
                if let Some(p) = self.play.as_mut() {
                    if let Some(h) = p.buttons.get_mut(b.clamp(0, 2) as usize) {
                        if *h != down {
                            *h = down;
                            p.run.event([gamerun::BUTTON, b.clamp(0, 2), down as i32, 0]);
                        }
                    }
                }
            }
            Touch::Wheel(n) => {
                if let Some(p) = &self.play {
                    p.run.event([gamerun::WHEEL, n, 0, 0]);
                }
            }
            // keys by name, where that is all there is (scripts)
            Touch::Key(k) => {
                if let Some(c) = named(&k) {
                    self.code(c, true);
                }
            }
            Touch::KeyUp(k) => {
                if let Some(c) = named(&k) {
                    self.code(c, false);
                }
            }
            Touch::Button(_) => {}
        }
    }

    fn code(&mut self, k: i32, down: bool) {
        if k == HOLD_KEY {
            if down {
                self.act(Do::Hold);
            }
            return;
        }
        let Some(p) = self.play.as_mut() else { return };
        if k == 42 || k == 54 {
            p.shift = down;
        }
        let had = p.keys.contains(&k);
        if down && !had {
            p.keys.push(k);
            if !p.pad.contains(&k) {
                p.run.event([gamerun::KEY_DOWN, k, gamepack::key_char(k, p.shift), 0]);
            }
        } else if !down && had {
            p.keys.retain(|x| *x != k);
            if !p.pad.contains(&k) {
                p.run.event([gamerun::KEY_UP, k, 0, 0]);
            }
        }
    }

    /// Movement as looking around: in thousandths of the picture's width.
    fn look_by(&mut self, dx: i32, dy: i32) {
        let w = self.lay.pic.2.max(1);
        let Some(p) = self.play.as_mut() else { return };
        let (ax, ay) = (dx * 1000 + p.rest.0, dy * 1000 + p.rest.1);
        let (x, y) = (ax / w, ay / w);
        p.rest = (ax - x * w, ay - y * w);
        if x != 0 || y != 0 {
            p.run.event([gamerun::LOOK, x, y, 0]);
        }
    }

    /// The pointer at a place of the screen, in the picture's own pixels.
    fn point(&mut self, x: i32, y: i32, pressed: bool) {
        let r = self.lay.pic;
        let Some(p) = self.play.as_ref() else { return };
        if r.2 < 1 || r.3 < 1 || p.pw < 1 {
            return;
        }
        let px = ((x - r.0) as i64 * p.pw as i64 / r.2 as i64).clamp(0, p.pw as i64 - 1) as i32;
        let py = ((y - r.1) as i64 * p.ph as i64 / r.3 as i64).clamp(0, p.ph as i64 - 1) as i32;
        p.run.event([gamerun::POINT, px, py, pressed as i32]);
    }

    /// Every finger on the screen now: what each holds, and so which keys the pad holds.
    fn fingers(&mut self, list: &[(i32, i32, i32)]) {
        let lay = self.lay.clone();
        let Some(p) = self.play.as_ref() else { return };
        let look = p.run.man.look;
        let was = p.fingers.clone();
        let mut now: Vec<(i32, i32, i32, Hold)> = Vec::new();
        let mut moves: Vec<(i32, i32)> = Vec::new();
        let mut points: Vec<(i32, i32, bool)> = Vec::new();
        let mut press: Option<Do> = None;
        for (id, x, y) in list {
            let h = match was.iter().find(|f| f.0 == *id) {
                Some((_, _, _, h)) => *h,
                None => {
                    // a finger come down: the bar, the stick, the nearest button, the picture
                    let spot = self.spots.iter().rev().find(|s| inside((s.x, s.y, s.w, s.h), *x, *y));
                    let small = lay.small.iter().position(|(r, _, _)| inside(*r, *x, *y));
                    let on_stick = lay.stick.map(|(cx, cy, r)| dist2(*x, *y, cx, cy) <= (r as i64 * 5 / 4).pow(2)).unwrap_or(false);
                    if let Some(s) = spot {
                        press = Some(s.act.clone());
                        Hold::Spot
                    } else if let Some(i) = small {
                        Hold::Small(i)
                    } else if on_stick {
                        Hold::Stick
                    } else if nearest(&lay, *x, *y).is_some() {
                        Hold::Round
                    } else if inside(lay.pic, *x, *y) {
                        if !look {
                            points.push((*x, *y, true));
                        }
                        Hold::Pic(*x, *y)
                    } else {
                        Hold::Spot
                    }
                }
            };
            let h = match h {
                Hold::Pic(lx, ly) if (lx, ly) != (*x, *y) => {
                    if look {
                        moves.push((*x - lx, *y - ly));
                    } else {
                        points.push((*x, *y, true));
                    }
                    Hold::Pic(*x, *y)
                }
                h => h,
            };
            now.push((*id, *x, *y, h));
        }
        // a finger let go of the picture
        for (id, _, _, h) in was.iter() {
            if let Hold::Pic(x, y) = h {
                if !look && !now.iter().any(|f| f.0 == *id) {
                    points.push((*x, *y, false));
                }
            }
        }
        let mut keys: Vec<i32> = Vec::new();
        for (_, x, y, h) in &now {
            match h {
                Hold::Stick => {
                    if let (Some((cx, cy, r)), Some(k)) = (lay.stick, self.play.as_ref().and_then(|p| p.run.man.stick)) {
                        for i in pushed(x - cx, y - cy, r) {
                            keys.push(k[i]);
                        }
                    }
                }
                Hold::Round => {
                    if let Some(i) = nearest(&lay, *x, *y) {
                        keys.push(lay.round[i].4);
                    }
                }
                Hold::Small(i) => keys.push(lay.small[*i].2),
                _ => {}
            }
        }
        keys.sort();
        keys.dedup();
        let mut down0 = None;
        for (x, y, on) in points {
            self.point(x, y, on);
            down0 = Some(on);
        }
        for (dx, dy) in moves {
            self.look_by(dx, dy);
        }
        if let Some(p) = self.play.as_mut() {
            if let Some(on) = down0 {
                if p.buttons[0] != on {
                    p.buttons[0] = on;
                    p.run.event([gamerun::BUTTON, 0, on as i32, 0]);
                }
            }
            for k in p.pad.iter().filter(|k| !keys.contains(k) && !p.keys.contains(k)) {
                p.run.event([gamerun::KEY_UP, *k, 0, 0]);
            }
            for k in keys.iter().filter(|k| !p.pad.contains(k) && !p.keys.contains(k)) {
                p.run.event([gamerun::KEY_DOWN, *k, gamepack::key_char(*k, false), 0]);
            }
            if p.pad != keys {
                self.dirty = true;
            }
            p.pad = keys;
            p.fingers = now;
        }
        if let Some(a) = press {
            self.act(a);
        }
    }

    // --------------------------------------------------------------- drawing

    pub fn render(&mut self) -> Canvas {
        match self.page.clone() {
            Page::Play => self.draw_play(),
            Page::Tiles => self.draw_tiles(),
            Page::One(p) => self.draw_one(&p),
        }
    }

    fn bar(&mut self, cv: &mut Canvas, title: &str, act: Do) {
        let t = self.t();
        let uh = line_h(Style::Ui);
        cv.fill(0, 0, scr_w(), BAND, t.bg);
        cv.round_rect(scr_w() / 2 - 20, 10, 40, 4, 2, t.dim);
        cv.fill(0, BAND, scr_w(), dp_bar_h(), t.panel);
        cv.fill(0, BAND + dp_bar_h() - 2, scr_w(), 2, t.accent);
        let g = if self.alone && act == Do::Close { "\u{d7}" } else { "\u{2039}" };
        let gh = line_h(Style::Title);
        cv.text(g, dp(20), BAND + (dp_bar_h() - gh) / 2, Style::Title, t.accent);
        let n = self.spots.len();
        self.spots.insert(0, Spot { x: 0, y: BAND, w: dp(72), h: dp_bar_h(), act });
        if self.at == Some(0) && n > 0 {
            self.ring(cv, (dp(6), BAND + dp(6), dp(60), dp_bar_h() - dp(14)));
        }
        cv.text(&ellipsize(title, Style::Ui, scr_w() - dp(72) - dp_pad()), dp(72), BAND + (dp_bar_h() - uh) / 2, Style::Ui, t.text);
    }

    fn ring(&self, cv: &mut Canvas, r: Rect) {
        let g = dp(4);
        let (x, y, w, h) = (r.0 - g, r.1 - g, r.2 + 2 * g, r.3 + 2 * g);
        let k = dp(3).max(2);
        cv.ring_a(x, y, w, h, dp_radius() + g, (x + k, y + k, w - 2 * k, h - 2 * k, dp_radius() + g - k), self.t().accent, 255);
    }

    /// A button; its number among the spots decides whether the keyboard's ring is on it.
    fn button(&mut self, cv: &mut Canvas, r: Rect, label: &str, kind: &str, act: Do) {
        let t = self.t();
        let (bg, fg) = match kind {
            "main" => (t.accent, t.bg),
            "warn" => (t.warn, t.bg),
            _ => (t.panel, t.text),
        };
        if kind == "main" || kind == "warn" {
            cv.round_rect(r.0, r.1, r.2, r.3, dp_radius(), bg);
        } else {
            cv.frame(r.0, r.1, r.2, r.3, dp_radius(), t.dim, bg);
        }
        let l = ellipsize(label, Style::Ui, r.2 - dp(16));
        cv.text(&l, r.0 + (r.2 - text_w(&l, Style::Ui)) / 2, r.1 + (r.3 - line_h(Style::Ui)) / 2, Style::Ui, fg);
        self.spots.push(Spot { x: r.0, y: r.1, w: r.2, h: r.3, act });
        // (the bar's spot is put in front of the page's once the page is drawn)
        let i = self.spots.len() - if self.page == Page::Play { 1 } else { 0 };
        if self.at == Some(i) {
            self.ring(cv, r);
        }
    }

    fn toast(&self, cv: &mut Canvas) {
        if let Some((s, _)) = &self.toast {
            let t = self.t();
            let w = (scr_w() - 2 * dp_pad()).min(dp(760));
            let lines = wrap(s, Style::Ui, w - dp(32));
            let h = lines.len() as i32 * line_h(Style::Ui) + dp(24);
            let (x, y) = ((scr_w() - w) / 2, scr_h() - h - dp(20));
            cv.round_rect(x, y, w, h, dp_radius(), t.accent);
            for (i, l) in lines.iter().enumerate() {
                cv.text(l, x + dp(16), y + dp(12) + i as i32 * line_h(Style::Ui), Style::Ui, t.bg);
            }
        }
    }

    /// A pack's picture in a rounded square, or its name's first letter.
    fn icon(&self, cv: &mut Canvas, tile: Option<&Tile>, x: i32, y: i32, side: i32) {
        let t = self.t();
        let r = side / 7;
        match tile.and_then(|t| t.icon.as_ref()) {
            Some((w, h, rgba)) => {
                let keep = cv.corners_keep(x, y, side, side, r);
                let px: Vec<u32> = rgba
                    .chunks(4)
                    .map(|c| gfx::mix(t.panel, (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32, c[3] as u32))
                    .collect();
                let (iw, ih) = (*w as i32, *h as i32);
                if iw > side && iw % side != 0 {
                    // made smaller: every pixel counted
                    let small = crate::emoji::box_scale(rgba, *w, *h, side as usize, side as usize);
                    for yy in 0..side {
                        for xx in 0..side {
                            let o = ((yy * side + xx) * 4) as usize;
                            cv.blend_pm(x + xx, y + yy, small[o] as u32, small[o + 1] as u32, small[o + 2] as u32, small[o + 3] as u32);
                        }
                    }
                } else if x >= 0 && x + side <= scr_w() {
                    // whole or larger: drawn row by row, whatever is off the screen left out
                    let mut s = Scale::new((iw, ih), (side, side));
                    let mut out = vec![0u32; (side * side) as usize];
                    s.draw(&px, &mut out, side, 0, 0);
                    for yy in 0..side {
                        for xx in 0..side {
                            cv.blend(x + xx, y + yy, out[(yy * side + xx) as usize], 255);
                        }
                    }
                }
                cv.corners_back(x, y, side, side, r, &keep);
            }
            None => {
                cv.round_rect(x, y, side, side, r, gfx::mix(t.panel, t.accent, 60));
                let l: String = tile.map(|t| t.man.name.chars().take(1).collect()).unwrap_or_default();
                let l = if l.is_empty() { "?".to_string() } else { l };
                cv.text(&l, x + (side - text_w(&l, Style::Title)) / 2, y + (side - line_h(Style::Title)) / 2, Style::Title, t.text);
            }
        }
    }

    fn draw_tiles(&mut self) -> Canvas {
        let t = self.t();
        let mut cv = Canvas::new(t.bg);
        self.spots.clear();
        let (pad, gap) = (dp_pad(), dp_gap());
        let top = BAND + dp_bar_h();
        let wide = scr_w() - 2 * pad;
        let cols = ((wide + gap) / (dp(150) + gap)).clamp(2, 10);
        let tw = ((wide - gap * (cols - 1)) / cols).min(dp(230));
        let (uh, sh) = (line_h(Style::Ui), line_h(Style::Small));
        let side = tw - 2 * dp(10);
        let th = side + dp(10) * 2 + uh + sh + dp(8);
        let mut y = top + pad - self.scroll;
        cv.set_clip(0, top, scr_w(), scr_h());
        let tiles = std::mem::take(&mut self.tiles);
        let mut groups: Vec<(String, Vec<usize>)> = vec![("INSTALLED".to_string(), Vec::new())];
        for (i, x) in tiles.iter().enumerate() {
            match &x.stick {
                None => groups[0].1.push(i),
                Some(s) => {
                    let name = format!("ON USB ({})", s);
                    match groups.iter_mut().find(|g| g.0 == name) {
                        Some(g) => g.1.push(i),
                        None => groups.push((name, vec![i])),
                    }
                }
            }
        }
        for (k, (name, list)) in groups.iter().enumerate() {
            if list.is_empty() && !(k == 0 && groups.len() > 1) {
                continue;
            }
            cv.text(name, pad, y, Style::Small, t.dim);
            y += sh + dp(10);
            if list.is_empty() {
                cv.text("Nothing yet. Games on the USB stick can be installed or played from it.", pad, y, Style::Ui, t.dim);
                y += uh + 2 * gap;
                continue;
            }
            for (n, i) in list.iter().enumerate() {
                let x = pad + (n as i32 % cols) * (tw + gap);
                if n > 0 && n as i32 % cols == 0 {
                    y += th + gap;
                }
                let m = &tiles[*i];
                if y < scr_h() && y + th > top {
                    cv.round_rect(x, y, tw, th, dp_radius() + dp(4), t.panel);
                    self.icon(&mut cv, Some(m), x + dp(10), y + dp(10), side);
                    let (title, sub, col) = match &m.bad {
                        Some(_) => (m.file.clone(), "Won't open".to_string(), t.warn),
                        None => (m.man.name.clone(), if m.man.maker.is_empty() { size_words(m.bytes) } else { m.man.maker.clone() }, t.dim),
                    };
                    cv.text(&ellipsize(&title, Style::Ui, side), x + dp(10), y + side + dp(16), Style::Ui, t.text);
                    cv.text(&ellipsize(&sub, Style::Small, side), x + dp(10), y + side + dp(16) + uh, Style::Small, col);
                }
                self.spots.push(Spot { x, y, w: tw, h: th, act: Do::Open(m.path.clone()) });
                if self.at == Some(self.spots.len()) {
                    self.ring(&mut cv, (x, y, tw, th));
                }
            }
            y += th + 2 * gap;
        }
        if tiles.is_empty() {
            let w = wide.min(dp(620));
            let x = (scr_w() - w) / 2;
            let mut yy = y + dp(40);
            cv.text("No games yet.", x, yy, Style::Title, t.text);
            yy += line_h(Style::Title) + dp(14);
            for l in ["Copy a .h3game file to a USB stick (top level, or a folder named games) and plug it in: it shows up here.", "Games downloaded in the app show up here too."] {
                for l in wrap(l, Style::Ui, w) {
                    cv.text(&l, x, yy, Style::Ui, t.dim);
                    yy += uh + dp(4);
                }
                yy += dp(8);
            }
            y = yy;
        }
        self.tiles = tiles;
        self.content_h = y + self.scroll - top + pad;
        cv.set_clip(0, 0, scr_w(), scr_h());
        self.bar(&mut cv, "GAMES", Do::Close);
        self.toast(&mut cv);
        cv
    }

    fn draw_one(&mut self, path: &str) -> Canvas {
        let t = self.t();
        let mut cv = Canvas::new(t.bg);
        self.spots.clear();
        let (pad, gap) = (dp_pad(), dp_gap());
        let top = BAND + dp_bar_h();
        let (uh, sh, th) = (line_h(Style::Ui), line_h(Style::Small), line_h(Style::Title));
        let w = (scr_w() - 2 * pad).min(dp(900));
        let x0 = (scr_w() - w) / 2;
        let tiles = std::mem::take(&mut self.tiles);
        let Some(m) = tiles.iter().find(|t| t.path == path) else {
            self.tiles = tiles;
            self.page = Page::Tiles;
            return self.draw_tiles();
        };
        cv.set_clip(0, top, scr_w(), scr_h());
        let mut y = top + pad - self.scroll;
        let side = (w / 3).min(dp(180));
        self.icon(&mut cv, Some(m), x0, y, side);
        let tx = x0 + side + dp(20);
        let tw = w - side - dp(20);
        let name = if m.bad.is_some() { m.file.clone() } else { m.man.name.clone() };
        let mut ty = y;
        for l in wrap(&name, Style::Title, tw).into_iter().take(2) {
            cv.text(&l, tx, ty, Style::Title, t.text);
            ty += th;
        }
        let mut subs: Vec<String> = Vec::new();
        if !m.man.maker.is_empty() {
            subs.push(m.man.maker.clone());
        }
        let place = match &m.stick {
            Some(s) => format!("on USB ({})", s),
            None => "installed".to_string(),
        };
        if m.bad.is_none() {
            subs.push(format!("{}{}, {}", if m.man.version.is_empty() { String::new() } else { format!("version {}, ", m.man.version) }, size_words(m.bytes), place));
        }
        for s in subs {
            for l in wrap(&s, Style::Ui, tw).into_iter().take(2) {
                cv.text(&l, tx, ty + dp(4), Style::Ui, t.dim);
                ty += uh;
            }
        }
        y = (y + side).max(ty + dp(8)) + 2 * gap;
        let here = tiles.iter().find(|x| x.stick.is_none() && x.bad.is_none() && x.man.id == m.man.id);
        if let Some(b) = &m.bad {
            for l in wrap(&format!("It won't open: {}.", b.trim_end_matches('.')), Style::Ui, w) {
                cv.text(&l, x0, y, Style::Ui, t.warn);
                y += uh + dp(4);
            }
            y += gap;
        }
        // its buttons
        let bh = dp_btn_h();
        let mut list: Vec<(String, &str, Do)> = Vec::new();
        if m.bad.is_none() {
            list.push(("PLAY".to_string(), "main", Do::Play(m.path.clone())));
        }
        if m.stick.is_some() && m.bad.is_none() {
            let copying = self.job.as_ref().filter(|j| j.from == m.path).and_then(|j| j.state.lock().ok().map(|g| (g.0, g.1)));
            match (copying, here) {
                (Some((a, b)), _) => list.push((format!("INSTALLING {}%", a * 100 / b.max(1)), "", Do::Open(m.path.clone()))),
                (None, Some(h)) if h.man.version == m.man.version && h.bytes == m.bytes => {}
                (None, Some(_)) => list.push(("UPDATE".to_string(), "", Do::Keep(m.path.clone()))),
                (None, None) => list.push(("INSTALL".to_string(), "", Do::Keep(m.path.clone()))),
            }
        }
        if m.stick.is_none() {
            let a = Do::Remove(m.path.clone());
            let sure = matches!(&self.armed, Some((d, _)) if *d == a);
            list.push((if sure { "TAP AGAIN TO REMOVE".to_string() } else { "REMOVE".to_string() }, if sure { "warn" } else { "" }, a));
        }
        let n = list.len().max(1) as i32;
        let across = if w >= dp(300) * n || n == 1 { n } else { 1 };
        let bw = ((w - gap * (across - 1)) / across).min(dp(420));
        for (i, (l, kind, a)) in list.into_iter().enumerate() {
            let i = i as i32;
            let (bx, by) = if across == 1 { (x0, y + i * (bh + gap)) } else { (x0 + i * (bw + gap), y) };
            self.button(&mut cv, (bx, by, bw, bh), &l, kind, a);
        }
        y += if across == 1 { n * (bh + gap) } else { bh + gap } + gap;
        if m.stick.is_some() && here.map(|h| h.man.version == m.man.version && h.bytes == m.bytes).unwrap_or(false) {
            cv.text("This version is installed.", x0, y, Style::Small, t.dim);
            y += sh + gap;
        }
        let part = |cv: &mut Canvas, head: &str, lines: &[String], y: &mut i32| {
            if lines.iter().all(|l| l.trim().is_empty()) {
                return;
            }
            if !head.is_empty() {
                cv.text(head, x0, *y, Style::Small, t.dim);
                *y += sh + dp(6);
            }
            for l in lines {
                for l in wrap(l, Style::Ui, w) {
                    cv.text(&l, x0, *y, Style::Ui, t.text);
                    *y += uh + dp(3);
                }
            }
            *y += gap;
        };
        part(&mut cv, "", &[m.man.about.clone()], &mut y);
        let mut how = m.man.controls.clone();
        if m.bad.is_none() {
            how.push("Pause: F12, or PAUSE at the top of the screen.".to_string());
        }
        part(&mut cv, "CONTROLS", &how, &mut y);
        let mut facts = Vec::new();
        if !m.man.licence.is_empty() {
            facts.push(format!("Licence: {}", m.man.licence));
        }
        if !m.man.source.is_empty() {
            facts.push(format!("Source: {}", m.man.source));
        }
        if m.bad.is_none() {
            facts.push("Runs in a sandbox: its own files, the screen, sound and controls. No network, no access to your data.".to_string());
        }
        part(&mut cv, "ABOUT", &facts, &mut y);
        let id = m.man.id.clone();
        if m.bad.is_none() {
            let (files, bytes) = self.saves_size(&id);
            if files > 0 {
                cv.text(&format!("Saves: {} file{}, {}", files, if files == 1 { "" } else { "s" }, size_words(bytes)), x0, y + (bh - uh) / 2, Style::Ui, t.text);
                let a = Do::ClearSaves(id);
                let sure = matches!(&self.armed, Some((d, _)) if *d == a);
                self.button(&mut cv, (x0 + w - dp(230), y, dp(230), bh), if sure { "TAP AGAIN" } else { "CLEAR SAVES" }, if sure { "warn" } else { "" }, a);
                y += bh + gap;
            }
        }
        self.tiles = tiles;
        self.content_h = y + self.scroll - top + pad;
        cv.set_clip(0, 0, scr_w(), scr_h());
        self.bar(&mut cv, &name, Do::Tiles);
        self.toast(&mut cv);
        cv
    }

    /// Where the picture and the pad go on this screen.
    fn layout(&self, man: &Manifest, pw: i32, ph: i32) -> Lay {
        layout(man, pw, ph, self.keyboard, self.tv.is_some())
    }

    /// The pad, `held` lit up. Over a picture it is see-through.
    fn draw_pad(&self, cv: &mut Canvas, lay: &Lay, man: &Manifest, held: &[i32]) {
        let t = self.t();
        let a = if lay.over { 110 } else { 255 };
        let ink = |on: bool| if on { t.accent } else { t.panel };
        let edge = if lay.over { t.text } else { t.dim };
        if let (Some((cx, cy, r)), Some(k)) = (lay.stick, man.stick) {
            cv.round_rect_a(cx - r, cy - r, 2 * r, 2 * r, r, t.panel, a);
            let e = dp(2).max(1);
            cv.ring_a(cx - r, cy - r, 2 * r, 2 * r, r, (cx - r + e, cy - r + e, 2 * (r - e), 2 * (r - e), r - e), edge, a);
            for (i, (dx, dy)) in [(0, -1), (0, 1), (-1, 0), (1, 0)].iter().enumerate() {
                let on = held.contains(&k[i]);
                arrow(cv, cx + dx * r * 60 / 100, cy + dy * r * 60 / 100, *dx, *dy, r * 24 / 100, if on { t.accent } else { edge }, if on { 255 } else { a });
            }
        }
        for (x, y, r, l, k) in &lay.round {
            let on = held.contains(k);
            cv.round_rect_a(x - r, y - r, 2 * r, 2 * r, *r, ink(on), if on { 230 } else { a });
            let e = dp(2).max(1);
            cv.ring_a(x - r, y - r, 2 * r, 2 * r, *r, (x - r + e, y - r + e, 2 * (r - e), 2 * (r - e), r - e), if on { t.accent } else { edge }, a.max(160));
            let st = if text_w(l, Style::Ui) <= 2 * r - dp(12) { Style::Ui } else { Style::Small };
            let l = ellipsize(l, st, 2 * r - dp(6));
            cv.text(&l, x - text_w(&l, st) / 2, y - line_h(st) / 2, st, if on { t.bg } else { t.text });
        }
        for (r, l, k) in &lay.small {
            let on = held.contains(k);
            cv.round_rect_a(r.0, r.1, r.2, r.3, r.3 / 2, ink(on), if on { 230 } else { a });
            let e = dp(2).max(1);
            cv.ring_a(r.0, r.1, r.2, r.3, r.3 / 2, (r.0 + e, r.1 + e, r.2 - 2 * e, r.3 - 2 * e, r.3 / 2 - e), if on { t.accent } else { edge }, a.max(160));
            let l = ellipsize(l, Style::Small, r.2 - dp(12));
            cv.text(&l, r.0 + (r.2 - text_w(&l, Style::Small)) / 2, r.1 + (r.3 - line_h(Style::Small)) / 2, Style::Small, if on { t.bg } else { t.text });
        }
    }

    fn draw_play(&mut self) -> Canvas {
        let t = self.t();
        let Some(mut p) = self.play.take() else {
            self.page = Page::Tiles;
            return self.draw_tiles();
        };
        if let Some((w, h, seq)) = p.run.picture(p.seq, &mut p.px) {
            if (w, h) != (p.pw, p.ph) {
                p.pw = w;
                p.ph = h;
                p.scale = None;
                self.front = None;
            }
            p.seq = seq;
        }
        let man = p.run.man.clone();
        let paused = p.run.paused();
        let raw = p.over.is_none() && !paused;
        let state = p.run.state();
        let held: Vec<i32> = p.pad.clone();
        let words = match &state {
            State::Starting(s) => s.clone(),
            _ if p.pw == 0 => "Starting".to_string(),
            _ => String::new(),
        };
        // everything but the picture: drawn anew only when it changed
        self.play = Some(p);
        let key = self.key_now();
        let Some(mut p) = self.play.take() else { return self.draw_tiles() };
        let fresh = self.front.is_none() || self.front_key != key || self.toast.is_some();
        if fresh {
            self.lay = self.layout(&man, p.pw, p.ph);
        }
        let lay = self.lay.clone();
        let mut cv = match self.front.take() {
            Some(cv) if !fresh && cv.px.len() == (scr_w() * scr_h()) as usize => cv,
            _ => {
                self.spots.clear();
                let mut cv = Canvas::new(if lay.over || self.keyboard { 0 } else { t.bg });
                self.play_bar(&mut cv, &man, &p, raw);
                if self.tv.is_some() {
                    let l = "The game is on the monitor.";
                    let y = scr_h() - line_h(Style::Small) - dp(8);
                    cv.text(l, (scr_w() - text_w(l, Style::Small)) / 2, y, Style::Small, t.dim);
                }
                if !lay.over {
                    self.draw_pad(&mut cv, &lay, &man, &held);
                }
                cv
            }
        };
        self.front_key = key;
        let r = lay.pic;
        if r.2 > 0 && p.pw > 0 {
            if p.scale.as_ref().map(|s| s.to != (r.2, r.3)).unwrap_or(true) {
                p.scale = Some(Scale::new((p.pw, p.ph), (r.2, r.3)));
            }
            if let Some(s) = p.scale.as_mut() {
                s.draw(&p.px, &mut cv.px, scr_w(), r.0, r.1);
            }
        } else if r.2 > 0 && fresh {
            cv.fill(r.0, r.1, r.2, r.3, 0);
        }
        if !words.is_empty() {
            let (cx, cy) = if r.2 > 0 { (r.0 + r.2 / 2, r.1 + r.3 / 2) } else { (scr_w() / 2, scr_h() / 3) };
            let l = format!("{}...", words);
            cv.text(&l, cx - text_w(&l, Style::Ui) / 2, cy, Style::Ui, 0x00C8_D0D8);
        }
        if raw && lay.over {
            self.draw_pad(&mut cv, &lay, &man, &held);
        }
        if !raw {
            self.sheet(&mut cv, &p, &man);
        }
        self.toast(&mut cv);
        if !raw {
            // (a sheet's shade would darken the same frame twice)
            self.front_key.clear();
        }
        self.play = Some(p);
        cv
    }

    /// What everything on the play screen but the picture depends on.
    fn key_now(&self) -> String {
        let Some(p) = &self.play else { return String::new() };
        let words = match p.run.state() {
            State::Starting(s) => s,
            _ if p.pw == 0 => "Starting".to_string(),
            _ => String::new(),
        };
        format!("{:?} {} {} {:?} {} {} {} {:?} {:?} {}", p.pad, p.run.paused(), p.muted, p.over, words, self.keyboard, self.theme, self.at, self.tv, self.toast.is_some())
    }

    fn play_bar(&mut self, cv: &mut Canvas, man: &Manifest, p: &Playing, raw: bool) {
        let t = self.t();
        let uh = line_h(Style::Ui);
        cv.fill(0, 0, scr_w(), BAND, t.bg);
        cv.round_rect(scr_w() / 2 - 20, 10, 40, 4, 2, t.dim);
        cv.fill(0, BAND, scr_w(), dp_bar_h(), t.panel);
        cv.text(&ellipsize(&man.name, Style::Ui, scr_w() - dp(170)), dp_pad(), BAND + (dp_bar_h() - uh) / 2, Style::Ui, t.text);
        if raw {
            let w = dp(124);
            let r = (scr_w() - w - dp(10), BAND + dp(8), w, dp_bar_h() - dp(16));
            cv.frame(r.0, r.1, r.2, r.3, r.3 / 2, t.accent, t.panel);
            let l = if self.keyboard { "PAUSE F12" } else { "PAUSE" };
            cv.text(l, r.0 + (r.2 - text_w(l, Style::Small)) / 2, r.1 + (r.3 - line_h(Style::Small)) / 2, Style::Small, t.accent);
            self.spots.push(Spot { x: r.0 - dp(10), y: BAND, w: w + dp(20), h: dp_bar_h(), act: Do::Hold });
        }
        let _ = p;
    }

    /// Held, or over: what can be done, over the darkened picture.
    fn sheet(&mut self, cv: &mut Canvas, p: &Playing, man: &Manifest) {
        let t = self.t();
        let top = BAND + dp_bar_h();
        cv.fill_a(0, top, scr_w(), scr_h() - top, 0, 150);
        let (uh, sh) = (line_h(Style::Ui), line_h(Style::Small));
        let w = (scr_w() - 2 * dp_pad()).min(dp(520));
        let x = (scr_w() - w) / 2;
        let bh = dp_btn_h();
        let g = dp_gap();
        let head: Vec<String> = match &p.over {
            Some(s) => wrap(s, Style::Ui, w - 2 * dp(20)),
            None => vec!["Paused".to_string()],
        };
        let (fps, mean, worst) = p.run.speed();
        let speed = if mean > 0.0 { format!("{} frames a second; {:.1} ms of work a frame, {:.1} at most", fps, mean, worst.max(mean)) } else { String::new() };
        let mut list: Vec<(String, &str, Do)> = Vec::new();
        if p.over.is_none() {
            list.push(("RESUME".to_string(), "main", Do::Resume));
            if man.sound > 0 {
                list.push((if p.muted { "SOUND: OFF" } else { "SOUND: ON" }.to_string(), "", Do::Mute));
            }
            list.push(("RESTART".to_string(), "", Do::Restart));
        } else {
            list.push(("PLAY AGAIN".to_string(), "main", Do::Restart));
        }
        list.push(("QUIT GAME".to_string(), "", Do::Leave));
        let h = dp(20) * 2 + head.len() as i32 * uh + if speed.is_empty() { 0 } else { sh + dp(6) } + dp(10) + list.len() as i32 * (bh + g);
        let mut y = top + ((scr_h() - top - h) / 2).max(dp(8));
        cv.frame(x, y, w, h, dp_radius() + dp(4), t.dim, t.bg);
        y += dp(20);
        for l in &head {
            cv.text(l, x + dp(20), y, Style::Ui, if p.over.is_some() && matches!(p.run.state(), State::Failed(_)) { t.warn } else { t.text });
            y += uh;
        }
        if !speed.is_empty() {
            cv.text(&ellipsize(&speed, Style::Small, w - 2 * dp(20)), x + dp(20), y + dp(4), Style::Small, t.dim);
            y += sh + dp(6);
        }
        y += dp(10);
        self.spots.clear();
        for (l, k, a) in list {
            self.button(cv, (x + dp(20), y, w - 2 * dp(20), bh), &l, k, a);
            y += bh + g;
        }
    }

    /// The monitor's frame while the panel is the pad: the picture alone, as large as it goes.
    /// None when it has not changed since the last one (or there is no game).
    pub fn tv_frame(&mut self, w: i32, h: i32) -> Option<Vec<u32>> {
        let p = self.play.as_mut()?;
        if let Some((pw, ph, seq)) = p.run.picture(p.seq, &mut p.px) {
            if (pw, ph) != (p.pw, p.ph) {
                p.pw = pw;
                p.ph = ph;
                p.scale = None;
            }
            p.seq = seq;
        }
        if p.pw == 0 || p.seq == self.tv_seq {
            return None;
        }
        let r = fit(p.pw, p.ph, p.run.man.aspect, (0, 0, w, h));
        if self.tv_scale.as_ref().map(|s| s.from != (p.pw, p.ph) || s.to != (r.2, r.3)).unwrap_or(true) {
            self.tv_scale = Some(Scale::new((p.pw, p.ph), (r.2, r.3)));
        }
        let mut out = vec![0u32; (w * h) as usize];
        if let Some(s) = self.tv_scale.as_mut() {
            s.draw(&p.px, &mut out, w, r.0, r.1);
        }
        self.tv_seq = p.seq;
        Some(out)
    }

    /// What the PC's checks look at: the spots' labels are their actions.
    pub fn spots(&self) -> Vec<(String, i32, i32)> {
        self.spots.iter().map(|s| (format!("{:?}", s.act), s.x + s.w / 2, s.y + s.h / 2)).collect()
    }

    pub fn tiles_shown(&self) -> Vec<String> {
        self.tiles.iter().map(|t| format!("{}{}{}", t.man.id, if t.stick.is_some() { " stick" } else { " device" }, if t.bad.is_some() { " bad" } else { "" })).collect()
    }

    /// The pad's places, for the checks: the stick, the round buttons, the small ones.
    pub fn pad_places(&self) -> (Option<(i32, i32, i32)>, Vec<(String, i32, i32)>) {
        let mut v: Vec<(String, i32, i32)> = self.lay.round.iter().map(|b| (b.3.clone(), b.0, b.1)).collect();
        v.extend(self.lay.small.iter().map(|(r, l, _)| (l.clone(), r.0 + r.2 / 2, r.1 + r.3 / 2)));
        (self.lay.stick, v)
    }

    pub fn picture_box(&self) -> (i32, i32, i32, i32) {
        self.lay.pic
    }

    /// The game's speed in words.
    pub fn speed(&self) -> String {
        match &self.play {
            Some(p) => {
                let (fps, mean, worst) = p.run.speed();
                format!("{} frames a second, {:.2} ms of work a frame, {:.2} ms at most", fps, mean, worst)
            }
            None => "no game".to_string(),
        }
    }

    /// The game's newest picture, for the checks.
    pub fn picture_words(&self) -> Vec<u32> {
        let mut px = Vec::new();
        match self.play.as_ref().and_then(|p| p.run.picture(0, &mut px)) {
            Some(_) => px,
            None => vec![0; 64 * 48],
        }
    }

    /// The last frame drawn is the screen's size (the checks).
    pub fn panel_size_ok(&self) -> bool {
        self.front.as_ref().map(|c| c.px.len() == (scr_w() * scr_h()) as usize).unwrap_or(false)
    }

    /// The places a pack's picture and pad get on this screen (the checks): the picture, then
    /// a box for the stick, each round button and each small one.
    pub fn lay_for(man: &Manifest, pw: i32, ph: i32, keyboard: bool) -> (Rect, Vec<Rect>) {
        let l = layout(man, pw, ph, keyboard, false);
        let mut v: Vec<Rect> = l.stick.iter().map(|(x, y, r)| (x - r, y - r, 2 * r, 2 * r)).collect();
        // (round things: two whose boxes touch at a corner may still be apart, so each is
        // counted as the square that has its area)
        v.extend(l.round.iter().map(|(x, y, r, _, _)| (x - r * 88 / 100, y - r * 88 / 100, r * 176 / 100, r * 176 / 100)));
        v.extend(l.small.iter().map(|(r, _, _)| *r));
        (l.pic, v)
    }

    pub fn state_word(&self) -> String {
        match (&self.page, &self.play) {
            (Page::Tiles, _) => "tiles".to_string(),
            (Page::One(_), _) => "one".to_string(),
            (Page::Play, Some(p)) => match (&p.over, p.run.paused()) {
                (Some(s), _) => format!("over: {}", s),
                (None, true) => "held".to_string(),
                _ => "playing".to_string(),
            },
            _ => "none".to_string(),
        }
    }

    pub fn said(&self) -> String {
        self.toast.as_ref().map(|(s, _)| s.clone()).unwrap_or_default()
    }
}

impl Drop for Games {
    fn drop(&mut self) {
        self.end_play();
    }
}

/// Where a pack's picture and pad go on this screen. `tv`: the picture is on the monitor and
/// this screen is all pad.
fn layout(man: &Manifest, pw: i32, ph: i32, keyboard: bool, tv: bool) -> Lay {
    let (w, h) = (scr_w(), scr_h());
    let top = BAND + dp_bar_h();
    let has_pad = man.stick.is_some() || !man.buttons.is_empty() || !man.small.is_empty();
    let pad = has_pad && !keyboard;
    let (pw, ph) = if pw > 0 { (pw, ph) } else { (320, 200) };
    let all = (0, top, w, h - top);
    if !pad {
        return Lay { pic: if tv { (0, 0, 0, 0) } else { fit(pw, ph, man.aspect, all) }, ..Lay::default() };
    }
    let g = dp_gap();
    let small_h = if man.small.is_empty() { 0 } else { dp(46) };
    let upright = h > w || tv;
    let mut lay = Lay { over: !upright, ..Lay::default() };
    let area: Rect; // the pad's own
    if tv {
        lay.pic = (0, 0, 0, 0);
        area = all;
    } else if upright {
        let p = fit(pw, ph, man.aspect, (0, top, w, (h - top) * 62 / 100));
        lay.pic = (p.0, top, p.2, p.3);
        area = (0, top + p.3, w, h - top - p.3);
    } else {
        lay.pic = fit(pw, ph, man.aspect, all);
        area = all;
    }
    // the small ones in a row: under the picture, or along the bottom of a wide screen
    let n = man.small.len() as i32;
    if n > 0 {
        let bw = ((area.2 - 2 * g - g * (n - 1)) / n).min(if upright { dp(150) } else { dp(104) });
        let x0 = area.0 + (area.2 - (bw * n + g * (n - 1))) / 2;
        let y0 = if upright { area.1 + g } else { area.1 + area.3 - small_h - g };
        for (i, (l, k)) in man.small.iter().enumerate() {
            lay.small.push(((x0 + i as i32 * (bw + g), y0, bw, small_h), l.clone(), *k));
        }
    }
    let (py, phh) = if upright { (area.1 + small_h + 2 * g, area.3 - small_h - 3 * g) } else { (area.1 + area.3 * 40 / 100, area.3 * 60 / 100 - g) };
    let half = area.2 / 2;
    let r = if upright { (half * 80 / 100).min(phh) / 2 } else { (area.2 * 24 / 100).min(phh * 90 / 100) / 2 };
    let r = r.clamp(dp(40), dp(210));
    let cy = if upright { py + phh / 2 } else { area.1 + area.3 - g - r };
    if man.stick.is_some() {
        lay.stick = Some((if upright { area.0 + half / 2 } else { g + r }, cy, r));
    }
    let cx = if upright { area.0 + half + half / 2 } else { area.2 - g - r };
    let n = man.buttons.len();
    // places in a circle of radius r round (cx, cy), in hundredths, and each one's own size
    let (at, size): (&[(i32, i32)], i32) = match n {
        0 => (&[], 0),
        1 => (&[(0, 0)], 62),
        2 => (&[(-50, 38), (50, -38)], 48),
        3 => (&[(-56, 40), (56, 40), (0, -56)], 44),
        4 => (&[(0, 62), (62, 0), (-62, 0), (0, -62)], 38),
        5 => (&[(-64, 34), (0, 66), (64, 34), (-36, -46), (36, -46)], 35),
        _ => (&[(-66, 40), (0, 62), (66, 40), (-66, -34), (0, -14), (66, -34)], 33),
    };
    for (i, (l, k)) in man.buttons.iter().enumerate() {
        let (dx, dy) = at[i.min(at.len() - 1)];
        lay.round.push((cx + dx * r / 100, cy + dy * r / 100, size * r / 100, l.clone(), *k));
    }
    lay
}

/// A triangle that points the way (dx, dy), `s` from its tip to its back, round (cx, cy).
fn arrow(cv: &mut Canvas, cx: i32, cy: i32, dx: i32, dy: i32, s: i32, c: u32, a: u32) {
    for d in 0..s {
        let (x, y) = (cx + dx * (s / 2 - d), cy + dy * (s / 2 - d));
        if dx == 0 {
            cv.fill_a(x - d, y, 2 * d + 1, 1, c, a);
        } else {
            cv.fill_a(x, y - d, 1, 2 * d + 1, c, a);
        }
    }
}

/// The button a finger here is on: the nearest one, when it is close enough.
fn nearest(lay: &Lay, x: i32, y: i32) -> Option<usize> {
    let mut best: Option<(i64, usize)> = None;
    for (i, (cx, cy, r, _, _)) in lay.round.iter().enumerate() {
        let d = dist2(x, y, *cx, *cy);
        let reach = (*r as i64 * 135 / 100).pow(2);
        if d <= reach && best.map(|(b, _)| d < b).unwrap_or(true) {
            best = Some((d, i));
        }
    }
    best.map(|(_, i)| i)
}

/// Which of the stick's four (up, down, left, right) a finger `dx`, `dy` from its middle pushes:
/// one or two, none in the middle.
fn pushed(dx: i32, dy: i32, r: i32) -> Vec<usize> {
    let d = ((dx as f64).powi(2) + (dy as f64).powi(2)).sqrt();
    if d < r as f64 * 0.22 {
        return Vec::new();
    }
    let mut out = Vec::new();
    // each way answers a little more than its quarter, so the corners give two
    let part = 0.38 * d;
    if (dy as f64) < -part {
        out.push(0);
    }
    if (dy as f64) > part {
        out.push(1);
    }
    if (dx as f64) < -part {
        out.push(2);
    }
    if (dx as f64) > part {
        out.push(3);
    }
    out
}

/// The key a name from the engine's own list of keys stands for.
fn named(k: &str) -> Option<i32> {
    match k {
        "back" => Some(14),
        " " => Some(57),
        _ => gamepack::key_code(k).or_else(|| gamepack::key_code(&k.to_ascii_lowercase())),
    }
}
