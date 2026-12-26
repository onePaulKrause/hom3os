//! A game running: its module in the interpreter (wasm.rs) on a thread of its own, and all it
//! can reach, which is the list in `GIVEN` and nothing else: a picture to show, the keys and
//! pointer meant for it, a clock, sound out, the files of its own pack (read only) and a small
//! folder of its own for what it saves. No network, no other file, no other part of the device.
//! The screen side (gamemenu.rs) takes the newest picture when it draws and hands events over;
//! neither waits for the other, so a game that hangs is still closed with a tap.
//!
//! The same list is what the app's store gives a game in a browser (its play page's script), so
//! one pack runs in both. A module exports `memory`, `h3_init()` and `h3_frame()`; it is called
//! `rate` times a second (game.json) and returns each time.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::gamepack::{self, Manifest, Pack};
use crate::sound;
use crate::wasm::{FuncType, Host, Instance, Module, Trap, Ty, PAGE};

/// Events, four numbers each: what, then what it is about.
pub const KEY_DOWN: i32 = 1; // the key's number, the character it types (0: none)
pub const KEY_UP: i32 = 2; // the key's number
pub const LOOK: i32 = 3; // moved by dx, dy (a thousand is the picture's width)
pub const BUTTON: i32 = 4; // 0 left, 1 middle, 2 right; 1 down, 0 up
pub const POINT: i32 = 5; // at x, y in the picture's own pixels; 1 while pressed
pub const WHEEL: i32 = 6; // notches, up is positive

/// What a game may save: bytes in all, and files.
pub const SAVE_BYTES: u64 = 8 * 1024 * 1024;
const SAVE_FILES: usize = 64;
const MAX_OPEN: usize = 32;
/// The largest picture: this many pixels, no side longer than MAX_SIDE.
const MAX_PIXELS: i64 = 2_304_000;
const MAX_SIDE: i64 = 2048;
/// Events waiting for a game that does not take them.
const MAX_EVENTS: usize = 256;
/// Lines of its own a game may add to the log.
const MAX_LINES: u32 = 200;
/// Sound kept waiting: this much of a second (what a game hands over beyond it is not taken).
const SOUND_S: f64 = 0.10;

/// Everything a game may call, by name, with what each takes and gives.
const GIVEN: &[(&str, &[Ty], &[Ty])] = &[
    // the finished picture: RGBA bytes at a place in its memory, width, height
    ("frame", &[Ty::I32, Ty::I32, Ty::I32], &[]),
    // the next event, written as four 32-bit numbers: 1, or 0 when there is none
    ("event", &[Ty::I32], &[Ty::I32]),
    // milliseconds since it started (paused time left out)
    ("ms", &[], &[Ty::F64]),
    ("random", &[], &[Ty::I32]),
    // sound: interleaved 16-bit stereo frames: how many were taken; how many would be
    ("sound", &[Ty::I32, Ty::I32], &[Ty::I32]),
    ("sound_room", &[], &[Ty::I32]),
    // files, by name (a place and a length): 0 to read, 1 to write anew, 2 to write on; a number
    // to use them by, or -1
    ("open", &[Ty::I32, Ty::I32, Ty::I32], &[Ty::I32]),
    ("read", &[Ty::I32, Ty::I32, Ty::I32], &[Ty::I32]),
    ("write", &[Ty::I32, Ty::I32, Ty::I32], &[Ty::I32]),
    // to a place: from the start (0), from here (1), from the end (2)
    ("seek", &[Ty::I32, Ty::I32, Ty::I32], &[Ty::I32]),
    ("size", &[Ty::I32], &[Ty::I32]),
    ("close", &[Ty::I32], &[Ty::I32]),
    ("remove", &[Ty::I32, Ty::I32], &[Ty::I32]),
    ("rename", &[Ty::I32, Ty::I32, Ty::I32, Ty::I32], &[Ty::I32]),
    // its arguments from game.json, each ended by a 0: a place, the room there: bytes in all
    ("args", &[Ty::I32, Ty::I32], &[Ty::I32]),
    ("log", &[Ty::I32, Ty::I32], &[]),
    // these two do not return: the game is over; this call of h3_frame ends here
    ("exit", &[Ty::I32], &[]),
    ("leave_frame", &[], &[]),
];

const EXIT: &str = "\u{1}exit";
const LEAVE: &str = "\u{1}leave";

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// what it is doing before it runs, in words
    Starting(String),
    Running,
    Ended(i32),
    Failed(String),
}

/// What the game's thread and the screen share.
struct Shared {
    state: State,
    w: i32,
    h: i32,
    px: Vec<u32>,
    seq: u64,
    events: VecDeque<[i32; 4]>,
    paused: bool,
    /// time one call of h3_frame takes, a running mean, and the longest of the last second
    mean_us: f64,
    worst_us: u64,
    /// pictures finished in the last whole second
    fps: u32,
    stream: u32,
}

struct Board {
    m: Mutex<Shared>,
    cv: Condvar,
}

impl Board {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        match self.m.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }
}

pub struct Run {
    b: Arc<Board>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub man: Manifest,
    volume: f32,
}

impl Run {
    /// Start a pack's game. `saves`: the folder of its own (made when it first saves);
    /// `check`: read the whole pack and check it first (one from a stick).
    pub fn start(pack: Pack, saves: String, check: bool) -> Result<Run, String> {
        let b = Arc::new(Board {
            m: Mutex::new(Shared {
                state: State::Starting("Opening the pack".to_string()),
                w: 0,
                h: 0,
                px: Vec::new(),
                seq: 0,
                events: VecDeque::new(),
                paused: false,
                mean_us: 0.0,
                worst_us: 0,
                fps: 0,
                stream: 0,
            }),
            cv: Condvar::new(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let man = pack.man.clone();
        let (b2, stop2) = (b.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("game".to_string())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let id = pack.man.id.clone();
                let b3 = b2.clone();
                let end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(pack, saves, check, &b3, stop2)));
                let state = match end {
                    Ok(Ok(code)) => State::Ended(code),
                    Ok(Err(why)) => State::Failed(why),
                    Err(_) => State::Failed("the engine had a fault running it (it is logged)".to_string()),
                };
                let stream = {
                    let mut g = b2.lock();
                    eprintln!("engine: game {}: {}", id, match &state {
                        State::Ended(c) => format!("ended ({})", c),
                        State::Failed(w) => format!("stopped: {}", w),
                        _ => "ended".to_string(),
                    });
                    g.state = state;
                    std::mem::take(&mut g.stream)
                };
                if stream != 0 {
                    sound::stream_close(stream);
                }
            })
            .map_err(|e| format!("its thread did not start: {}", e))?;
        Ok(Run { b, stop, thread: Some(thread), man, volume: 1.0 })
    }

    pub fn state(&self) -> State {
        self.b.lock().state.clone()
    }

    pub fn event(&self, e: [i32; 4]) {
        let mut g = self.b.lock();
        // movement adds up while the game is busy
        if e[0] == LOOK || e[0] == POINT {
            if let Some(l) = g.events.iter_mut().last() {
                if l[0] == e[0] && e[0] == LOOK {
                    l[1] = l[1].saturating_add(e[1]);
                    l[2] = l[2].saturating_add(e[2]);
                    return;
                }
                if l[0] == e[0] && l[3] == e[3] {
                    *l = e;
                    return;
                }
            }
        }
        if g.events.len() < MAX_EVENTS {
            g.events.push_back(e);
        } else if e[0] == KEY_UP || (e[0] == BUTTON && e[2] == 0) {
            // a key let go is never lost
            g.events.pop_front();
            g.events.push_back(e);
        }
    }

    pub fn paused(&self) -> bool {
        self.b.lock().paused
    }

    /// Hold the game where it is (its clock and its sound stop too), or let it go on.
    pub fn pause(&self, on: bool) {
        let stream = {
            let mut g = self.b.lock();
            g.paused = on;
            g.stream
        };
        self.b.cv.notify_all();
        if stream != 0 {
            sound::stream_pause(stream, on);
        }
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        let stream = self.b.lock().stream;
        if stream != 0 {
            sound::stream_volume(stream, self.volume);
        }
    }

    /// The newest picture, when it is newer than `seen`: copied into `out`; its size and number.
    pub fn picture(&self, seen: u64, out: &mut Vec<u32>) -> Option<(i32, i32, u64)> {
        let g = self.b.lock();
        if g.seq == seen || g.w == 0 {
            return None;
        }
        out.clear();
        out.extend_from_slice(&g.px);
        Some((g.w, g.h, g.seq))
    }

    pub fn seq(&self) -> u64 {
        self.b.lock().seq
    }

    /// (pictures in the last second, a frame's work in ms: the mean, and the last second's worst)
    pub fn speed(&self) -> (u32, f64, f64) {
        let g = self.b.lock();
        (g.fps, g.mean_us / 1000.0, g.worst_us as f64 / 1000.0)
    }

    /// End it (what it saves is written when it closes a file, not here). Waits for its thread,
    /// which stops at its next loop turn or call.
    pub fn close(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.b.cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.close();
    }
}

// ------------------------------------------------------------------------- the game's side

enum Open {
    /// a file stored in the pack, read where it is
    Pack { at: u64, size: u64, pos: u64 },
    /// one unpacked, or a saved one opened to read
    Mem { bytes: Arc<Vec<u8>>, pos: usize },
    /// a saved file being written: it goes to the disk when it is closed
    Save { name: String, bytes: Vec<u8>, pos: usize },
}

struct Game {
    pack: Pack,
    saves: String,
    b: Arc<Board>,
    t0: Instant,
    /// time spent paused, not the game's
    held: Duration,
    open: Vec<Option<Open>>,
    unpacked: HashMap<usize, Arc<Vec<u8>>>,
    stream: u32,
    rate: f64,
    lines: u32,
    rnd: u64,
    code: i32,
    pictures: u32,
    sound_buf: Vec<i16>,
}

fn bad<T>(s: &str) -> Result<T, Trap> {
    Err(Trap(s.to_string()))
}

/// `n` bytes of the module's memory at `p`.
fn mem(inst: &mut Instance, p: u64, n: u64) -> Result<&mut [u8], Trap> {
    let (p, n) = (p as u32 as usize, n as u32 as usize);
    inst.mem.get_mut(p..p + n).ok_or(Trap("out of bounds memory access".to_string()))
}

/// A saved file's name on the disk: one flat folder, a slash written as a plus.
fn flat(name: &str) -> Option<String> {
    if !gamepack::name_ok(name) || name.contains('+') || name.starts_with('.') || name.ends_with('.') || name.ends_with(' ') || name.len() > 100 {
        return None;
    }
    let f = name.to_ascii_lowercase().replace('/', "+");
    if gamepack::device_name(f.split('.').next().unwrap_or("")) {
        return None;
    }
    Some(f)
}

impl Game {
    fn name(&self, inst: &mut Instance, p: u64, n: u64) -> Result<String, Trap> {
        if n as u32 > 300 {
            return Ok(String::new());
        }
        let b = mem(inst, p, n)?;
        let s = String::from_utf8_lossy(b).to_string();
        // games ask for "./id1/pak0.pak", "id1//x" and DOS's back slashes
        let parts: Vec<String> = s.replace('\\', "/").split('/').filter(|x| !x.is_empty() && *x != ".").map(|x| x.to_string()).collect();
        Ok(parts.join("/"))
    }

    fn put(&mut self, o: Open) -> u64 {
        if let Some(i) = self.open.iter().position(|x| x.is_none()) {
            self.open[i] = Some(o);
            return i as u64 + 1;
        }
        if self.open.len() >= MAX_OPEN {
            return -1i32 as u32 as u64;
        }
        self.open.push(Some(o));
        self.open.len() as u64
    }

    fn open_file(&mut self, name: &str, mode: u32) -> Result<u64, Trap> {
        const NONE: u64 = -1i32 as u32 as u64;
        let kept = flat(name).map(|f| format!("{}/{}", self.saves, f));
        if mode == 0 {
            // what it saved comes before what the pack has under the same name
            if let Some(p) = &kept {
                if let Ok(md) = std::fs::metadata(p) {
                    if md.is_file() && md.len() <= SAVE_BYTES {
                        if let Ok(b) = std::fs::read(p) {
                            return Ok(self.put(Open::Mem { bytes: Arc::new(b), pos: 0 }));
                        }
                    }
                }
            }
            let Some(i) = self.pack.find(&format!("data/{}", name)) else { return Ok(NONE) };
            if let Some((at, size)) = self.pack.place(i).map_err(Trap)? {
                return Ok(self.put(Open::Pack { at, size, pos: 0 }));
            }
            if !self.unpacked.contains_key(&i) {
                let have: usize = self.unpacked.values().map(|b| b.len()).sum();
                if have as u64 + self.pack.entries[i].size > gamepack::MAX_UNPACKED {
                    return bad("its packed files are larger together than may be unpacked");
                }
                let b = self.pack.read(i, gamepack::MAX_UNPACKED).map_err(Trap)?;
                self.unpacked.insert(i, Arc::new(b));
            }
            let bytes = self.unpacked.get(&i).cloned().unwrap_or_default();
            return Ok(self.put(Open::Mem { bytes, pos: 0 }));
        }
        let Some(p) = kept else { return Ok(NONE) };
        let mut bytes = Vec::new();
        if mode == 2 {
            if std::fs::metadata(&p).map(|m| m.is_file() && m.len() <= SAVE_BYTES).unwrap_or(false) {
                bytes = std::fs::read(&p).unwrap_or_default();
            }
        }
        let pos = bytes.len();
        Ok(self.put(Open::Save { name: name.to_string(), bytes, pos }))
    }

    /// What the game's folder holds now: (bytes, files), leaving one file out.
    fn kept(&self, but: &str) -> (u64, usize) {
        let mut n = 0;
        let mut k = 0;
        if let Ok(rd) = std::fs::read_dir(&self.saves) {
            for e in rd.filter_map(|e| e.ok()) {
                if e.file_name().to_string_lossy() != *but {
                    n += e.metadata().map(|m| m.len()).unwrap_or(0);
                    k += 1;
                }
            }
        }
        (n, k)
    }

    /// Write a saved file whole, under its name only when it is complete.
    fn keep(&mut self, name: &str, bytes: &[u8]) -> bool {
        let Some(f) = flat(name) else { return false };
        let (have, files) = self.kept(&f);
        if have + bytes.len() as u64 > SAVE_BYTES || files >= SAVE_FILES {
            self.say("a save was refused: its folder is full (8 MiB, 64 files)");
            return false;
        }
        let part = format!("{}/{}.part", self.saves, f);
        let done = std::fs::create_dir_all(&self.saves).and_then(|_| std::fs::write(&part, bytes)).and_then(|_| std::fs::rename(&part, format!("{}/{}", self.saves, f)));
        if let Err(e) = done {
            self.say(&format!("a save failed: {}", e));
            return false;
        }
        true
    }

    fn say(&mut self, s: &str) {
        self.lines += 1;
        if self.lines > MAX_LINES {
            return;
        }
        let t: String = s.chars().filter(|c| !c.is_control()).take(200).collect();
        if !t.trim().is_empty() {
            eprintln!("engine: game {}: {}", self.pack.man.id, t);
        }
        if self.lines == MAX_LINES {
            eprintln!("engine: game {}: (it says more; no more of it is logged)", self.pack.man.id);
        }
    }

    fn slot(&mut self, h: u64) -> Option<&mut Open> {
        let i = (h as u32 as usize).checked_sub(1)?;
        self.open.get_mut(i).and_then(|x| x.as_mut())
    }

    fn close_file(&mut self, h: u64) -> u64 {
        let i = (h as u32 as usize).wrapping_sub(1);
        match self.open.get_mut(i).and_then(|x| x.take()) {
            Some(Open::Save { name, bytes, .. }) => {
                if self.keep(&name, &bytes) {
                    0
                } else {
                    -1i32 as u32 as u64
                }
            }
            Some(_) => 0,
            None => -1i32 as u32 as u64,
        }
    }

    fn picture(&mut self, inst: &mut Instance, p: u64, w: u64, h: u64) -> Result<(), Trap> {
        let (w, h) = (w as u32 as i32 as i64, h as u32 as i32 as i64);
        if w < 1 || h < 1 || w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
            return bad(&format!("a picture of {} x {} (at most {} pixels, no side over {})", w, h, MAX_PIXELS, MAX_SIDE));
        }
        let b = mem(inst, p, (w * h * 4) as u64)?;
        let mut g = self.b.lock();
        g.px.clear();
        g.px.extend(b.chunks(4).map(|c| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32));
        g.w = w as i32;
        g.h = h as i32;
        g.seq += 1;
        self.pictures += 1;
        Ok(())
    }

    fn sound_most(&self) -> usize {
        (self.rate * SOUND_S) as usize
    }
}

impl Host for Game {
    fn resolve(&mut self, module: &str, name: &str, ty: &FuncType) -> Option<u32> {
        if module != "h3" {
            return None;
        }
        GIVEN.iter().position(|(n, p, r)| *n == name && ty.params == *p && ty.results == *r).map(|i| i as u32)
    }

    fn call(&mut self, inst: &mut Instance, id: u32, a: &[u64], res: &mut [u64]) -> Result<(), Trap> {
        const NONE: u64 = -1i32 as u32 as u64;
        match GIVEN[id as usize].0 {
            "frame" => self.picture(inst, a[0], a[1], a[2])?,
            "event" => {
                let out = mem(inst, a[0], 16)?;
                let e = self.b.lock().events.pop_front();
                res[0] = match e {
                    Some(e) => {
                        for (k, v) in e.iter().enumerate() {
                            out[k * 4..k * 4 + 4].copy_from_slice(&v.to_le_bytes());
                        }
                        1
                    }
                    None => 0,
                };
            }
            "ms" => res[0] = (self.t0.elapsed().saturating_sub(self.held).as_secs_f64() * 1000.0).to_bits(),
            "random" => {
                self.rnd ^= self.rnd << 13;
                self.rnd ^= self.rnd >> 7;
                self.rnd ^= self.rnd << 17;
                res[0] = self.rnd >> 32;
            }
            "sound" => {
                let n = (a[1] as u32 as usize).min(self.sound_most() + 1);
                if self.stream != 0 && n > 0 {
                    let b = mem(inst, a[0], n as u64 * 4)?;
                    self.sound_buf.clear();
                    self.sound_buf.extend(b.chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])));
                    res[0] = sound::stream_push(self.stream, &self.sound_buf, self.sound_most()) as u64;
                }
            }
            "sound_room" => {
                if self.stream != 0 {
                    res[0] = self.sound_most().saturating_sub(sound::stream_queued(self.stream)) as u64;
                }
            }
            "open" => {
                let name = self.name(inst, a[0], a[1])?;
                res[0] = if a[2] as u32 > 2 { NONE } else { self.open_file(&name, a[2] as u32)? };
            }
            "read" => {
                let want = a[2] as u32 as u64;
                let (at, n) = match self.slot(a[0]) {
                    Some(Open::Pack { at, size, pos }) => {
                        let n = want.min(*size - (*pos).min(*size));
                        let from = *at + *pos;
                        *pos += n;
                        (from, n)
                    }
                    Some(Open::Mem { bytes, pos }) => {
                        let n = (want as usize).min(bytes.len() - (*pos).min(bytes.len()));
                        if n > 0 {
                            mem(inst, a[1], n as u64)?.copy_from_slice(&bytes[*pos..*pos + n]);
                        }
                        *pos += n;
                        res[0] = n as u64;
                        return Ok(());
                    }
                    Some(Open::Save { bytes, pos, .. }) => {
                        let n = (want as usize).min(bytes.len() - (*pos).min(bytes.len()));
                        if n > 0 {
                            mem(inst, a[1], n as u64)?.copy_from_slice(&bytes[*pos..*pos + n]);
                        }
                        *pos += n;
                        res[0] = n as u64;
                        return Ok(());
                    }
                    _ => {
                        res[0] = NONE;
                        return Ok(());
                    }
                };
                if n > 0 {
                    let out = mem(inst, a[1], n)?;
                    self.pack.bytes_at(at, out).map_err(Trap)?;
                }
                res[0] = n;
            }
            "write" => {
                let n = a[2] as u32 as u64;
                let from = mem(inst, a[1], n)?;
                res[0] = match self.slot(a[0]) {
                    Some(Open::Save { bytes, pos, .. }) if (*pos as u64) + n <= SAVE_BYTES => {
                        let end = *pos + from.len();
                        if bytes.len() < end {
                            bytes.resize(end, 0);
                        }
                        bytes[*pos..end].copy_from_slice(from);
                        *pos = end;
                        n
                    }
                    _ => NONE,
                };
            }
            "seek" => {
                let off = a[1] as u32 as i32 as i64;
                let how = a[2] as u32;
                res[0] = match self.slot(a[0]) {
                    Some(o) => {
                        let (pos, len, most) = match o {
                            Open::Pack { size, pos, .. } => (*pos as i64, *size as i64, *size as i64),
                            Open::Mem { bytes, pos } => (*pos as i64, bytes.len() as i64, bytes.len() as i64),
                            Open::Save { bytes, pos, .. } => (*pos as i64, bytes.len() as i64, SAVE_BYTES as i64),
                        };
                        let to = match how {
                            0 => off,
                            1 => pos + off,
                            2 => len + off,
                            _ => -1,
                        };
                        if to < 0 || to > most {
                            NONE
                        } else {
                            match o {
                                Open::Pack { pos, .. } => *pos = to as u64,
                                Open::Mem { pos, .. } | Open::Save { pos, .. } => *pos = to as usize,
                            }
                            to as u64
                        }
                    }
                    None => NONE,
                };
            }
            "size" => {
                res[0] = match self.slot(a[0]) {
                    Some(Open::Pack { size, .. }) => *size,
                    Some(Open::Mem { bytes, .. }) => bytes.len() as u64,
                    Some(Open::Save { bytes, .. }) => bytes.len() as u64,
                    None => NONE,
                }
            }
            "close" => res[0] = self.close_file(a[0]),
            "remove" => {
                let name = self.name(inst, a[0], a[1])?;
                let gone = flat(&name).map(|f| std::fs::remove_file(format!("{}/{}", self.saves, f)).is_ok()).unwrap_or(false);
                res[0] = if gone { 0 } else { NONE };
            }
            "rename" => {
                let from = self.name(inst, a[0], a[1])?;
                let to = self.name(inst, a[2], a[3])?;
                let done = match (flat(&from), flat(&to)) {
                    (Some(f), Some(t)) => std::fs::rename(format!("{}/{}", self.saves, f), format!("{}/{}", self.saves, t)).is_ok(),
                    _ => false,
                };
                res[0] = if done { 0 } else { NONE };
            }
            "args" => {
                let mut all: Vec<u8> = Vec::new();
                for s in &self.pack.man.args {
                    all.extend_from_slice(s.as_bytes());
                    all.push(0);
                }
                if all.len() <= a[1] as u32 as usize {
                    mem(inst, a[0], all.len() as u64)?.copy_from_slice(&all);
                }
                res[0] = all.len() as u64;
            }
            "log" => {
                let n = (a[1] as u32).min(1000) as u64;
                let t = String::from_utf8_lossy(mem(inst, a[0], n)?).to_string();
                for l in t.lines() {
                    self.say(l);
                }
            }
            "exit" => {
                self.code = a[0] as u32 as i32;
                return bad(EXIT);
            }
            "leave_frame" => return bad(LEAVE),
            _ => return bad("a call the engine does not know"),
        }
        Ok(())
    }
}

/// The game's thread: its pack checked, its module loaded, then called at its rate until it ends.
/// Ok: it ended by itself (its code), or was stopped.
fn play(pack: Pack, saves: String, check: bool, b: &Arc<Board>, stop: Arc<AtomicBool>) -> Result<i32, String> {
    let step = |s: &str| {
        b.lock().state = State::Starting(s.to_string());
    };
    let stopped = || stop.load(Ordering::Relaxed);
    if check {
        step("Checking the pack");
        if let Err(e) = pack.verify(&stopped) {
            return if stopped() { Ok(0) } else { Err(e) };
        }
    }
    step("Loading");
    let man = pack.man.clone();
    let i = pack.find(&man.module).ok_or("the pack has no game in it")?;
    let t = Instant::now();
    let module = Arc::new(Module::parse(&pack.read(i, gamepack::MAX_MODULE)?).map_err(|e| format!("its game is not one that runs here: {}", e))?);
    let load_ms = t.elapsed().as_millis();
    let need = |n: &str| -> Result<u32, String> {
        let f = module.export_func(n).ok_or(format!("its game has no {}", n))?;
        match module.func_type(f) {
            Some(t) if t.params.is_empty() && t.results.is_empty() => Ok(f),
            _ => Err(format!("its {} takes or gives values", n)),
        }
    };
    let (init, frame) = (need("h3_init")?, need("h3_frame")?);
    if module.exports.get("memory").map(|(k, _)| *k) != Some(2) {
        return Err("its game keeps its memory to itself (no export named memory)".to_string());
    }
    let sp = match module.exports.get("__stack_pointer") {
        Some((3, g)) => Some(*g as usize),
        _ => None,
    };
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1) | 1;
    let rate = man.sound as f64;
    let mut g = Game {
        pack,
        saves,
        b: b.clone(),
        t0: Instant::now(),
        held: Duration::from_millis(0),
        open: Vec::new(),
        unpacked: HashMap::new(),
        stream: 0,
        rate,
        lines: 0,
        rnd: seed,
        code: 0,
        pictures: 0,
        sound_buf: Vec::new(),
    };
    if man.sound > 0 {
        g.stream = sound::stream_open(rate);
        let paused = {
            let mut s = b.lock();
            s.stream = g.stream;
            s.paused
        };
        if paused {
            sound::stream_pause(g.stream, true);
        }
    }
    let pages = (man.memory * 1024 * 1024 / PAGE as i64) as u32;
    let mut inst = match Instance::new(module.clone(), &mut g, pages, stop.clone()) {
        Ok(i) => i,
        Err(e) => return if stopped() { Ok(0) } else { Err(e) },
    };
    eprintln!("engine: game {}: {} {} loaded in {} ms ({} instructions, {} MiB of memory, up to {})", man.id, man.name, man.version, load_ms, module.code_len(), inst.mem.len() >> 20, man.memory);
    let period = Duration::from_secs_f64(1.0 / man.rate as f64);
    let mut next = Instant::now();
    let mut second = Instant::now();
    let mut first = true;
    let mut worst = 0u64;
    let mut mean = 0.0f64;
    loop {
        // held: until it goes on or is closed
        {
            let mut s = b.lock();
            if s.paused && !stopped() {
                let since = Instant::now();
                while s.paused && !stopped() {
                    s = match b.cv.wait_timeout(s, Duration::from_millis(500)) {
                        Ok((g, _)) => g,
                        Err(p) => p.into_inner().0,
                    };
                }
                g.held += since.elapsed();
                next = Instant::now();
                second = next;
                g.pictures = 0;
            }
            if s.state != State::Running {
                s.state = State::Running;
            }
        }
        if stopped() {
            return Ok(0);
        }
        let began = Instant::now();
        let keep = sp.map(|i| inst.globals[i]);
        match inst.call_index(&mut g, if first { init } else { frame }, &[]) {
            Ok(_) => {}
            Err(t) if t.0 == EXIT => {
                // what it still had open for writing is kept, as a program's files are
                for h in 1..=g.open.len() as u64 {
                    g.close_file(h);
                }
                return Ok(g.code);
            }
            Err(t) if t.0 == LEAVE => {
                if let (Some(i), Some(v)) = (sp, keep) {
                    inst.globals[i] = v;
                }
            }
            Err(_) if stopped() => return Ok(0),
            Err(t) => return Err(t.0),
        }
        let us = began.elapsed().as_micros() as u64;
        if !first {
            worst = worst.max(us);
            mean = if mean == 0.0 { us as f64 } else { mean * 0.95 + us as f64 * 0.05 };
        }
        first = false;
        if second.elapsed().as_millis() >= 1000 {
            let mut s = b.lock();
            s.fps = (g.pictures as f64 / second.elapsed().as_secs_f64()).round() as u32;
            s.mean_us = mean;
            s.worst_us = worst;
            drop(s);
            g.pictures = 0;
            worst = 0;
            second = Instant::now();
        }
        // the next call at its time; far behind, the time is let go rather than caught up
        next += period;
        let now = Instant::now();
        if next + period * 4 < now {
            next = now;
        }
        let mut s = b.lock();
        while !s.paused && !stopped() {
            let now = Instant::now();
            if now >= next {
                break;
            }
            s = match b.cv.wait_timeout(s, next - now) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
    }
}
