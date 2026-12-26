//! Sound: the mixer. Every page's Web Audio contexts (audionode.rs) and audio elements are
//! rendered here and summed into one stereo stream at the device's rate; the stream leaves as
//! signed 16-bit frames through a sink (the device: hom3os.rs). The page
//! runtime (client/js/dom.js) asks for everything through `host`, one short line at a time,
//! with a block of bytes beside it where sound itself crosses (a buffer's samples, a file).
//! With no device the sound is rendered as the clock runs and dropped, so a page's timing and
//! its "ended" events are the same with or without it (docs/REFERENCE.md, Sound).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use crate::audio::{Buf, Wave, Q};
use crate::audiofile::{self, Pcm, Sinc};
use crate::audionode::{Ctx, Kernel, State};

/// The rate everything is mixed at (the device's).
pub const RATE: f64 = 48000.0;
/// Quanta handed to the device at a time (512 frames: about 11 ms).
const BLOCK: usize = 4;
/// Bytes of fetched files kept for a page's scripts to take (the oldest go first).
const BYTES_CAP: usize = 64 * 1024 * 1024;

/// What a call from the page runtime answers with.
pub enum Reply {
    None,
    Text(String),
    Bytes(Vec<u8>),
}

/// Where the mixed sound goes: frames of interleaved stereo, signed 16-bit. `write` returns
/// when the device has room again (that is the mixer's clock); false: the device is gone.
pub trait Sink: Send {
    fn write(&mut self, s16: &[i16]) -> bool;
    /// The monitor became the screen, or the panel again: the sound follows where it can.
    fn route(&mut self, _monitor: bool) {}
    /// Lines to log that came of the last call (the device's thread prints them).
    fn said(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// Seconds the mixer's time has run ahead of the clock (the device's thread lets that
    /// much pass before the contexts' time goes on while it rests).
    fn lead(&mut self) -> f64 {
        0.0
    }
}

/// An audio element's sound: the file decoded, and where in it playing is.
struct Media {
    pcm: Option<Arc<Pcm>>,
    pos: f64,
    playing: bool,
    looping: bool,
    volume: f32,
    muted: bool,
    rate: f64,
    ended: bool,
    /// the context whose graph it plays into (createMediaElementSource), instead of the mix
    routed: Option<u32>,
    sinc: Option<Sinc>,
}

/// A native game's sound (gamerun.rs): frames it hands over as it makes them, at its own rate,
/// played one after another; with none left it is silent until more come.
struct Stream {
    ratio: f64,
    sinc: Option<Sinc>,
    ch: [Vec<f32>; 2],
    /// the place in `ch` playing is at, in the game's frames
    pos: f64,
    paused: bool,
    volume: f32,
}

/// Frames of a stream's past kept for the converter's reach (its kernel looks 16 back).
const PAST: usize = 32;

impl Stream {
    fn new(rate: f64) -> Stream {
        let ratio = rate / RATE;
        // (the kernel looks 16 frames ahead too: a stream begins with that much silence, so the
        // first frames are not cut)
        Stream { ratio, sinc: if ratio == 1.0 { None } else { Some(Sinc::new(ratio)) }, ch: [vec![0.0; PAST], vec![0.0; PAST]], pos: PAST as f64, paused: false, volume: 1.0 }
    }

    /// Frames handed over and not played yet.
    fn queued(&self) -> usize {
        (self.ch[0].len() as f64 - self.pos).max(0.0) as usize
    }

    fn quantum(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.paused {
            return;
        }
        let len = self.ch[0].len() as f64;
        for i in 0..Q {
            if self.pos >= len {
                break;
            }
            let (a, b) = match &self.sinc {
                Some(k) => (k.at(&self.ch[0], self.pos), k.at(&self.ch[1], self.pos)),
                None => (self.ch[0][self.pos as usize], self.ch[1][self.pos as usize]),
            };
            l[i] += a * self.volume;
            r[i] += b * self.volume;
            self.pos += self.ratio;
        }
        // the past is let go once a second's worth of it has gathered
        let gone = (self.pos.min(len) as usize).saturating_sub(PAST);
        if gone > 48000 {
            for c in self.ch.iter_mut() {
                c.drain(..gone);
            }
            self.pos -= gone as f64;
        }
    }
}

#[derive(Default)]
struct Page {
    ctxs: HashMap<u32, Ctx>,
    media: HashMap<u32, Media>,
    bufs: HashMap<u32, Arc<Pcm>>,
    waves: HashMap<u32, Arc<Wave>>,
    /// fetched files a script may still take as bytes: (handle, bytes), oldest first
    bytes: Vec<(u32, Arc<Vec<u8>>)>,
    next_bytes: u32,
    events: Vec<String>,
}

enum Clock {
    /// no device: sound is rendered as far as the clock has run whenever the page asks anything
    Lazy { origin: Instant, done: u64 },
    /// the device's thread renders; `parked`: since when it has rested with nothing to play
    Thread { parked: Option<Instant> },
    /// a check renders by hand
    Manual,
}

pub struct Mixer {
    pages: HashMap<u32, Page>,
    next_page: u32,
    streams: Vec<(u32, Stream)>,
    clock: Clock,
    capture: Option<Vec<i16>>,
    monitor: Option<bool>,
}

static MIX: OnceLock<Mutex<Mixer>> = OnceLock::new();
static WAKE: Condvar = Condvar::new();
static WAVES: OnceLock<Mutex<HashMap<(String, u64), Arc<Wave>>>> = OnceLock::new();

fn mix() -> MutexGuard<'static, Mixer> {
    let m = MIX.get_or_init(|| Mutex::new(Mixer { pages: HashMap::new(), next_page: 1, streams: Vec::new(), clock: Clock::Lazy { origin: Instant::now(), done: 0 }, capture: None, monitor: None }));
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// One of the four named oscillator shapes at a sample rate (made once, then shared).
pub fn basic_wave(shape: &str, rate: f64) -> Arc<Wave> {
    let shape = match shape {
        "square" | "sawtooth" | "triangle" => shape,
        _ => "sine",
    };
    let cache = WAVES.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (shape.to_string(), rate.to_bits());
    if let Ok(c) = cache.lock() {
        if let Some(w) = c.get(&key) {
            return w.clone();
        }
    }
    let w = Arc::new(Wave::basic(shape, rate));
    if let Ok(mut c) = cache.lock() {
        c.insert(key, w.clone());
    }
    w
}

fn f32s(data: &[u8]) -> Vec<f32> {
    data.chunks(4).filter(|c| c.len() == 4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(v.len() * 4);
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    b
}

fn num(a: &[&str], i: usize) -> f64 {
    a.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0)
}

fn int(a: &[&str], i: usize) -> u32 {
    let v = num(a, i);
    if v.is_finite() && v >= 0.0 && v < 4.0e9 {
        v as u32
    } else {
        0
    }
}

fn opt_num(a: &[&str], i: usize) -> Option<f64> {
    a.get(i).and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite())
}

impl Media {
    fn new() -> Media {
        Media { pcm: None, pos: 0.0, playing: false, looping: false, volume: 1.0, muted: false, rate: 1.0, ended: false, routed: None, sinc: None }
    }

    /// The next quantum of this element at the mixer's rate; None while it does not play.
    /// `ended`: set when it reached its end in this quantum.
    fn quantum(&mut self, ended: &mut bool) -> Option<Buf> {
        if !self.playing {
            return None;
        }
        let pcm = self.pcm.clone()?;
        let len = pcm.frames();
        if len == 0 {
            self.playing = false;
            self.ended = true;
            *ended = true;
            return None;
        }
        let ratio = pcm.rate / RATE * self.rate;
        if ratio <= 0.0 || !ratio.is_finite() {
            return None;
        }
        if self.pos >= len as f64 {
            if self.looping {
                self.pos %= len as f64;
            } else {
                self.playing = false;
                self.ended = true;
                *ended = true;
                return None;
            }
        }
        let chans = pcm.channels().clamp(1, 2);
        let mut out = Buf::new();
        out.zero(chans);
        let gain = if self.muted { 0.0 } else { self.volume };
        if ratio != 1.0 && self.sinc.as_ref().map(|s| s.ratio() != ratio).unwrap_or(true) {
            self.sinc = Some(Sinc::new(ratio));
        }
        for i in 0..Q {
            for c in 0..chans {
                let src = &pcm.ch[c];
                let v = if ratio == 1.0 && self.pos.fract() == 0.0 {
                    src[(self.pos as usize).min(len - 1)]
                } else {
                    match &self.sinc {
                        Some(k) => k.at(src, self.pos),
                        None => src[(self.pos as usize).min(len - 1)],
                    }
                };
                out.d[c][i] = v * gain;
            }
            self.pos += ratio;
            // the end: round again when it loops, else it has ended with its last frame
            if self.pos >= len as f64 {
                if self.looping {
                    self.pos %= len as f64;
                } else {
                    self.pos = len as f64;
                    self.playing = false;
                    self.ended = true;
                    *ended = true;
                    break;
                }
            }
        }
        out.silent = gain == 0.0;
        Some(out)
    }
}

impl Mixer {
    /// One quantum of everything, added into `l` and `r`.
    fn quantum(&mut self, l: &mut [f32], r: &mut [f32]) {
        for (_, s) in self.streams.iter_mut() {
            s.quantum(l, r);
        }
        for page in self.pages.values_mut() {
            let Page { ctxs, media, events, .. } = page;
            for c in ctxs.values_mut() {
                c.media_in.clear();
            }
            for (id, m) in media.iter_mut() {
                let mut ended = false;
                let b = m.quantum(&mut ended);
                if ended {
                    events.push(format!("[\"m\",{},\"ended\"]", id));
                }
                let Some(b) = b else { continue };
                match m.routed {
                    Some(cid) => {
                        if let Some(c) = ctxs.get_mut(&cid) {
                            c.media_in.insert(*id, b);
                        }
                    }
                    None => {
                        if !b.silent {
                            for i in 0..Q {
                                l[i] += b.d[0][i];
                                r[i] += b.d[if b.ch > 1 { 1 } else { 0 }][i];
                            }
                        }
                    }
                }
            }
            for (cid, c) in ctxs.iter_mut() {
                if c.offline || c.state != State::Running {
                    continue;
                }
                let b = c.render_quantum();
                if !b.silent {
                    for i in 0..Q {
                        l[i] += b.d[0][i];
                        r[i] += b.d[if b.ch > 1 { 1 } else { 0 }][i];
                    }
                }
                for n in c.ended.drain(..) {
                    events.push(format!("[\"e\",{},{}]", cid, n));
                }
            }
        }
    }

    /// `quanta` quanta as interleaved signed 16-bit stereo.
    fn render(&mut self, quanta: usize, out: &mut Vec<i16>) {
        for _ in 0..quanta {
            let mut l = [0.0f32; Q];
            let mut r = [0.0f32; Q];
            self.quantum(&mut l, &mut r);
            for i in 0..Q {
                out.push((l[i].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                out.push((r[i].clamp(-1.0, 1.0) * 32767.0).round() as i16);
            }
        }
    }

    /// Whether anything sounds or may: a source scheduled or playing, an element playing, or a
    /// context whose last second was not silent (a tail still ringing).
    fn active(&self) -> bool {
        self.streams.iter().any(|(_, s)| !s.paused) || self.pages.values().any(|p| {
            p.media.values().any(|m| m.playing && m.pcm.is_some()) || p.ctxs.values().any(|c| !c.offline && c.state == State::Running && (c.busy() || c.quiet < RATE as u64))
        })
    }

    /// Every running context's time moved on by `frames` with nothing rendered (nothing was
    /// sounding while it rested).
    fn skip(&mut self, frames: u64) {
        let frames = frames / Q as u64 * Q as u64;
        for p in self.pages.values_mut() {
            for c in p.ctxs.values_mut() {
                if !c.offline && c.state == State::Running {
                    c.frame += frames;
                }
            }
        }
    }

    /// Time as the clock has it now: with no device, sound rendered up to now (two seconds of
    /// it at most at once; what nothing was sounding in is skipped); with the device's thread
    /// resting, the contexts' time brought up to now.
    fn catch_up(&mut self) {
        match self.clock {
            Clock::Manual => {}
            Clock::Thread { parked } => {
                if let Some(since) = parked {
                    // (a rest begins once the device has played out what it held: until then
                    // no time has passed for the contexts)
                    let frames = (Instant::now().saturating_duration_since(since).as_secs_f64() * RATE) as u64 / Q as u64 * Q as u64;
                    if frames > 0 {
                        self.skip(frames);
                        self.clock = Clock::Thread { parked: Some(since + std::time::Duration::from_secs_f64(frames as f64 / RATE)) };
                    }
                }
            }
            Clock::Lazy { origin, done } => {
                let target = (origin.elapsed().as_secs_f64() * RATE) as u64;
                let mut done = done;
                let mut budget = (2.0 * RATE) as u64 / Q as u64;
                let mut sink: Vec<i16> = Vec::new();
                while done + Q as u64 <= target {
                    if !self.active() || budget == 0 {
                        let rest = (target - done) / Q as u64 * Q as u64;
                        self.skip(rest);
                        done += rest;
                        break;
                    }
                    sink.clear();
                    self.render(1, &mut sink);
                    if let Some(cap) = self.capture.as_mut() {
                        if cap.len() < 2 * 60 * RATE as usize {
                            cap.extend_from_slice(&sink);
                        }
                    }
                    done += Q as u64;
                    budget -= 1;
                }
                self.clock = Clock::Lazy { origin, done };
            }
        }
    }
}

/// A new page's number (its sound lives until `drop_page`).
pub fn new_page() -> u32 {
    let mut m = mix();
    let id = m.next_page;
    m.next_page += 1;
    m.pages.insert(id, Page::default());
    id
}

/// The page is gone: its sound stops.
pub fn drop_page(page: u32) {
    let mut m = mix();
    m.pages.remove(&page);
}

/// A fetched file kept for the page's script to take as bytes; its handle.
pub fn bytes_put(page: u32, bytes: Vec<u8>) -> u32 {
    let mut m = mix();
    let Some(p) = m.pages.get_mut(&page) else { return 0 };
    p.next_bytes += 1;
    let h = p.next_bytes;
    p.bytes.push((h, Arc::new(bytes)));
    let mut total: usize = p.bytes.iter().map(|b| b.1.len()).sum();
    while total > BYTES_CAP && p.bytes.len() > 1 {
        total -= p.bytes[0].1.len();
        p.bytes.remove(0);
    }
    h
}

/// A file fetched for an audio element: decoded and made ready. The answer for the page
/// runtime, as JSON: {"ok":1,"duration":..} or {"ok":0,"error":".."}.
pub fn media_data(page: u32, id: u32, bytes: &[u8]) -> String {
    match audiofile::decode(bytes) {
        Ok(pcm) => {
            let (secs, rate, chans) = (pcm.seconds(), pcm.rate, pcm.channels());
            let mut m = mix();
            if let Some(md) = m.pages.get_mut(&page).and_then(|p| p.media.get_mut(&id)) {
                md.pcm = Some(Arc::new(pcm));
                md.pos = md.pos.min(secs * rate);
                md.ended = false;
                md.sinc = None;
            }
            drop(m);
            WAKE.notify_all();
            format!("{{\"ok\":1,\"duration\":{},\"rate\":{},\"channels\":{}}}", secs, rate, chans)
        }
        Err(e) => format!("{{\"ok\":0,\"error\":{}}}", crate::json::Value::Str(e).to_json()),
    }
}

/// One call from the page runtime (client/js/dom.js, the sound part): a line of words, and the
/// bytes that came with it.
pub fn host(page: u32, cmd: &str, data: &[u8]) -> Reply {
    let mut it = cmd.split(' ');
    let op = it.next().unwrap_or("");
    let a: Vec<&str> = it.collect();
    let ok = |b: bool| Reply::Text(if b { "1" } else { "0" }.to_string());
    match op {
        // ---- work done before the mixer is held: decoding, waves, impulse responses
        "dc" => {
            // decode a sound file into buffer a[0] at the context's rate a[1]
            let (bid, to) = (int(&a, 0), num(&a, 1));
            return match audiofile::decode(data) {
                Ok(pcm) => {
                    let pcm = if to >= 3000.0 && to <= 768_000.0 && pcm.rate != to { audiofile::resample(&pcm, to) } else { pcm };
                    let said = format!("{} {} {}", pcm.frames(), pcm.channels(), pcm.rate);
                    let mut m = mix();
                    if let Some(p) = m.pages.get_mut(&page) {
                        p.bufs.insert(bid, Arc::new(pcm));
                    }
                    Reply::Text(said)
                }
                Err(e) => Reply::Text(format!("!{}", e)),
            };
        }
        "pw" => {
            // a periodic wave: a[0] context, a[1] wave, a[2] normalize, then real and imag halves
            let (cid, wid, norm) = (int(&a, 0), int(&a, 1), int(&a, 2) != 0);
            let v = f32s(data);
            let half = v.len() / 2;
            let rate = {
                let m = mix();
                m.pages.get(&page).and_then(|p| p.ctxs.get(&cid)).map(|c| c.rate)
            };
            let Some(rate) = rate else { return ok(false) };
            if half < 2 || half > 16384 {
                return ok(false);
            }
            let w = Arc::new(Wave::new(&v[..half], &v[half..2 * half], rate, norm));
            let mut m = mix();
            if let Some(p) = m.pages.get_mut(&page) {
                p.waves.insert(wid, w);
            }
            return ok(true);
        }
        "md" => {
            // an audio element's file given by the page itself (a data: address, a blob)
            return Reply::Text(media_data(page, int(&a, 0), data));
        }
        _ => {}
    }
    // an oscillator's first wave and a convolver's response are made outside the mixer too
    let mut sine: Option<Arc<Wave>> = None;
    let mut wave: Option<Arc<Wave>> = None;
    let mut kernel: Option<Option<Arc<Kernel>>> = None;
    if op == "nn" && a.get(2) == Some(&"osc") || (op == "na" && a.get(2) == Some(&"type") && a.get(3).map(|t| t.parse::<f64>().is_err()).unwrap_or(false)) {
        let rate = {
            let m = mix();
            m.pages.get(&page).and_then(|p| p.ctxs.get(&int(&a, 0))).map(|c| c.rate)
        };
        if let Some(r) = rate {
            if op == "nn" {
                sine = Some(basic_wave("sine", r));
            } else {
                wave = Some(basic_wave(a.get(3).copied().unwrap_or("sine"), r));
            }
        }
    }
    if op == "na" && a.get(2) == Some(&"kernel") {
        let pcm = {
            let m = mix();
            m.pages.get(&page).and_then(|p| p.bufs.get(&int(&a, 3)).cloned())
        };
        kernel = Some(pcm.map(|p| Arc::new(Kernel::build(&p, int(&a, 4) != 0))));
    }
    if op == "ar" {
        return render_offline(page, int(&a, 0), int(&a, 1));
    }
    let mut m = mix();
    m.catch_up();
    let waking = matches!(m.clock, Clock::Thread { parked: Some(_) });
    let reply = {
        let Some(p) = m.pages.get_mut(&page) else { return Reply::None };
        match op {
            "ac" => {
                let (id, off, ch, len, rate) = (int(&a, 0), int(&a, 1) != 0, int(&a, 2) as usize, int(&a, 3) as usize, num(&a, 4));
                let rate = if off && rate >= 3000.0 && rate <= 768_000.0 { rate } else { RATE };
                // (64 contexts at once; an offline one that has rendered is not counted)
                if id == 0 || p.ctxs.values().filter(|c| !(c.offline && c.state == State::Closed)).count() >= 64 || p.ctxs.contains_key(&id) {
                    ok(false)
                } else {
                    p.ctxs.insert(id, Ctx::new(rate, if off { ch } else { 2 }, off, len));
                    ok(true)
                }
            }
            "at" => match p.ctxs.get(&int(&a, 0)) {
                Some(c) => Reply::Text(format!("{}", c.time())),
                None => Reply::Text("0".to_string()),
            },
            "ax" => {
                let id = int(&a, 0);
                match a.get(1).copied().unwrap_or("") {
                    "close" => {
                        p.ctxs.remove(&id);
                        for md in p.media.values_mut() {
                            if md.routed == Some(id) {
                                md.routed = None;
                            }
                        }
                    }
                    "suspend" => {
                        if let Some(c) = p.ctxs.get_mut(&id) {
                            c.state = State::Suspended;
                        }
                    }
                    _ => {
                        if let Some(c) = p.ctxs.get_mut(&id) {
                            if c.state == State::Suspended {
                                c.state = State::Running;
                            }
                        }
                    }
                }
                ok(true)
            }
            "ev" => {
                let evs = std::mem::take(&mut p.events);
                Reply::Text(format!("[{}]", evs.join(",")))
            }
            // ---- buffers
            "bz" | "bd" => {
                // bz: buffer a[0] exists with a[1] channels of a[2] frames at a[3] Hz
                // bd: channel a[1] of buffer a[0] (a[2] channels, a[3] frames, a[4] Hz) is `data`
                let id = int(&a, 0);
                let (nch, frames, rate, chan) = if op == "bz" { (int(&a, 1) as usize, int(&a, 2) as usize, num(&a, 3), None) } else { (int(&a, 2) as usize, int(&a, 3) as usize, num(&a, 4), Some(int(&a, 1) as usize)) };
                if id == 0 || nch == 0 || nch > 32 || nch * frames > audiofile::MAX_SAMPLES || !(3000.0..=768_000.0).contains(&rate) {
                    ok(false)
                } else {
                    let fits = p.bufs.get(&id).map(|b| b.channels() == nch && b.frames() == frames && b.rate == rate).unwrap_or(false);
                    if !fits {
                        p.bufs.insert(id, Arc::new(Pcm::silent(nch, frames, rate)));
                    }
                    if let (Some(c), Some(arc)) = (chan, p.bufs.get_mut(&id)) {
                        let v = f32s(data);
                        if c < nch && v.len() == frames && arc.ch[c] != v {
                            // a buffer in use keeps the sound it was started with: the new
                            // samples go to a copy
                            Arc::make_mut(arc).ch[c] = v;
                        }
                    }
                    ok(true)
                }
            }
            "bg" => match p.bufs.get(&int(&a, 0)).and_then(|b| b.ch.get(int(&a, 1) as usize)) {
                Some(c) => Reply::Bytes(f32_bytes(c)),
                None => Reply::None,
            },
            "bx" => {
                p.bufs.remove(&int(&a, 0));
                ok(true)
            }
            "yb" | "yt" => {
                let h = int(&a, 0);
                match p.bytes.iter().find(|b| b.0 == h) {
                    Some(b) => {
                        if op == "yb" {
                            Reply::Bytes(b.1.to_vec())
                        } else {
                            Reply::Text(String::from_utf8_lossy(&b.1).into_owned())
                        }
                    }
                    None => Reply::None,
                }
            }
            "yf" => {
                let h = int(&a, 0);
                p.bytes.retain(|b| b.0 != h);
                ok(true)
            }
            // ---- nodes
            "nn" | "nc" | "np" | "nd" | "ns" | "nx" | "nk" | "na" | "pa" | "pg" | "pr" | "ng" | "an" | "gf" => {
                let Page { ctxs, bufs, waves, media, .. } = p;
                let Some(c) = ctxs.get_mut(&int(&a, 0)) else { return Reply::None };
                let node = int(&a, 1);
                match op {
                    "nn" => {
                        let kind = a.get(2).copied().unwrap_or("");
                        let made = c.add(node, kind, num(&a, 3), sine);
                        if made && kind == "media" {
                            if let Some(md) = media.get_mut(&int(&a, 3)) {
                                md.routed = Some(int(&a, 0));
                            }
                        }
                        ok(made)
                    }
                    "nc" => ok(c.connect(node, int(&a, 2) as usize, int(&a, 3), int(&a, 4) as usize, None)),
                    "np" => ok(c.connect(node, int(&a, 2) as usize, int(&a, 3), 0, a.get(4).copied())),
                    "nd" => {
                        let pick = |i: usize| a.get(i).filter(|s| **s != "*").and_then(|s| s.parse::<f64>().ok()).map(|v| v as usize);
                        // the last word: "*" anything, "-" inputs only, else that parameter
                        let prm = a.get(5).copied().filter(|s| *s != "*" && *s != "-");
                        c.disconnect(node, pick(2), pick(3).map(|v| v as u32), pick(4), prm, a.get(5) == Some(&"-"));
                        ok(true)
                    }
                    "ns" => ok(c.start(node, num(&a, 2), opt_num(&a, 3), opt_num(&a, 4))),
                    "nx" => ok(c.stop(node, num(&a, 2))),
                    "nk" => {
                        c.release(node);
                        ok(true)
                    }
                    "na" => {
                        let attr = a.get(2).copied().unwrap_or("");
                        match attr {
                            "type" => match wave {
                                Some(w) => c.set_wave(node, w),
                                None => c.set_num(node, "type", num(&a, 3)),
                            },
                            "wave" => {
                                if let Some(w) = waves.get(&int(&a, 3)) {
                                    c.set_wave(node, w.clone());
                                }
                            }
                            "buffer" => c.set_buffer(node, bufs.get(&int(&a, 3)).cloned()),
                            "kernel" => c.set_kernel(node, kernel.flatten()),
                            "curve" => c.set_curve(node, if int(&a, 3) == 0 { None } else { Some(f32s(data)) }),
                            _ => c.set_num(node, attr, num(&a, 3)),
                        }
                        ok(true)
                    }
                    "pa" => {
                        let name = a.get(2).copied().unwrap_or("");
                        let pop = a.get(3).copied().unwrap_or("");
                        let args: Vec<f64> = a.iter().skip(4).filter_map(|s| s.parse::<f64>().ok()).collect();
                        if args.iter().all(|v| v.is_finite()) {
                            c.automate(node, name, pop, &args, &f32s(data));
                        }
                        ok(true)
                    }
                    "pg" => match c.param_value(node, a.get(2).copied().unwrap_or("")) {
                        Some(v) => Reply::Text(format!("{}", v)),
                        None => Reply::None,
                    },
                    "pr" => {
                        c.set_arate(node, a.get(2).copied().unwrap_or(""), a.get(3) != Some(&"k"));
                        ok(true)
                    }
                    "ng" => Reply::Text(format!("{}", c.reduction(node))),
                    "an" => {
                        let n = (int(&a, 3) as usize).clamp(32, 32768);
                        if a.get(2) == Some(&"f") {
                            Reply::Bytes(f32_bytes(&c.analyser_freq(node, n, num(&a, 4))))
                        } else {
                            Reply::Bytes(f32_bytes(&c.analyser_time(node, n)))
                        }
                    }
                    _ => {
                        let (mag, phase) = c.biquad_response(node, &f32s(data));
                        let mut both = f32_bytes(&mag);
                        both.extend_from_slice(&f32_bytes(&phase));
                        Reply::Bytes(both)
                    }
                }
            }
            // ---- audio elements
            "mn" => {
                let id = int(&a, 0);
                if id != 0 && p.media.len() < 256 {
                    p.media.entry(id).or_insert_with(Media::new);
                }
                ok(true)
            }
            "mc" => {
                let id = int(&a, 0);
                let what = a.get(1).copied().unwrap_or("");
                if what == "drop" {
                    p.media.remove(&id);
                    return ok(true);
                }
                let Some(md) = p.media.get_mut(&id) else { return Reply::None };
                match what {
                    "play" => {
                        if let Some(pcm) = md.pcm.as_ref() {
                            if md.ended || md.pos >= pcm.frames() as f64 {
                                md.pos = 0.0;
                            }
                        }
                        md.ended = false;
                        md.playing = true;
                    }
                    "pause" => md.playing = false,
                    "seek" => {
                        let t = num(&a, 2).max(0.0);
                        let (rate, len) = md.pcm.as_ref().map(|p| (p.rate, p.frames() as f64)).unwrap_or((RATE, 0.0));
                        md.pos = (t * rate).min(len);
                        md.ended = false;
                    }
                    "vol" => {
                        md.volume = (num(&a, 2) as f32).clamp(0.0, 1.0);
                        md.muted = int(&a, 3) != 0;
                    }
                    "rate" => {
                        let r = num(&a, 2);
                        md.rate = if r.is_finite() { r.clamp(0.0625, 16.0) } else { 1.0 };
                    }
                    "loop" => md.looping = int(&a, 2) != 0,
                    "unload" => {
                        md.pcm = None;
                        md.playing = false;
                        md.pos = 0.0;
                        md.ended = false;
                    }
                    _ => {}
                }
                ok(true)
            }
            "mg" => match p.media.get(&int(&a, 0)) {
                Some(md) => {
                    let (rate, len) = md.pcm.as_ref().map(|p| (p.rate, p.frames() as f64)).unwrap_or((RATE, 0.0));
                    Reply::Text(format!("{} {} {} {}", md.pos.min(len) / rate, len / rate, md.playing as u8, md.ended as u8))
                }
                None => Reply::None,
            },
            _ => Reply::None,
        }
    };
    drop(m);
    if waking {
        WAKE.notify_all();
    }
    reply
}

/// An OfflineAudioContext rendered whole into buffer `bid`; the answer: "frames channels rate".
/// The context is taken out of the mixer while it renders, so nothing playing waits for it.
fn render_offline(page: u32, cid: u32, bid: u32) -> Reply {
    let taken = {
        let mut m = mix();
        m.pages.get_mut(&page).and_then(|p| match p.ctxs.get(&cid) {
            Some(c) if c.offline && c.frame == 0 => p.ctxs.remove(&cid),
            _ => None,
        })
    };
    let Some(mut c) = taken else { return Reply::None };
    c.state = State::Running;
    let (len, chans) = (c.length.min(audiofile::MAX_SAMPLES / 2), c.channels);
    let mut pcm = Pcm::silent(chans, len, c.rate);
    let mut at = 0usize;
    while at < len {
        let b = c.render_quantum();
        let n = Q.min(len - at);
        if !b.silent {
            for ch in 0..chans {
                pcm.ch[ch][at..at + n].copy_from_slice(&b.d[if b.ch > ch { ch } else { 0 }][..n]);
            }
        }
        at += n;
    }
    let said = format!("{} {} {}", len, chans, c.rate);
    let mut m = mix();
    if let Some(p) = m.pages.get_mut(&page) {
        for n in c.ended.drain(..) {
            p.events.push(format!("[\"e\",{},{}]", cid, n));
        }
        p.bufs.insert(bid, Arc::new(pcm));
        // its sound is the buffer; the context is kept while a script may still read from
        // its nodes (an analyser's data, a filter's response, where a parameter got to): the
        // last eight rendered, until their scripts let go of them
        c.state = State::Closed;
        p.ctxs.insert(cid, c);
        let mut done: Vec<u32> = p.ctxs.iter().filter(|(_, c)| c.offline && c.state == State::Closed).map(|(id, _)| *id).collect();
        done.sort();
        while done.len() > 8 {
            p.ctxs.remove(&done.remove(0));
        }
    }
    Reply::Text(said)
}

/// A buffer of the page as the engine holds it (the AUDIO check reads renders this way).
pub fn buffer(page: u32, id: u32) -> Option<Arc<Pcm>> {
    mix().pages.get(&page).and_then(|p| p.bufs.get(&id).cloned())
}

// ------------------------------------------------------------------------ a native game's sound

/// A stream for a game that makes its sound at `rate` frames a second: its number.
pub fn stream_open(rate: f64) -> u32 {
    let mut m = mix();
    m.catch_up();
    let id = m.next_page;
    m.next_page += 1;
    m.streams.push((id, Stream::new(rate.clamp(4000.0, 192000.0))));
    WAKE.notify_all();
    id
}

/// Frames handed over that have not played yet. (With no device the clock plays them.)
pub fn stream_queued(id: u32) -> usize {
    let mut m = mix();
    m.catch_up();
    m.streams.iter().find(|(i, _)| *i == id).map(|(_, s)| s.queued()).unwrap_or(0)
}

/// Hand over interleaved stereo frames; at most `most` are kept waiting: how many were taken.
pub fn stream_push(id: u32, s16: &[i16], most: usize) -> usize {
    let mut m = mix();
    m.catch_up();
    let Some((_, s)) = m.streams.iter_mut().find(|(i, _)| *i == id) else { return 0 };
    let n = (s16.len() / 2).min(most.saturating_sub(s.queued()));
    // it ran dry: it goes on from here (not behind the silence)
    let len = s.ch[0].len() as f64;
    if s.pos > len {
        s.pos = len;
    }
    for f in s16[..n * 2].chunks(2) {
        s.ch[0].push(f[0] as f32 / 32768.0);
        s.ch[1].push(f[1] as f32 / 32768.0);
    }
    n
}

pub fn stream_pause(id: u32, on: bool) {
    let mut m = mix();
    m.catch_up();
    if let Some((_, s)) = m.streams.iter_mut().find(|(i, _)| *i == id) {
        s.paused = on;
    }
    WAKE.notify_all();
}

/// 0.0 to 1.0.
pub fn stream_volume(id: u32, v: f32) {
    if let Some((_, s)) = mix().streams.iter_mut().find(|(i, _)| *i == id) {
        s.volume = v.clamp(0.0, 1.0);
    }
}

pub fn stream_close(id: u32) {
    let mut m = mix();
    m.catch_up();
    m.streams.retain(|(i, _)| *i != id);
}

// ------------------------------------------------------------------------ the clock and the device

/// Checks render by hand: nothing moves until `render_manual`.
pub fn manual_clock() {
    mix().clock = Clock::Manual;
}

/// The next `quanta` quanta of the whole mix (interleaved stereo, signed 16-bit).
pub fn render_manual(quanta: usize) -> Vec<i16> {
    let mut out = Vec::with_capacity(quanta * Q * 2);
    mix().render(quanta, &mut out);
    out
}

/// Keep what is rendered without a device (a minute of it at most), for `capture_take`.
pub fn capture_start() {
    mix().capture = Some(Vec::new());
}

pub fn capture_take() -> Vec<i16> {
    let mut m = mix();
    m.catch_up();
    m.capture.take().unwrap_or_default()
}

/// The monitor became the screen, or the panel again: the device is told on its next block.
pub fn route(monitor: bool) {
    mix().monitor = Some(monitor);
    WAKE.notify_all();
}

/// Which of the outputs present (bit 0 HDMI, bit 1 the codec's jack, bit 2 the speaker) the
/// sound goes to: the monitor's own when the monitor is the screen, else the speaker, the jack,
/// HDMI, in that order. None when there is none.
pub fn pick_output(present: u32, monitor: bool) -> Option<u32> {
    let order: [u32; 3] = if monitor { [0, 2, 1] } else { [2, 1, 0] };
    order.iter().copied().find(|b| present & (1 << b) != 0)
}

/// The sound device's calls (hom3os.rs makes them on /dev/hom3/sound; a check stands in for
/// the device with its own).
pub trait Port: Send {
    /// SOUND_INFO: version, outputs present (bit 0 HDMI, 1 the jack, 2 the speaker), rates
    /// (bit 0 48000), channels, frames a period, periods in the ring, flags, reserved.
    fn info(&mut self) -> Option<[u32; 8]>;
    /// SOUND_SET: the output (SOUND_INFO's bit number), the rate, the volume, flags.
    fn set(&mut self, set: [u32; 4]) -> bool;
    /// Interleaved signed 16-bit little-endian stereo; returns when it took some.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize>;
    /// SOUND_STATE: the frames played since the device was opened; None when it does not say.
    fn played(&mut self) -> Option<u64> {
        None
    }
}

const OUT_NAMES: [&str; 3] = ["HDMI", "the jack", "the speaker"];

fn outputs_named(present: u32) -> String {
    let v: Vec<&str> = (0..3).filter(|b| present & (1 << b) != 0).map(|b| OUT_NAMES[b]).collect();
    if v.is_empty() {
        "none".to_string()
    } else {
        v.join(", ")
    }
}

/// How a block's bytes went.
enum Put {
    /// all of it; whether the device made us wait for room
    Went(bool),
    /// there is no output to play on now: the block is dropped
    Dropped,
    /// the device refused twice running
    Refused,
}

/// The device as the mixer uses it: which output the sound leaves by (chosen from what is
/// present and where the screen is, and chosen again when the screen moves or an output goes),
/// and the handing over of each block at the pace the device plays it.
///
/// The pace: the device is kept holding a fixed amount (its ring; at most 4096 frames when it
/// tells how much it has played, so a big ring is no long delay). A run of blocks begins with
/// that much silence less a block, so the first block is neither played late nor rendered
/// ahead in a burst; after each block the mixer waits while the device holds more. What it
/// holds is measured (SOUND_STATE) or, without that, reckoned by the clock and set right
/// whenever a write waits for room (the ring is full then).
pub struct Device<P: Port> {
    port: P,
    monitor: bool,
    /// the output in use (SOUND_INFO's bit number); None while there is none to play on
    out: Option<u32>,
    /// frames the ring holds (0: not said)
    ring: u64,
    looked: Instant,
    /// bytes the device has taken since it was opened
    taken: u64,
    /// whether the device tells how much it has played: None until asked
    tells: Option<bool>,
    /// without that: when this run of blocks began and the frames handed over in it
    since: Instant,
    sent: u64,
    /// frames in the last block handed over
    block: u64,
    bytes: Vec<u8>,
    /// what was said (a check reads it; the device's thread prints it)
    pub said: Vec<String>,
}

impl<P: Port> Device<P> {
    pub fn new(port: P) -> Device<P> {
        let now = Instant::now();
        Device { port, monitor: false, out: None, ring: 0, looked: now, taken: 0, tells: None, since: now, sent: 0, block: (BLOCK * Q) as u64, bytes: Vec::new(), said: Vec::new() }
    }

    pub fn port(&mut self) -> &mut P {
        &mut self.port
    }

    pub fn output(&self) -> Option<u32> {
        self.out
    }

    /// SOUND_INFO, or why the device cannot be used.
    pub fn info(&mut self) -> Result<[u32; 8], String> {
        let Some(info) = self.port.info() else { return Err("SOUND_INFO refused".to_string()) };
        if info[2] & 1 == 0 || info[3] != 2 {
            return Err(format!("no 48000 Hz stereo (rates 0x{:x}, channels {})", info[2], info[3]));
        }
        Ok(info)
    }

    /// Choose the output for where the screen is and tell the device; what changed is said.
    pub fn pick(&mut self) {
        self.choose(false);
    }

    /// `lost`: the device refused the sound on the output in use, so the output is set again
    /// (or another one, or none) whatever it was.
    fn choose(&mut self, lost: bool) {
        self.looked = Instant::now();
        let info = match self.info() {
            Ok(i) => i,
            Err(e) => {
                if self.out.take().is_some() {
                    self.said.push(format!("sound: {}; nothing plays until it is back", e));
                }
                return;
            }
        };
        self.ring = info[4] as u64 * info[5] as u64;
        let want = pick_output(info[1], self.monitor);
        if want == self.out && !lost {
            return;
        }
        let Some(bit) = want else {
            self.out = None;
            self.said.push("sound: no output is present now; nothing plays until one is back".to_string());
            return;
        };
        if !self.port.set([bit, RATE as u32, 65535, 0]) {
            self.out = None;
            self.said.push(format!("sound: SOUND_SET refused for {} (outputs present: {})", OUT_NAMES[bit as usize], outputs_named(info[1])));
            return;
        }
        self.out = Some(bit);
        self.said.push(format!("sound: playing on {} (outputs present: {})", OUT_NAMES[bit as usize], outputs_named(info[1])));
    }

    /// Frames the device is kept holding.
    pub fn full(&self) -> u64 {
        match (self.ring, self.tells) {
            (0, _) => 2048,
            (r, Some(true)) => r.min(4096),
            (r, _) => r.min(RATE as u64),
        }
    }

    /// Seconds of sound the device holds now: measured when it tells, else reckoned.
    fn held(&mut self, now: Instant) -> f64 {
        if self.tells != Some(false) {
            match self.port.played() {
                Some(p) => {
                    self.tells = Some(true);
                    return (self.taken / 4).saturating_sub(p) as f64 / RATE;
                }
                None => self.tells = Some(false),
            }
        }
        self.sent as f64 / RATE - now.saturating_duration_since(self.since).as_secs_f64()
    }

    /// Hand bytes over, all of them: short writes go on; a refusal has the output chosen
    /// again once and the rest goes there.
    fn put(&mut self, bytes: &[u8]) -> Put {
        let mut off = 0;
        let mut again = true;
        let mut waited = false;
        while off < bytes.len() {
            let began = Instant::now();
            let took = self.port.write(&bytes[off..]);
            waited |= began.elapsed().as_micros() >= 1000;
            match took {
                Ok(n) if n > 0 => {
                    let n = n.min(bytes.len() - off);
                    off += n;
                    self.taken += n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                other => {
                    // the output went (a monitor unplugged) or the device refused: choose again
                    // once; a device that refuses twice running is left alone
                    let why = match other {
                        Err(e) => format!("{}", e),
                        _ => "it took nothing".to_string(),
                    };
                    if !again {
                        self.said.push(format!("sound: the device refused the sound again ({})", why));
                        return Put::Refused;
                    }
                    again = false;
                    self.said.push(format!("sound: the device refused the sound ({}); the output is chosen again", why));
                    self.choose(true);
                    if self.out.is_none() {
                        return Put::Dropped;
                    }
                }
            }
        }
        Put::Went(waited)
    }
}

impl<P: Port> Sink for Device<P> {
    fn write(&mut self, s16: &[i16]) -> bool {
        let frames = (s16.len() / 2) as u64;
        if self.out.is_none() {
            // nothing to play on: keep the time ourselves, and look again once a second
            std::thread::sleep(std::time::Duration::from_secs_f64(frames as f64 / RATE));
            if self.looked.elapsed().as_millis() >= 1000 {
                self.pick();
            }
            return true;
        }
        self.block = frames;
        let mut bytes = std::mem::take(&mut self.bytes);
        bytes.clear();
        let now = Instant::now();
        if self.held(now) <= 0.0 {
            // the device has played all it was given: a run begins, with silence to hold its place
            self.since = now;
            self.sent = 0;
            let lead = self.full().saturating_sub(frames);
            bytes.resize(lead as usize * 4, 0);
            self.sent += lead;
        }
        for v in s16 {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let went = self.put(&bytes);
        self.bytes = bytes;
        let waited = match went {
            Put::Went(w) => w,
            Put::Dropped => return true,
            Put::Refused => return false,
        };
        self.sent += frames;
        let now = Instant::now();
        if waited && self.tells == Some(false) && self.ring > 0 {
            // it made us wait for room: its ring is full now
            self.since = now;
            self.sent = self.ring;
        }
        let over = self.held(now) - self.full() as f64 / RATE;
        if over > 0.0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(over.min(1.0)));
        }
        true
    }

    fn route(&mut self, monitor: bool) {
        self.monitor = monitor;
        self.pick();
    }

    fn said(&mut self) -> Vec<String> {
        std::mem::take(&mut self.said)
    }

    /// How far the contexts' time has run ahead of the clock: what the device holds beyond
    /// the silence a run begins with (a block, when the pace is kept).
    fn lead(&mut self) -> f64 {
        let place = self.full().saturating_sub(self.block) as f64 / RATE;
        (self.held(Instant::now()) - place).max(0.0)
    }
}

/// Start the mixer's thread on a device. Returns the line to log.
pub fn start_device<P: Port + 'static>(port: P) -> String {
    let mut dev = Device::new(port);
    let info = match dev.info() {
        Ok(i) => i,
        Err(e) => return format!("sound: /dev/hom3/sound: {}: not used; the pages' sound is made and dropped", e),
    };
    dev.pick();
    let said = dev.said.pop().unwrap_or_else(|| "sound: no output is present yet; one is looked for once a second while something plays".to_string());
    dev.said.clear();
    match start_output(Box::new(dev)) {
        Ok(()) => format!("{}; device 0x{:08x}, ring {} x {} frames, 48000 Hz stereo", said, info[0], info[5], info[4]),
        Err(e) => format!("sound: the mixer's thread did not start ({}); the pages' sound is made and dropped", e),
    }
}

/// The device's thread: renders in blocks and hands them to the sink, which paces it; rests
/// while nothing sounds. When the sink fails the mixer goes on without a device.
pub fn start_output(mut sink: Box<dyn Sink>) -> Result<(), String> {
    {
        let mut m = mix();
        m.catch_up();
        m.clock = Clock::Thread { parked: None };
    }
    let run = move || {
        let mut block: Vec<i16> = Vec::with_capacity(BLOCK * Q * 2);
        loop {
            // the device is asked what it holds, and told where the screen went, with the mixer
            // free: a page's sound calls never wait on the device
            let resting = {
                let m = mix();
                !m.active()
            };
            let lead = if resting { sink.lead().clamp(0.0, 2.0) } else { 0.0 };
            let moved = {
                let mut m = mix();
                if !m.active() {
                    // the contexts' time stands still for as long as it had run ahead of the
                    // clock, then goes on with the clock
                    m.clock = Clock::Thread { parked: Some(Instant::now() + std::time::Duration::from_secs_f64(lead)) };
                    while !m.active() && m.monitor.is_none() {
                        m = match WAKE.wait(m) {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                    }
                    m.catch_up();
                    if m.active() {
                        m.clock = Clock::Thread { parked: None };
                    }
                }
                let moved = m.monitor.take();
                block.clear();
                if moved.is_none() {
                    m.render(BLOCK, &mut block);
                }
                moved
            };
            if let Some(mon) = moved {
                sink.route(mon);
                for line in sink.said() {
                    eprintln!("engine: {}", line);
                }
                continue;
            }
            let went = sink.write(&block);
            for line in sink.said() {
                eprintln!("engine: {}", line);
            }
            if !went {
                let mut m = mix();
                m.clock = Clock::Lazy { origin: Instant::now(), done: 0 };
                eprintln!("engine: sound: the device stopped taking sound; the pages' sound is made and dropped from here on");
                return;
            }
        }
    };
    std::thread::Builder::new().name("sound".to_string()).spawn(run).map(|_| ()).map_err(|e| format!("{}", e))
}
