//! Game packs: one file per game, `<name>.h3game`, the same file whether the app's store, a USB
//! stick or HOM3OS's games screen hands it over. A pack is a ZIP: `game.json` (what it is, how
//! it is played: `Manifest`), the game itself as a WebAssembly module, `data/` (the files it may
//! read), `icon.png`, its licence and, where the licence asks for it, its source. Nothing in a
//! pack runs outside the interpreter (wasm.rs) and a pack asks for nothing beyond what
//! gamerun.rs gives every game. Everything read here is checked: sizes, names, places in the
//! file, and each file's CRC.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

use crate::json::{self, Value};

pub const EXT: &str = ".h3game";
/// What a pack may hold at most.
const MAX_PACK: u64 = 1 << 30;
const MAX_ENTRIES: usize = 4000;
const MAX_JSON: u64 = 64 * 1024;
const MAX_ICON: u64 = 1024 * 1024;
pub const MAX_MODULE: u64 = 64 * 1024 * 1024;
/// A file unpacked into memory (a file stored as it is is read from the pack, whatever its size).
pub const MAX_UNPACKED: u64 = 128 * 1024 * 1024;
/// Memory a game may have, in MiB, whatever its manifest says.
pub const MAX_MEMORY: i64 = 512;

/// The keys a pack's buttons and stick may press, by name, with the number the game sees (the
/// numbers of Linux's input events, which USB keyboards already come in).
pub const KEYS: &[(&str, i32)] = &[
    ("esc", 1), ("1", 2), ("2", 3), ("3", 4), ("4", 5), ("5", 6), ("6", 7), ("7", 8), ("8", 9), ("9", 10), ("0", 11), ("minus", 12), ("equal", 13),
    ("backspace", 14), ("tab", 15), ("q", 16), ("w", 17), ("e", 18), ("r", 19), ("t", 20), ("y", 21), ("u", 22), ("i", 23), ("o", 24), ("p", 25),
    ("bracketleft", 26), ("bracketright", 27), ("enter", 28), ("ctrl", 29), ("a", 30), ("s", 31), ("d", 32), ("f", 33), ("g", 34), ("h", 35), ("j", 36),
    ("k", 37), ("l", 38), ("semicolon", 39), ("quote", 40), ("backquote", 41), ("shift", 42), ("backslash", 43), ("z", 44), ("x", 45), ("c", 46),
    ("v", 47), ("b", 48), ("n", 49), ("m", 50), ("comma", 51), ("period", 52), ("slash", 53), ("alt", 56), ("space", 57), ("f1", 59), ("f2", 60),
    ("f3", 61), ("f4", 62), ("f5", 63), ("f6", 64), ("f7", 65), ("f8", 66), ("f9", 67), ("f10", 68), ("f11", 87), ("f12", 88), ("home", 102),
    ("up", 103), ("pageup", 104), ("left", 105), ("right", 106), ("end", 107), ("down", 108), ("pagedown", 109), ("insert", 110), ("delete", 111),
    ("pause", 119),
];

pub fn key_code(name: &str) -> Option<i32> {
    KEYS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// The character a key types with nothing held (0: none), for games that read text.
pub fn key_char(code: i32, shift: bool) -> i32 {
    const PLAIN: &[(i32, u8, u8)] = &[
        (2, b'1', b'!'), (3, b'2', b'@'), (4, b'3', b'#'), (5, b'4', b'$'), (6, b'5', b'%'), (7, b'6', b'^'), (8, b'7', b'&'), (9, b'8', b'*'),
        (10, b'9', b'('), (11, b'0', b')'), (12, b'-', b'_'), (13, b'=', b'+'), (26, b'[', b'{'), (27, b']', b'}'), (39, b';', b':'), (40, b'\'', b'"'),
        (41, b'`', b'~'), (43, b'\\', b'|'), (51, b',', b'<'), (52, b'.', b'>'), (53, b'/', b'?'), (57, b' ', b' '),
    ];
    if let Some((_, a, b)) = PLAIN.iter().find(|(c, _, _)| *c == code) {
        return if shift { *b as i32 } else { *a as i32 };
    }
    match KEYS.iter().find(|(_, c)| *c == code) {
        Some((n, _)) if n.len() == 1 => {
            let c = n.as_bytes()[0];
            if shift { c.to_ascii_uppercase() as i32 } else { c as i32 }
        }
        _ => 0,
    }
}

/// What a pack says of itself (game.json).
#[derive(Clone, Debug, Default)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub maker: String,
    pub about: String,
    pub licence: String,
    /// where its source is: a folder in the pack, or in words
    pub source: String,
    pub module: String,
    /// MiB it may grow to
    pub memory: i64,
    /// the picture's shape on the screen (0, 0: its pixels are square)
    pub aspect: (i32, i32),
    /// how many times a second it is called
    pub rate: i32,
    /// its sound's frames a second (0: it makes none)
    pub sound: i32,
    /// it takes a mouse's or a finger's movement as looking around
    pub look: bool,
    pub args: Vec<String>,
    pub controls: Vec<String>,
    /// the pad: up, down, left, right (key numbers); the round buttons; the small ones
    pub stick: Option<[i32; 4]>,
    pub buttons: Vec<(String, i32)>,
    pub small: Vec<(String, i32)>,
}

fn clip(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

fn text(v: &Value, k: &str, n: usize) -> String {
    clip(v.sd(k).trim(), n)
}

fn strings(v: &Value, k: &str, most: usize, n: usize) -> Vec<String> {
    v.arr(k).iter().filter_map(|x| if let Value::Str(s) = x { Some(clip(s, n)) } else { None }).take(most).collect()
}

fn keyed(v: &Value, k: &str, most: usize) -> Result<Vec<(String, i32)>, String> {
    let mut out = Vec::new();
    for b in v.arr(k) {
        let Value::Arr(p) = b else { return Err(format!("game.json: {}: not [label, key]", k)) };
        match (p.first(), p.get(1)) {
            (Some(Value::Str(l)), Some(Value::Str(key))) => match key_code(key) {
                Some(c) => out.push((clip(l, 8), c)),
                None => return Err(format!("game.json: {}: no key named {}", k, clip(key, 20))),
            },
            _ => return Err(format!("game.json: {}: not [label, key]", k)),
        }
        if out.len() == most {
            break;
        }
    }
    Ok(out)
}

/// The names Windows keeps for devices: a file or folder of the app's there may not have them, so
/// no game's id is one and nothing is saved under one (the app and HOM3OS share the saves).
pub fn device_name(n: &str) -> bool {
    let b = n.as_bytes();
    matches!(n, "con" | "prn" | "aux" | "nul") || (b.len() == 4 && (n.starts_with("com") || n.starts_with("lpt")) && b[3].is_ascii_digit())
}

/// A game's id: small letters, digits and dashes, 2 to 40 of them (it names the game's folder).
pub fn id_ok(id: &str) -> bool {
    !device_name(id) && (2..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !id.starts_with('-') && !id.ends_with('-')
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Manifest, String> {
        let v = json::parse(bytes).map_err(|e| format!("game.json: {}", e))?;
        if v.int("h3game") != Some(1) {
            return Err("game.json: not a game pack this engine knows (\"h3game\": 1)".to_string());
        }
        let id = v.sd("id").to_string();
        if !id_ok(&id) {
            return Err("game.json: \"id\" is not small letters, digits and dashes".to_string());
        }
        let name = text(&v, "name", 40);
        if name.is_empty() {
            return Err("game.json: no \"name\"".to_string());
        }
        let module = match v.s("module") {
            Some(m) => m.to_string(),
            None => "game.wasm".to_string(),
        };
        let aspect = match v.arr("aspect") {
            [Value::Int(a), Value::Int(b)] if (1..=100).contains(a) && (1..=100).contains(b) => (*a as i32, *b as i32),
            [] => (0, 0),
            _ => return Err("game.json: \"aspect\" is not two numbers from 1 to 100".to_string()),
        };
        let pad = v.get("pad").cloned().unwrap_or(Value::Null);
        let stick = match pad.arr("stick") {
            [] => None,
            [Value::Str(a), Value::Str(b), Value::Str(c), Value::Str(d)] => {
                let mut k = [0i32; 4];
                for (i, n) in [a, b, c, d].iter().enumerate() {
                    k[i] = key_code(n).ok_or(format!("game.json: stick: no key named {}", clip(n, 20)))?;
                }
                Some(k)
            }
            _ => return Err("game.json: \"stick\" is not four keys (up, down, left, right)".to_string()),
        };
        Ok(Manifest {
            id,
            name,
            version: text(&v, "version", 20),
            maker: text(&v, "maker", 80),
            about: text(&v, "about", 600),
            licence: text(&v, "licence", 80),
            source: text(&v, "source", 200),
            module,
            memory: v.int("memory").unwrap_or(64).clamp(1, MAX_MEMORY),
            aspect,
            rate: v.int("rate").unwrap_or(60).clamp(1, 120) as i32,
            sound: match v.int("sound") {
                Some(r) if r > 0 => r.clamp(8000, 48000) as i32,
                _ => 0,
            },
            look: v.truthy("look"),
            args: strings(&v, "args", 32, 200),
            controls: strings(&v, "controls", 16, 100),
            stick,
            buttons: keyed(&pad, "buttons", 6)?,
            small: keyed(&pad, "small", 8)?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    method: u16,
    csize: u64,
    pub size: u64,
    crc: u32,
    head: u64,
}

pub struct Pack {
    pub path: String,
    file: Arc<Mutex<File>>,
    /// the pack file's length
    pub bytes: u64,
    pub entries: Vec<Entry>,
    pub man: Manifest,
}

/// The ZIP CRC, eight bytes at a time.
pub struct Crc {
    v: u32,
    t: Vec<[u32; 256]>,
}

impl Crc {
    pub fn new() -> Crc {
        let mut t = vec![[0u32; 256]; 8];
        for n in 0..256usize {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            t[0][n] = c;
        }
        for k in 1..8 {
            for n in 0..256usize {
                let p = t[k - 1][n];
                t[k][n] = t[0][(p & 0xFF) as usize] ^ (p >> 8);
            }
        }
        Crc { v: 0xFFFF_FFFF, t }
    }

    pub fn add(&mut self, d: &[u8]) {
        let t = &self.t;
        let mut c = self.v;
        let whole = d.len() / 8 * 8;
        for b in d[..whole].chunks(8) {
            let x = c ^ u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            c = t[7][(x & 0xFF) as usize]
                ^ t[6][(x >> 8 & 0xFF) as usize]
                ^ t[5][(x >> 16 & 0xFF) as usize]
                ^ t[4][(x >> 24) as usize]
                ^ t[3][b[4] as usize]
                ^ t[2][b[5] as usize]
                ^ t[1][b[6] as usize]
                ^ t[0][b[7] as usize];
        }
        for b in &d[whole..] {
            c = t[0][((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8);
        }
        self.v = c;
    }

    pub fn done(&self) -> u32 {
        self.v ^ 0xFFFF_FFFF
    }
}

fn u16at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Bytes `at..at+n` of the file.
fn piece(f: &Mutex<File>, at: u64, n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0u8; n];
    piece_into(f, at, &mut b)?;
    Ok(b)
}

fn piece_into(f: &Mutex<File>, at: u64, b: &mut [u8]) -> Result<(), String> {
    let mut g = match f.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    g.seek(SeekFrom::Start(at)).map_err(|e| format!("the pack cannot be read: {}", e))?;
    g.read_exact(b).map_err(|e| format!("the pack cannot be read: {}", e))
}

/// A name inside a pack or a game's own folder: relative, forward slashes, nothing hidden.
pub fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= 200 && !n.starts_with('/') && !n.contains('\\') && n.bytes().all(|b| (0x20..0x7F).contains(&b)) && !n.contains(':') && n.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
}

impl Pack {
    /// Open a pack: its table of files and its game.json, each checked. Nothing else is read yet.
    pub fn open(path: &str) -> Result<Pack, String> {
        let file = File::open(path).map_err(|e| format!("the pack cannot be opened: {}", e))?;
        let bytes = file.metadata().map_err(|e| format!("the pack cannot be read: {}", e))?.len();
        if bytes < 22 || bytes > MAX_PACK {
            return Err("not a game pack (its size)".to_string());
        }
        let file = Mutex::new(file);
        // the end record: in the last 22 bytes, or before a comment
        let tail = (22 + 65535).min(bytes) as usize;
        let t = piece(&file, bytes - tail as u64, tail)?;
        let end = (0..=t.len() - 22).rev().find(|i| t[*i..*i + 4] == *b"PK\x05\x06" && *i + 22 + u16at(&t, *i + 20) as usize == t.len()).ok_or("not a game pack (no ZIP table)")?;
        let count = u16at(&t, end + 10) as usize;
        let (dsize, dat) = (u32at(&t, end + 12) as u64, u32at(&t, end + 16) as u64);
        if u16at(&t, end + 4) != 0 || count != u16at(&t, end + 8) as usize || dat == 0xFFFF_FFFF || dat + dsize > bytes - tail as u64 + end as u64 {
            return Err("a ZIP of a kind not taken (split, or larger than 4 GiB)".to_string());
        }
        if count > MAX_ENTRIES || dsize > 4 * 1024 * 1024 {
            return Err("too many files in the pack".to_string());
        }
        let d = piece(&file, dat, dsize as usize)?;
        let mut entries: Vec<Entry> = Vec::new();
        let mut names = std::collections::HashSet::new();
        let mut p = 0usize;
        for _ in 0..count {
            if p + 46 > d.len() || d[p..p + 4] != *b"PK\x01\x02" {
                return Err("the pack's table of files is damaged".to_string());
            }
            let (flags, method) = (u16at(&d, p + 8), u16at(&d, p + 10));
            let (crc, csize, size) = (u32at(&d, p + 16), u32at(&d, p + 20) as u64, u32at(&d, p + 24) as u64);
            let (nl, xl, cl) = (u16at(&d, p + 28) as usize, u16at(&d, p + 30) as usize, u16at(&d, p + 32) as usize);
            let head = u32at(&d, p + 42) as u64;
            let raw = d.get(p + 46..p + 46 + nl).ok_or("the pack's table of files is damaged")?;
            p += 46 + nl + xl + cl;
            let name = String::from_utf8(raw.to_vec()).map_err(|_| "a file name in the pack that is not plain text")?;
            if name.ends_with('/') && size == 0 {
                continue; // a folder's own entry
            }
            if !name_ok(&name) {
                return Err(format!("a file name a pack may not have: {}", clip(&name, 60)));
            }
            if flags & 1 != 0 || (method != 0 && method != 8) {
                return Err(format!("{}: packed in a way not taken", clip(&name, 60)));
            }
            if size == 0xFFFF_FFFF || csize == 0xFFFF_FFFF || head + 30 + csize > dat || (method == 0 && csize != size) {
                return Err(format!("{}: its place in the pack is wrong", clip(&name, 60)));
            }
            if !names.insert(name.to_ascii_lowercase()) {
                return Err(format!("{}: twice in the pack", clip(&name, 60)));
            }
            entries.push(Entry { name, method, csize, size, crc, head });
        }
        let mut pack = Pack { path: path.to_string(), file: Arc::new(file), bytes, entries, man: Manifest::default() };
        let j = pack.find("game.json").ok_or("not a game pack (no game.json)")?;
        pack.man = Manifest::parse(&pack.read(j, MAX_JSON)?)?;
        let m = pack.find(&pack.man.module).ok_or(format!("the pack has no {}", clip(&pack.man.module, 60)))?;
        if pack.entries[m].size > MAX_MODULE {
            return Err("its game is larger than a game may be".to_string());
        }
        Ok(pack)
    }

    /// An entry's number by its name, capitals or not (games written for DOS and Windows ask in
    /// either).
    pub fn find(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.name == name).or_else(|| self.entries.iter().position(|e| e.name.eq_ignore_ascii_case(name)))
    }

    /// Where an entry's own bytes begin in the pack file.
    fn at(&self, i: usize) -> Result<u64, String> {
        let e = &self.entries[i];
        let h = piece(&self.file, e.head, 30)?;
        if h[0..4] != *b"PK\x03\x04" {
            return Err(format!("{}: its place in the pack is wrong", e.name));
        }
        let at = e.head + 30 + u16at(&h, 26) as u64 + u16at(&h, 28) as u64;
        if at + e.csize > self.bytes {
            return Err(format!("{}: its place in the pack is wrong", e.name));
        }
        Ok(at)
    }

    /// An entry whole, unpacked, its CRC checked. `cap`: the most bytes it may be.
    pub fn read(&self, i: usize, cap: u64) -> Result<Vec<u8>, String> {
        let e = &self.entries[i];
        if e.size > cap {
            return Err(format!("{}: larger than it may be ({} MiB)", e.name, e.size >> 20));
        }
        let raw = piece(&self.file, self.at(i)?, e.csize as usize)?;
        let out = if e.method == 0 {
            raw
        } else {
            let (out, _) = crate::inflate::inflate(&raw, 0, e.size as usize).map_err(|m| format!("{}: damaged ({})", e.name, m))?;
            out
        };
        let mut c = Crc::new();
        c.add(&out);
        if out.len() as u64 != e.size || c.done() != e.crc {
            return Err(format!("{}: damaged (its CRC does not match)", e.name));
        }
        Ok(out)
    }

    /// A stored entry's bytes are read where they are: (the place in the file, how many). None
    /// when it is packed and has to be unpacked whole.
    pub fn place(&self, i: usize) -> Result<Option<(u64, u64)>, String> {
        if self.entries[i].method != 0 {
            return Ok(None);
        }
        Ok(Some((self.at(i)?, self.entries[i].size)))
    }

    /// Bytes of the pack file (a stored entry's).
    pub fn bytes_at(&self, at: u64, out: &mut [u8]) -> Result<(), String> {
        piece_into(&self.file, at, out)
    }

    /// Every file of the pack read and its CRC checked. `stop` is looked at between pieces.
    pub fn verify(&self, stop: &dyn Fn() -> bool) -> Result<(), String> {
        for i in 0..self.entries.len() {
            if stop() {
                return Err("stopped".to_string());
            }
            match self.place(i)? {
                None => {
                    self.read(i, MAX_UNPACKED)?;
                }
                Some((at, n)) => {
                    let mut c = Crc::new();
                    let mut done = 0u64;
                    let mut buf = vec![0u8; 256 * 1024];
                    while done < n {
                        if stop() {
                            return Err("stopped".to_string());
                        }
                        let k = (n - done).min(buf.len() as u64) as usize;
                        self.bytes_at(at + done, &mut buf[..k])?;
                        c.add(&buf[..k]);
                        done += k as u64;
                    }
                    if c.done() != self.entries[i].crc {
                        return Err(format!("{}: damaged (its CRC does not match)", self.entries[i].name));
                    }
                }
            }
        }
        Ok(())
    }

    /// The pack's picture (icon.png), decoded: (width, height, RGBA).
    pub fn icon(&self) -> Option<(usize, usize, Vec<u8>)> {
        let i = self.find("icon.png")?;
        let b = self.read(i, MAX_ICON).ok()?;
        // (its size is in its first bytes: a picture too big is not unpacked at all)
        if b.len() < 24 || u32::from_be_bytes([b[16], b[17], b[18], b[19]]) > 1024 || u32::from_be_bytes([b[20], b[21], b[22], b[23]]) > 1024 {
            return None;
        }
        crate::pngdec::decode(&b).ok()
    }
}

/// A pack's SHA-256 and a copy of it, in one pass: the copy appears under its name only when it
/// is whole. `most`: the bytes it may be; `step` hears how far it is and says whether to go on.
pub fn copy_checked(from: &str, to: &str, most: u64, step: &dyn Fn(u64, u64) -> bool) -> Result<String, String> {
    let pack = Pack::open(from)?;
    if pack.bytes > most {
        return Err(format!("the pack is {} MiB; at most {} MiB are kept on the device", (pack.bytes + (1 << 20) - 1) >> 20, most >> 20));
    }
    let part = format!("{}.part", to);
    let run = || -> Result<String, String> {
        let mut out = File::create(&part).map_err(|e| format!("it cannot be kept: {}", e))?;
        let mut h = crate::sha2::Hasher::new(crate::sha2::Alg::Sha256);
        let mut buf = vec![0u8; 256 * 1024];
        let mut done = 0u64;
        while done < pack.bytes {
            if !step(done, pack.bytes) {
                return Err("stopped".to_string());
            }
            let k = (pack.bytes - done).min(buf.len() as u64) as usize;
            pack.bytes_at(done, &mut buf[..k])?;
            h.update(&buf[..k]);
            out.write_all(&buf[..k]).map_err(|e| format!("it cannot be kept: {}", e))?;
            done += k as u64;
        }
        out.flush().map_err(|e| format!("it cannot be kept: {}", e))?;
        drop(out);
        // what was written is what is checked
        let copy = Pack::open(&part)?;
        copy.verify(&|| !step(copy.bytes, copy.bytes))?;
        std::fs::rename(&part, to).map_err(|e| format!("it cannot be kept: {}", e))?;
        Ok(crate::sha2::hex(&h.digest()))
    };
    let r = run();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// The packs in a folder (not in its sub-folders), by file name: opened, or why not.
pub fn list(dir: &str) -> Vec<(String, Result<Pack, String>)> {
    let mut names: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.filter_map(|e| e.ok()) {
            let n = e.file_name().to_string_lossy().to_string();
            // (a Mac leaves "._name" beside every file it copies to a stick)
            if n.to_ascii_lowercase().ends_with(EXT) && !n.starts_with('.') {
                names.push(n);
            }
            if names.len() >= 200 {
                break;
            }
        }
    }
    names.sort();
    names.into_iter().map(|n| (n.clone(), Pack::open(&format!("{}/{}", dir, n)))).collect()
}
