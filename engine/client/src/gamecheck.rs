//! `hom3nfe gamescheck FIXTURES/games`: the interpreter held to V8's answers (wasm.txt) and fed
//! damaged modules; packs read, and refused when they are not right; the checks' own game
//! (contract.c) played on its thread through everything a pack may call; the GAMES screen driven
//! by taps, fingers, keys and the mouse, laid out for every kind of screen. A folder in the
//! system's temporary place stands in for the device and for a USB stick.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::{Client, Touch};
use crate::gamemenu::{Games, Scale};
use crate::gamepack::{self, Crc, Pack};
use crate::gamerun::{self, Run, State};
use crate::gfx;
use crate::sha2;
use crate::sound;
use crate::wasm::{FuncType, Host, Instance, Module, Trap, Ty};

pub struct T {
    pub n: usize,
    pub bad: Vec<String>,
}

impl T {
    fn new() -> T {
        T { n: 0, bad: Vec::new() }
    }
    fn ok(&mut self, cond: bool, what: &str) {
        self.n += 1;
        if !cond {
            self.bad.push(what.to_string());
        }
    }
}

/// A host that gives a module one function that answers nothing (and now and then calls the
/// module back).
struct Bare(u32);

impl Host for Bare {
    fn resolve(&mut self, _m: &str, _n: &str, _t: &FuncType) -> Option<u32> {
        Some(0)
    }
    fn call(&mut self, inst: &mut Instance, _id: u32, args: &[u64], res: &mut [u64]) -> Result<(), Trap> {
        self.0 += 1;
        if self.0 % 7 == 0 && self.0 < 500 {
            let mut fs: Vec<u32> = inst.module.exports.values().filter(|(k, _)| *k == 0).map(|(_, f)| *f).collect();
            fs.sort();
            if let Some(f) = fs.get(self.0 as usize % fs.len().max(1)) {
                let np = inst.module.func_type(*f).map(|t| t.params.len()).unwrap_or(0);
                let _ = inst.call_index(self, *f, &vec![3; np]);
            }
        }
        for r in res.iter_mut() {
            *r = args.first().copied().unwrap_or(5);
        }
        Ok(())
    }
}

fn h2() -> Bare {
    Bare(1000)
}

fn is_nan(v: u64, wide: bool) -> bool {
    if wide {
        f64::from_bits(v).is_nan()
    } else {
        f32::from_bits(v as u32).is_nan()
    }
}

/// The interpreter against V8: (checks, failures, what was compared).
pub fn wasm(dir: &str) -> (T, String) {
    let mut t = T::new();
    let Ok(text) = std::fs::read_to_string(format!("{}/wasm.txt", dir)) else {
        t.ok(false, "wasm.txt could not be read");
        return (t, String::new());
    };
    let load = |f: &str| -> Result<Instance, String> {
        let b = std::fs::read(format!("{}/{}", dir, f)).map_err(|e| format!("{}: {}", f, e))?;
        Instance::new(Arc::new(Module::parse(&b)?), &mut Bare(1000), 64, Arc::new(AtomicBool::new(false)))
    };
    let mut values: Vec<(String, Vec<u64>)> = Vec::new();
    let mut insts: Vec<(String, Instance)> = Vec::new();
    let (mut answers, mut ops, mut calls) = (0usize, 0usize, 0usize);
    let mut h = Bare(1000);
    for l in text.lines() {
        let w: Vec<&str> = l.split(' ').collect();
        let file = match w[0] {
            "values" => {
                values.push((w[1].to_string(), w[2].split(',').filter_map(|x| x.parse::<u64>().ok()).collect()));
                continue;
            }
            "op" => "ops.wasm",
            "call" => w[1],
            _ => continue,
        };
        if !insts.iter().any(|(f, _)| f == file) {
            match load(file) {
                Ok(i) => insts.push((file.to_string(), i)),
                Err(e) => {
                    t.ok(false, &format!("{} does not load: {}", file, e));
                    return (t, String::new());
                }
            }
        }
        let Some((_, inst)) = insts.iter_mut().find(|(f, _)| f == file) else { continue };
        if w[0] == "op" {
            let of = |k: &str| values.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
            let ps: Vec<Vec<u64>> = w[2].split(',').map(|k| of(k)).collect();
            let mut out = String::new();
            let mut n = 0;
            let mut one = |inst: &mut Instance, args: &[u64]| {
                if n > 0 {
                    out.push('\n');
                }
                n += 1;
                match inst.call(&mut h, w[1], args) {
                    Ok(r) if w[4] == "float" && is_nan(r[0], w[3] == "f64") => out.push_str("nan"),
                    Ok(r) => out.push_str(&r[0].to_string()),
                    Err(_) => out.push_str("trap"),
                }
            };
            for a in &ps[0] {
                match ps.get(1) {
                    Some(b) => {
                        for b in b {
                            one(inst, &[*a, *b]);
                        }
                    }
                    None => one(inst, &[*a]),
                }
            }
            ops += 1;
            answers += n;
            let got = sha2::hex(&sha2::hash(sha2::Alg::Sha256, out.as_bytes()));
            t.ok(n.to_string() == w[5] && got.starts_with(w[6]), &format!("instruction {} ({} -> {}) answers otherwise than V8", w[1], w[2], w[3]));
        } else {
            let args: Vec<u64> = w[3].split(',').filter_map(|x| x.parse::<i64>().ok()).map(|x| x as u64).collect();
            let got = match inst.call(&mut h, w[2], &args) {
                Ok(r) => r.first().map(|v| v.to_string()).unwrap_or_default(),
                Err(_) => "trap".to_string(),
            };
            calls += 1;
            t.ok(got == w[4], &format!("{} {}({}) is {}, V8 says {}", file, w[2], w[3], got, w[4]));
        }
    }
    // programs made at random, every answer and the memory afterwards
    let mut programs = 0usize;
    let bin = std::fs::read(format!("{}/random.bin", dir)).unwrap_or_default();
    let mut at = 0usize;
    for l in text.lines().filter(|l| l.starts_with("random ")) {
        let w: Vec<&str> = l.split(' ').collect();
        let Some(h) = bin.get(at..at + 8) else {
            t.ok(false, "random.bin is short");
            break;
        };
        let (seed, n) = (u32::from_le_bytes([h[0], h[1], h[2], h[3]]), u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize);
        let body = bin.get(at + 8..at + 8 + n).unwrap_or(&[]);
        at += 8 + n;
        let r = Module::parse(body).and_then(|m| Instance::new(Arc::new(m), &mut Bare(1000), 64, Arc::new(AtomicBool::new(false))));
        let mut inst = match r {
            Ok(i) => i,
            Err(e) => {
                t.ok(w[2] == "refused", &format!("random program {} does not load: {}", seed, e));
                continue;
            }
        };
        t.ok(seed.to_string() == w[1] && w[2] != "refused", &format!("random program {} loads here, V8 refuses it", seed));
        let sets: [[u64; 4]; 4] = [[0, 0, 0, 0], [1, 2, 3, 4], [0xFFFF_FFFF, 0x7FFF_FFFF, 0x8000_0000, 5], [12345678, 0x3F80_0000, 0xC049_0FDB, 99]];
        let mut all: Vec<String> = Vec::new();
        let mut k = 0;
        while let Some(f) = inst.module.export_func(&format!("f{}", k)) {
            let Some(ty) = inst.module.func_type(f).cloned() else { break };
            for a in &sets {
                let args: Vec<u64> = ty.params.iter().enumerate().map(|(i, p)| match p {
                    Ty::I32 | Ty::F32 => a[i],
                    Ty::I64 => a[i].wrapping_mul(0x1_0000_0001),
                    _ => (a[i] as f64 / 7.0).to_bits(),
                }).collect();
                all.push(match inst.call_index(&mut h2(), f, &args) {
                    Ok(r) => r.iter().zip(ty.results.iter()).map(|(v, t)| if (*t == Ty::F32 || *t == Ty::F64) && is_nan(*v, *t == Ty::F64) { "nan".to_string() } else { v.to_string() }).collect::<Vec<String>>().join(","),
                    Err(_) => "trap".to_string(),
                });
            }
            k += 1;
        }
        let sha = |b: &[u8]| sha2::hex(&sha2::hash(sha2::Alg::Sha256, b));
        t.ok(sha(all.join(";").as_bytes()).starts_with(w[2]) && sha(&inst.mem).starts_with(w[3]), &format!("random program {} answers otherwise than V8", seed));
        programs += 1;
    }
    // damaged modules: refused, or run to an answer or a trap; never a fault of the engine's
    let seeds: Vec<Vec<u8>> = ["ops.wasm", "ctl.wasm", "cprog_O0.wasm", "cprog_O2.wasm", "contract.wasm"].iter().filter_map(|f| std::fs::read(format!("{}/{}", dir, f)).ok()).collect();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let (mut n, mut ran, mut faults) = (0, 0, 0);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let t0 = Instant::now();
    while n < 4000 && t0.elapsed().as_secs() < 20 && !seeds.is_empty() {
        let mut b = seeds[(rnd() % seeds.len() as u64) as usize].clone();
        for _ in 0..1 + rnd() % 4 {
            let i = (rnd() % b.len() as u64) as usize;
            match rnd() % 4 {
                0 => b[i] = rnd() as u8,
                1 => b[i] ^= 1 << (rnd() % 8),
                2 => {
                    b.remove(i);
                }
                _ => b.insert(i, rnd() as u8),
            }
        }
        n += 1;
        let r = std::panic::catch_unwind(move || {
            let Ok(m) = Module::parse(&b) else { return false };
            let mut h = Bare(0);
            // (asked to stop from the start: a loop that never ends is left at its first look)
            let Ok(mut inst) = Instance::new(Arc::new(m), &mut h, 64, Arc::new(AtomicBool::new(true))) else { return false };
            let mut fs: Vec<u32> = inst.module.exports.values().filter(|(k, _)| *k == 0).map(|(_, f)| *f).collect();
            fs.sort();
            for f in fs {
                let np = inst.module.func_type(f).map(|t| t.params.len()).unwrap_or(0);
                for v in [0u64, 5, u32::MAX as u64] {
                    let _ = inst.call_index(&mut h, f, &vec![v; np]);
                }
            }
            true
        });
        match r {
            Ok(true) => ran += 1,
            Ok(false) => {}
            Err(_) => faults += 1,
        }
    }
    std::panic::set_hook(hook);
    t.ok(faults == 0 && n > 500, &format!("{} of {} damaged modules caused a fault in the engine", faults, n));
    // a module that never comes back is stopped from outside
    let stop = Arc::new(AtomicBool::new(false));
    let spin = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x07\x08\x01\x04spin\0\0\x0a\x09\x01\x07\0\x03\x40\x0c\0\x0b\x0b";
    match Module::parse(spin).and_then(|m| Instance::new(Arc::new(m), &mut Bare(0), 1, stop.clone())) {
        Ok(mut inst) => {
            let s2 = stop.clone();
            let th = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                s2.store(true, Ordering::Relaxed);
            });
            let t1 = Instant::now();
            let r = inst.call(&mut Bare(0), "spin", &[]);
            t.ok(r.is_err() && t1.elapsed().as_millis() < 3000, "a loop that never ends was not stopped");
            let _ = th.join();
        }
        Err(e) => t.ok(false, &format!("the loop for ever does not load: {}", e)),
    }
    (t, format!("{} answers of {} instructions, {} calls and {} random programs against V8's; {} damaged modules, {} of them ran, no fault", answers, ops, calls, programs, n, ran))
}

// ------------------------------------------------------------------------- packs

const PACKED: [u8; 28] = [243, 240, 247, 53, 86, 40, 72, 76, 206, 46, 86, 200, 44, 41, 86, 72, 203, 204, 73, 45, 230, 242, 24, 21, 28, 76, 130, 0];

/// A ZIP of files: (name, content, its raw DEFLATE when it is packed).
fn zip(files: &[(&str, Vec<u8>, Option<Vec<u8>>)]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut dir: Vec<u8> = Vec::new();
    for (name, data, packed) in files {
        let mut c = Crc::new();
        c.add(data);
        let body = packed.as_ref().unwrap_or(data);
        let at = out.len() as u32;
        let mut common: Vec<u8> = Vec::new();
        common.extend_from_slice(&[20, 0, 0, 0, if packed.is_some() { 8 } else { 0 }, 0, 0, 0, 0x21, 0x5B]);
        common.extend_from_slice(&c.done().to_le_bytes());
        common.extend_from_slice(&(body.len() as u32).to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&[0, 0]);
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&common);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(body);
        dir.extend_from_slice(b"PK\x01\x02\x14\0");
        dir.extend_from_slice(&common);
        dir.extend_from_slice(&[0; 10]);
        dir.extend_from_slice(&at.to_le_bytes());
        dir.extend_from_slice(name.as_bytes());
    }
    let (at, n) = (out.len() as u32, files.len() as u16);
    out.extend_from_slice(&dir);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

fn about(id: &str, name: &str, more: &str) -> Vec<u8> {
    format!("{{\"h3game\": 1, \"id\": \"{}\", \"name\": \"{}\", \"version\": \"1.0\", \"maker\": \"the checks\", \"memory\": 2{}}}", id, name, more).into_bytes()
}

const PAD: &str = ", \"args\": [\"one\", \"two words\"], \"sound\": 22050, \"pad\": {\"stick\": [\"up\", \"down\", \"left\", \"right\"], \"buttons\": [[\"FIRE\", \"ctrl\"], [\"USE\", \"space\"]], \"small\": [[\"MENU\", \"esc\"], [\"OK\", \"enter\"]]}";

fn contract(dir: &str, id: &str, more: &str) -> Vec<u8> {
    let wasm = std::fs::read(format!("{}/contract.wasm", dir)).unwrap_or_default();
    let text = "HOM3 packs its files\n".repeat(20).into_bytes();
    zip(&[
        ("game.json", about(id, "Contract", more), None),
        ("game.wasm", wasm, None),
        ("data/hello.txt", b"HOM3 reads its files\n".to_vec(), None),
        ("data/Packed.txt", text, Some(PACKED.to_vec())),
        ("data/deep/in/HERE.DAT", b"abc".to_vec(), None),
    ])
}

/// A folder of the check's own, empty.
fn scratch(what: &str) -> String {
    let d = std::env::temp_dir().join(format!("hom3-games-check-{}-{}", std::process::id(), what));
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::create_dir_all(&d);
    d.to_string_lossy().to_string()
}

pub fn packs(dir: &str) -> T {
    let mut t = T::new();
    let d = scratch("packs");
    let good = contract(dir, "contract", PAD);
    let write = |n: &str, b: &[u8]| -> String {
        let p = format!("{}/{}", d, n);
        let _ = std::fs::write(&p, b);
        p
    };
    match Pack::open(&write("good.h3game", &good)) {
        Ok(p) => {
            t.ok(p.man.id == "contract" && p.man.name == "Contract" && p.man.memory == 2 && p.man.rate == 60, "a good pack's game.json is read");
            t.ok(p.man.stick == Some([103, 108, 105, 106]) && p.man.buttons == vec![("FIRE".to_string(), 29), ("USE".to_string(), 57)] && p.man.small.len() == 2, "its pad is read");
            t.ok(p.verify(&|| false).is_ok(), "a good pack's files check");
            let i = p.find("DATA/packed.TXT").unwrap_or(0);
            t.ok(p.read(i, 1000).map(|b| b.len() == 420).unwrap_or(false) && p.read(i, 100).is_err(), "a packed file is unpacked, and not beyond what it may be");
        }
        Err(e) => t.ok(false, &format!("a good pack does not open: {}", e)),
    }
    // the wrong ones: each is refused, and says why
    let refused = |b: &[u8], why: &str| -> Result<(), String> {
        match Pack::open(&write("bad.h3game", b)).and_then(|p| p.verify(&|| false).map(|_| ())) {
            Err(e) if e.contains(why) => Ok(()),
            Err(e) => Err(format!("refused, but as \"{}\"", e)),
            Ok(_) => Err("it opened".to_string()),
        }
    };
    let wasm = std::fs::read(format!("{}/contract.wasm", dir)).unwrap_or_default();
    let with = |name: &str| zip(&[("game.json", about("x1", "X", ""), None), ("game.wasm", wasm.clone(), None), (name, b"abc".to_vec(), None)]);
    let j = |s: &str| zip(&[("game.json", s.as_bytes().to_vec(), None), ("game.wasm", wasm.clone(), None)]);
    let mut torn = good.clone();
    if let Some(at) = torn.windows(5).position(|w| w == b"reads") {
        torn[at] ^= 1;
    }
    let mut packed_torn = good.clone();
    if let Some(at) = packed_torn.windows(PACKED.len()).position(|w| w == PACKED) {
        packed_torn[at + 20] ^= 0x10;
    }
    let mut far = good.clone();
    let n = far.len();
    far[n - 6..n - 2].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("a text file", b"this is not a pack at all, only some text in a file".to_vec(), "not a game pack"),
        ("a pack cut short", good[..good.len() - 30].to_vec(), "not a game pack"),
        ("a file changed in it", torn, "CRC"),
        ("a packed file changed in it", packed_torn, "damaged"),
        ("a table that is elsewhere", far, "not taken"),
        ("a name that climbs out", with("data/../../etc/passwd"), "may not have"),
        ("a name from the root", with("/etc/passwd"), "may not have"),
        ("a name with a back slash", with("data\\x"), "may not have"),
        ("a name twice", with("GAME.JSON"), "twice"),
        ("no game.json", zip(&[("game.wasm", wasm.clone(), None)]), "no game.json"),
        ("no game", zip(&[("game.json", about("x1", "X", ""), None)]), "no game.wasm"),
        ("another version", j("{\"h3game\": 2, \"id\": \"x1\", \"name\": \"X\"}"), "h3game"),
        ("an id with a slash", j("{\"h3game\": 1, \"id\": \"../x\", \"name\": \"X\"}"), "\"id\""),
        ("no name", j("{\"h3game\": 1, \"id\": \"x1\"}"), "\"name\""),
        ("an id Windows keeps for a device", j("{\"h3game\": 1, \"id\": \"com1\", \"name\": \"X\"}"), "\"id\""),
        ("a key that is not one", j("{\"h3game\": 1, \"id\": \"x1\", \"name\": \"X\", \"pad\": {\"buttons\": [[\"A\", \"any\"]]}}"), "no key named any"),
        ("not JSON", j("{\"h3game\": 1,"), "game.json"),
    ];
    for (what, b, why) in &cases {
        if let Err(e) = refused(b, why) {
            t.ok(false, &format!("{}: {}", what, e));
        } else {
            t.ok(true, what);
        }
    }
    // damaged at random: an answer every time
    let mut seed = 88172645463325252u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut faults = 0;
    for _ in 0..1500 {
        let mut b = good.clone();
        // (mostly in the tables: the last 400 bytes, or a file's own head)
        for _ in 0..1 + rnd() % 3 {
            let n = b.len() as u64;
            let i = if rnd() % 3 == 0 { rnd() % n } else { n - 1 - rnd() % 400.min(n) } as usize;
            b[i] = rnd() as u8;
        }
        let p = write("mut.h3game", &b);
        let r = std::panic::catch_unwind(|| {
            let _ = Pack::open(&p).and_then(|p| p.verify(&|| false));
        });
        if r.is_err() {
            faults += 1;
        }
    }
    t.ok(faults == 0, "a damaged pack caused a fault in the engine");
    // kept on the device: a copy under its name only when it is whole and right
    let to = format!("{}/kept.h3game", d);
    let sha = sha2::hex(&sha2::hash(sha2::Alg::Sha256, &good));
    t.ok(gamepack::copy_checked(&write("good.h3game", &good), &to, 1 << 20, &|_, _| true) == Ok(sha) && std::fs::read(&to).map(|b| b == good).unwrap_or(false), "a pack is copied, its SHA-256 told");
    let _ = std::fs::remove_file(&to);
    let big = gamepack::copy_checked(&format!("{}/good.h3game", d), &to, 1000, &|_, _| true);
    let mut torn = good.clone();
    let at = torn.windows(5).position(|w| w == b"reads").unwrap_or(0);
    torn[at] ^= 1;
    let bad = gamepack::copy_checked(&write("torn.h3game", &torn), &to, 1 << 20, &|_, _| true);
    t.ok(big.is_err() && bad.is_err() && !std::path::Path::new(&to).exists() && !std::path::Path::new(&format!("{}.part", to)).exists(), "one that is too big or damaged leaves nothing behind");
    // the CRC against the plain way of counting it
    let data: Vec<u8> = (0..10_007u32).map(|i| (i * i >> 3) as u8).collect();
    let mut c = Crc::new();
    c.add(&data[..77]);
    c.add(&data[77..]);
    t.ok(c.done() == gfx::crc32(&data), "the CRC in pieces");
    let _ = std::fs::remove_dir_all(&d);
    t
}

// ------------------------------------------------------------------------- a game running

/// Wait until something is so (3 s at most).
fn wait(cond: &mut dyn FnMut() -> bool) -> bool {
    let t0 = Instant::now();
    while t0.elapsed().as_millis() < 3000 {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

/// What the checks' game shows: its words (24 bits each).
fn words(run: &Run) -> Vec<u32> {
    let mut px = Vec::new();
    match run.picture(0, &mut px) {
        Some(_) => px,
        None => vec![0; 64 * 48],
    }
}

/// The newest events it heard, the newest first.
fn heard(w: &[u32]) -> Vec<[i32; 4]> {
    (0..12)
        .map(|i| {
            let (a, b) = (w[16 + 2 * i], w[17 + 2 * i]);
            let s12 = |v: u32| if v & 0x800 != 0 { v as i32 - 0x1000 } else { v as i32 };
            [(a >> 16) as i32, (a & 0xFFFF) as u16 as i16 as i32, s12(b >> 12 & 0xFFF), s12(b & 0xFFF)]
        })
        .collect()
}

pub fn play(dir: &str) -> T {
    let mut t = T::new();
    sound::manual_clock();
    let d = scratch("play");
    let path = format!("{}/contract.h3game", d);
    let _ = std::fs::write(&path, contract(dir, "contract", PAD));
    let saves = format!("{}/saves", d);
    let start = |saves: &str| Pack::open(&path).and_then(|p| Run::start(p, saves.to_string(), true));
    let mut run = match start(&saves) {
        Ok(r) => r,
        Err(e) => {
            t.ok(false, &format!("the checks' game does not start: {}", e));
            return t;
        }
    };
    t.ok(wait(&mut || words(&run)[0] > 2), &format!("the game runs ({:?})", run.state()));
    let w = words(&run);
    t.ok(w[1] == 25 && w[2] == 0, &format!("what it asked of the engine: {} right, {} wrong (the first: number {})", w[1], w[2], w[3]));
    t.ok(w[100] == 100u32.wrapping_mul(2654435761) >> 8, "its picture comes out as it drew it");
    // what it saved is in its own folder, under plain names, and nothing else is
    let mut files: Vec<String> = std::fs::read_dir(&saves).map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
    files.sort();
    t.ok(files == ["slot+one.sav"] && std::fs::read(format!("{}/slot+one.sav", saves)).map(|b| b == b"1ab456").unwrap_or(false), &format!("its folder holds what it saved ({:?})", files));
    // events, in their order
    run.event([gamerun::KEY_DOWN, 30, 97, 0]);
    run.event([gamerun::KEY_UP, 30, 0, 0]);
    run.event([gamerun::BUTTON, 2, 1, 0]);
    t.ok(wait(&mut || words(&run)[4] >= 3), "it hears events");
    let h = heard(&words(&run));
    t.ok(h[0] == [4, 2, 1, 0] && h[1] == [2, 30, 0, 0] && h[2] == [1, 30, 97, 0], &format!("in the order they came ({:?})", &h[..3]));
    // movement adds up while the game is busy; held, its clock stands still
    run.pause(true);
    std::thread::sleep(Duration::from_millis(60));
    let before = words(&run);
    for _ in 0..50 {
        run.event([gamerun::LOOK, 3, -2, 0]);
    }
    std::thread::sleep(Duration::from_millis(400));
    t.ok(words(&run)[0] == before[0], "held, it does not run");
    run.pause(false);
    t.ok(wait(&mut || words(&run)[4] >= 4), "it goes on");
    let after = words(&run);
    t.ok(heard(&after)[0] == [3, 150, -100, 0] && after[4] == before[4] + 1, &format!("movement meanwhile is told once, whole ({:?})", heard(&after)[0]));
    t.ok(after[5].wrapping_sub(before[5]) < 300, &format!("its clock left the held time out ({} ms went by)", after[5].wrapping_sub(before[5])));
    // leaving a frame from deep inside: the next one starts with its stack where it was
    let sp = words(&run)[6];
    for _ in 0..3 {
        run.event([gamerun::KEY_DOWN, 38, 0, 0]);
        run.event([gamerun::KEY_UP, 38, 0, 0]);
        let n = words(&run)[4];
        wait(&mut || words(&run)[4] >= n + 2);
    }
    let n = words(&run)[0];
    t.ok(wait(&mut || words(&run)[0] > n + 3) && words(&run)[6] == sp && run.state() == State::Running, "a frame left from deep inside, and the game goes on");
    // its sound: a square wave of 441 Hz, half as loud on the right
    run.event([gamerun::KEY_DOWN, 49, 0, 0]);
    let mut mix: Vec<i16> = Vec::new();
    for _ in 0..60 {
        mix.extend(sound::render_manual(4));
        std::thread::sleep(Duration::from_millis(9));
    }
    let left: Vec<i16> = mix.chunks(2).map(|f| f[0]).collect();
    let (a, b) = (mix.chunks(2).map(|f| f[0] as i32).max().unwrap_or(0), mix.chunks(2).map(|f| f[1] as i32).max().unwrap_or(0));
    t.ok((7000..11500).contains(&a) && (a / 2 - b).abs() < 200, &format!("its sound comes out ({} left, {} right at most)", a, b));
    let from = left.len() / 2;
    let ups = left[from..].windows(2).filter(|w| w[0] <= 0 && w[1] > 0).count();
    let want = (left.len() - from) as f64 / 48000.0 * 441.0;
    t.ok((ups as f64 - want).abs() <= want * 0.25 + 2.0, &format!("at its pitch ({} waves, {:.0} expected)", ups, want));
    // speed is measured
    std::thread::sleep(Duration::from_millis(1100));
    let (fps, mean, worst) = run.speed();
    t.ok(fps > 20 && mean > 0.0 && worst >= 0.0, &format!("its speed is measured ({} pictures a second, {:.3} ms)", fps, mean));
    // it ends when it says so
    run.event([gamerun::KEY_DOWN, 45, 0, 0]);
    t.ok(wait(&mut || run.state() == State::Ended(7)), &format!("it ends with its code ({:?})", run.state()));
    run.close();
    // faults of the game's own: said, and only the game stops
    for (key, why) in [(20, "unreachable"), (24, "out of bounds")] {
        if let Ok(mut r) = start(&saves) {
            wait(&mut || words(&r)[0] > 1);
            r.event([gamerun::KEY_DOWN, key, 0, 0]);
            t.ok(wait(&mut || matches!(r.state(), State::Failed(w) if w.contains(why))), &format!("a fault of the game's is said ({:?})", r.state()));
            r.close();
        }
    }
    if let Ok(mut r) = start(&saves) {
        wait(&mut || words(&r)[0] > 1);
        r.event([gamerun::KEY_DOWN, 19, 0, 0]);
        let n = words(&r)[0];
        t.ok(wait(&mut || words(&r)[0] > n + 3), "a file number that is none is answered, not a fault");
        // one that hangs is still closed at once
        r.event([gamerun::KEY_DOWN, 35, 0, 0]);
        std::thread::sleep(Duration::from_millis(150));
        let t0 = Instant::now();
        r.close();
        t.ok(t0.elapsed().as_millis() < 2000, &format!("a game that hangs is closed ({} ms)", t0.elapsed().as_millis()));
    }
    // games that are not right: refused with the reason
    let wasm = std::fs::read(format!("{}/ctl.wasm", dir)).unwrap_or_default();
    let ops = std::fs::read(format!("{}/ops.wasm", dir)).unwrap_or_default();
    let mut asks = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x02\x0a\x01\x03env\x02go\0\0".to_vec();
    asks.extend_from_slice(b"\x03\x02\x01\0\x05\x03\x01\0\x01\x07\x1f\x03\x06memory\x02\0\x07h3_init\0\x01\x08h3_frame\0\x01\x0a\x04\x01\x02\0\x0b");
    for (what, m, why) in [("no h3_init", wasm, "h3_init"), ("no memory", ops, "h3_init"), ("not a module", b"MZ this is no module".to_vec(), "not one that runs here"), ("asks for more than is given", asks, "env.go")] {
        let p = format!("{}/no.h3game", d);
        let _ = std::fs::write(&p, zip(&[("game.json", about("no-1", "No", ""), None), ("game.wasm", m, None)]));
        match Pack::open(&p).and_then(|p| Run::start(p, saves.clone(), false)) {
            Ok(mut r) => {
                t.ok(wait(&mut || matches!(r.state(), State::Failed(w) if w.contains(why))), &format!("{}: {:?}", what, r.state()));
                r.close();
            }
            Err(e) => t.ok(false, &format!("{}: {}", what, e)),
        }
    }
    let _ = std::fs::remove_dir_all(&d);
    t
}

// ------------------------------------------------------------------------- the GAMES screen

struct Drive {
    c: Client,
    now: u64,
}

impl Drive {
    fn step(&mut self) {
        self.now += 20;
        std::thread::sleep(Duration::from_millis(4));
        if self.c.tick(self.now) {
            let cv = self.c.render();
            self.c.keep_frame(cv);
        }
    }
    fn send(&mut self, t: Touch) {
        self.now += 20;
        if self.c.touch(t, self.now) {
            let cv = self.c.render();
            self.c.keep_frame(cv);
        }
    }
    fn tap(&mut self, x: i32, y: i32) {
        self.send(Touch::Down(x, y));
        self.send(Touch::Up(x, y));
        self.step();
    }
    fn games(&self) -> Option<&Games> {
        self.c.games.as_deref()
    }
    fn state(&self) -> String {
        self.games().map(|g| g.state_word()).unwrap_or("closed".to_string())
    }
    /// Tap the spot whose action starts with this.
    fn press(&mut self, what: &str) -> bool {
        self.step();
        let s = self.games().and_then(|g| g.spots().into_iter().find(|s| s.0.starts_with(what)));
        match s {
            Some((_, x, y)) => {
                self.tap(x, y);
                true
            }
            None => false,
        }
    }
    fn until(&mut self, cond: &dyn Fn(&Drive) -> bool) -> bool {
        for _ in 0..700 {
            if cond(self) {
                return true;
            }
            self.step();
        }
        cond(self)
    }
    fn heard(&self) -> Vec<[i32; 4]> {
        self.games().map(|g| heard(&g.picture_words())).unwrap_or_default()
    }
}

fn overlap(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

pub fn screen(dir: &str) -> T {
    let mut t = T::new();
    sound::manual_clock();
    let d = scratch("screen");
    let (dev, media) = (format!("{}/data/games", d), format!("{}/media", d));
    let _ = std::fs::create_dir_all(format!("{}/usb1/games", media));
    let _ = std::fs::create_dir_all(format!("{}/data", d));
    let _ = std::fs::write(format!("{}/data/ui_prefs.json", d), "{\"theme\": \"gamer\"}");
    std::env::set_var("HOM3_GAMES_DIR", &dev);
    std::env::set_var("HOM3_MEDIA", &media);
    let one = contract(dir, "contract", PAD);
    let _ = std::fs::write(format!("{}/usb1/contract.h3game", media), &one);
    let _ = std::fs::write(format!("{}/usb1/games/looker.h3game", media), contract(dir, "looker", ", \"look\": true, \"args\": [\"one\", \"two words\"], \"sound\": 22050"));
    let _ = std::fs::write(format!("{}/usb1/broken.h3game", media), &one[..200]);
    let _ = std::fs::write(format!("{}/usb1/._contract.h3game", media), b"a Mac's leftover");
    let mut v = Drive { c: Client::new(1), now: 1000 };
    // the first look: nothing on the device, two packs and a broken one on the stick
    v.send(Touch::Key("games".to_string()));
    v.step();
    let tiles = v.games().map(|g| g.tiles_shown()).unwrap_or_default();
    t.ok(tiles == ["broken stick bad".replace("broken", ""), "contract stick".to_string(), "looker stick".to_string()], &format!("the packs on a stick show as tiles ({:?})", tiles));
    t.ok(v.games().map(|g| g.panel_size_ok()).unwrap_or(false), "the tiles are drawn on the whole screen");
    // one is kept on the device
    t.ok(v.press("Open(\"") && v.state() == "one", "a tile opens");
    t.ok(!v.games().map(|g| g.spots().iter().any(|s| s.0.starts_with("Play"))).unwrap_or(true), "a pack that does not open cannot be played");
    v.press("Tiles");
    let path = format!("{}/usb1/contract.h3game", media);
    t.ok(v.press(&format!("Open({:?})", path)) && v.press("Keep"), "a pack on a stick can be kept");
    let kept = format!("{}/contract.h3game", dev);
    t.ok(v.until(&|v| v.games().map(|g| g.tiles_shown().contains(&"contract device".to_string())).unwrap_or(false)), "it is on the device then");
    t.ok(std::fs::read(&kept).map(|b| b == one).unwrap_or(false), "byte for byte");
    // played from the device
    v.press("Tiles");
    t.ok(v.press(&format!("Open({:?})", kept)) && v.press("Play"), "it is played");
    t.ok(v.until(&|v| v.games().map(|g| g.picture_words()[0] > 3).unwrap_or(false)) && v.state() == "playing", &format!("the game shows ({})", v.state()));
    let w = v.games().map(|g| g.picture_words()).unwrap_or_default();
    t.ok(w[1] == 25 && w[2] == 0, &format!("what it asked of the engine: {} right, {} wrong ({})", w[1], w[2], w[3]));
    // two fingers: the stick up and to the right, and FIRE; each let go by itself
    let (stick, places) = v.games().map(|g| g.pad_places()).unwrap_or_default();
    let fire = places.iter().find(|p| p.0 == "FIRE").map(|p| (p.1, p.2)).unwrap_or((0, 0));
    let usek = places.iter().find(|p| p.0 == "USE").map(|p| (p.1, p.2)).unwrap_or((0, 0));
    t.ok(stick.is_some() && fire.0 > 0 && places.len() == 4, "the pad is under the picture");
    let (sx, sy, sr) = stick.unwrap_or((0, 0, 1));
    let n0 = v.games().map(|g| g.picture_words()[4]).unwrap_or(0);
    let got = |v: &mut Drive, n: u32| v.until(&|v| v.games().map(|g| g.picture_words()[4] >= n0 + n).unwrap_or(false));
    v.send(Touch::Fingers(vec![(5, sx, sy - sr * 7 / 10)]));
    v.send(Touch::Fingers(vec![(5, sx, sy - sr * 7 / 10), (6, fire.0, fire.1)]));
    v.send(Touch::Fingers(vec![(5, sx + sr / 2, sy - sr / 2), (6, fire.0, fire.1)]));
    t.ok(got(&mut v, 3), "the pad's keys are heard");
    let h = v.heard();
    t.ok(h[2][..2] == [1, 103] && h[1][..2] == [1, 29] && h[0][..2] == [1, 106], &format!("up, FIRE, then right beside up ({:?})", &h[..3]));
    v.send(Touch::Fingers(vec![(5, sx + sr / 2, sy - sr / 2), (6, usek.0, usek.1)]));
    t.ok(got(&mut v, 5), "a finger slides from one button to another");
    let h = v.heard();
    t.ok(h[1][..2] == [2, 29] && h[0] == [1, 57, 32, 0], &format!("one goes up, the other down ({:?})", &h[..2]));
    v.send(Touch::Fingers(vec![(6, usek.0, usek.1)]));
    v.send(Touch::Fingers(Vec::new()));
    t.ok(got(&mut v, 8), "all is let go");
    let h = v.heard();
    let mut ups: Vec<i32> = h[..3].iter().filter(|e| e[0] == 2).map(|e| e[1]).collect();
    ups.sort();
    t.ok(ups == [57, 103, 106], &format!("each key once ({:?})", &h[..3]));
    // a key the pad and the keyboard both hold goes up when the last lets go
    v.send(Touch::Code(29, true));
    v.send(Touch::Fingers(vec![(7, fire.0, fire.1)]));
    v.send(Touch::Code(29, false));
    v.send(Touch::Fingers(Vec::new()));
    t.ok(got(&mut v, 10), "a keyboard beside the pad");
    let h = v.heard();
    t.ok(h[1][..2] == [1, 29] && h[0][..2] == [2, 29] && v.games().map(|g| g.picture_words()[4]) == Some(n0 + 10), &format!("held by both, told once ({:?})", &h[..2]));
    // the picture touched: a place in the game's own pixels, and the left button
    let r = v.games().map(|g| g.picture_box()).unwrap_or_default();
    v.send(Touch::Fingers(vec![(8, r.0 + r.2 / 2, r.1 + r.3 / 4)]));
    v.send(Touch::Fingers(Vec::new()));
    t.ok(got(&mut v, 14), "a finger on the picture");
    let h = v.heard();
    t.ok(h[3] == [5, 32, 12, 1] && h[2] == [4, 0, 1, 0] && h[1] == [5, 32, 12, 0] && h[0] == [4, 0, 0, 0], &format!("is told where, then as a button ({:?})", &h[..4]));
    // a mouse: its place, its buttons, its wheel
    v.send(Touch::Mouse(4, 0, r.0 + r.2 - 1, r.1 + r.3 - 1));
    t.ok(got(&mut v, 15) && v.heard()[0] == [5, 63, 47, 0], &format!("the mouse's place is told ({:?})", v.heard()[0]));
    v.send(Touch::Click(2, true, r.0 + 5, r.1 + 5));
    v.send(Touch::Click(2, false, r.0 + 5, r.1 + 5));
    v.send(Touch::Wheel(-1));
    t.ok(got(&mut v, 20), "a mouse on the picture");
    let h = v.heard();
    t.ok(h[0] == [6, -1, 0, 0] && h[1][..3] == [4, 2, 0] && h[3][..3] == [4, 2, 1], &format!("its buttons, its wheel ({:?})", &h[..5]));
    // held with F12 while a key is down: the key goes up first; nothing is told meanwhile
    v.send(Touch::Code(17, true));
    v.send(Touch::Code(88, true));
    v.step();
    t.ok(v.state() == "held" && !v.c.busy(), "F12 holds the game");
    v.send(Touch::Key("hidden".to_string()));
    v.send(Touch::Key("shown".to_string()));
    t.ok(v.state() == "held", "held already, HOM3OS's screen over it changes nothing");
    v.send(Touch::Key("w".to_string()));
    v.send(Touch::Key("down".to_string()));
    v.send(Touch::Key("up".to_string()));
    v.send(Touch::Key("enter".to_string()));
    t.ok(v.state() == "playing", &format!("the keyboard goes on with it ({})", v.state()));
    t.ok(got(&mut v, 22), "the key held is let go");
    t.ok(v.heard()[0][..2] == [2, 17] && v.heard()[1] == [1, 17, 119, 0], &format!("w down, w up ({:?})", &v.heard()[..2]));
    v.send(Touch::Key("hidden".to_string()));
    t.ok(v.state() == "held", "HOM3OS's own screen over a game holds it");
    v.send(Touch::Key("shown".to_string()));
    t.ok(v.state() == "held" && v.press("Resume") && v.state() == "playing", "gone again, its player goes on");
    // the bar's HOLD, sound off, start again, leave
    let hold = v.games().and_then(|g| g.spots().into_iter().find(|s| s.0 == "Hold")).unwrap_or_default();
    v.send(Touch::Fingers(vec![(9, hold.1, hold.2)]));
    t.ok(v.state() == "held" && v.press("Mute") && v.state() == "held", "HOLD in the bar; the sound off");
    t.ok(v.press("Restart") && v.until(&|v| v.games().map(|g| (2..60).contains(&g.picture_words()[0])).unwrap_or(false)), "it starts again");
    v.send(Touch::Code(45, true));
    t.ok(v.until(&|v| v.state().starts_with("over: The game ended (7)")), &format!("it ends by itself ({})", v.state()));
    t.ok(v.press("Leave") && v.state() == "tiles", "and is left");
    // looking around with a finger or the mouse: in thousandths of the picture's width
    t.ok(v.press(&format!("Open({:?})", format!("{}/usb1/games/looker.h3game", media))) && v.press("Play"), "a pack from the stick plays without being kept");
    t.ok(v.until(&|v| v.games().map(|g| g.picture_words()[0] > 3).unwrap_or(false)), "it runs");
    let r = v.games().map(|g| g.picture_box()).unwrap_or_default();
    let n1 = v.games().map(|g| g.picture_words()[4]).unwrap_or(0);
    v.send(Touch::Fingers(vec![(1, r.0 + 10, r.1 + 40)]));
    v.send(Touch::Fingers(vec![(1, r.0 + 10 + r.2 / 4, r.1 + 40)]));
    v.send(Touch::Fingers(Vec::new()));
    t.ok(v.until(&|v| v.games().map(|g| g.picture_words()[4] > n1).unwrap_or(false)) && v.heard()[0] == [3, 250, 0, 0] && v.games().map(|g| g.hides_dot()).unwrap_or(false), &format!("a quarter of the picture is 250 ({:?})", &v.heard()[..1]));
    // the monitor beside the panel: the picture alone, whole, black round it
    let sw = 1366;
    let f = v.c.games.as_mut().and_then(|g| g.tv_frame(sw, 768)).unwrap_or_default();
    let lit = f.iter().filter(|p| **p != 0).count() as f64 / (sw * 768) as f64;
    t.ok(f.len() == (sw * 768) as usize && (0.70..0.76).contains(&lit) && f[0] == 0, &format!("the monitor has the picture ({:.2} of it lit)", lit));
    v.send(Touch::Code(88, true));
    t.ok(v.press("Leave"), "left again");
    // removed: asked twice
    v.press(&format!("Open({:?})", kept));
    v.press("Remove");
    let still = std::path::Path::new(&kept).exists();
    v.press("Remove");
    t.ok(still && !std::path::Path::new(&kept).exists() && v.state() == "tiles", "a pack is removed at the second tap");
    // the stick pulled out, then back
    let _ = std::fs::rename(format!("{}/usb1", media), format!("{}/out", d));
    v.now += 3000;
    v.step();
    t.ok(v.games().map(|g| g.tiles_shown().is_empty()).unwrap_or(false), "the stick pulled out: its tiles go");
    let _ = std::fs::rename(format!("{}/out", d), format!("{}/usb1", media));
    v.now += 3000;
    v.step();
    t.ok(v.games().map(|g| g.tiles_shown().len() == 3).unwrap_or(false), "and come back with it");
    v.send(Touch::Button("right".to_string()));
    t.ok(v.state() == "closed", "the right button leaves the screen");
    // the app's play page: a pack on this device plays here, and leaving goes back to the page
    let _ = std::fs::write(&kept, &one);
    let at = v.now;
    v.c.navigate("/arcade/play/contract", true, at);
    t.ok(v.state() == "playing" && v.until(&|v| v.games().map(|g| g.picture_words()[0] > 1).unwrap_or(false)), "the app's link to a game plays it");
    v.send(Touch::Code(88, true));
    t.ok(v.press("Leave") && v.state() == "closed", "and leaving it goes back to the page");
    v.c.navigate("/arcade/play/none-such", true, at);
    t.ok(v.state() == "closed", "a game that is not here is the page's");
    // in the app's place: the theme as the app keeps it
    let mut g = Games::new(&dev, &media);
    g.theme_from_app();
    t.ok(g.theme == 3, "the app's theme without the app");
    // every screen: the picture inside it at its shape, the pad inside it with nothing on
    // anything else
    let pads = ["", ", \"pad\": {\"stick\": [\"up\", \"down\", \"left\", \"right\"]}", PAD, ", \"aspect\": [4, 3], \"pad\": {\"stick\": [\"up\", \"down\", \"left\", \"right\"], \"buttons\": [[\"A\", \"a\"], [\"B\", \"b\"], [\"C\", \"c\"], [\"D\", \"d\"], [\"E\", \"e\"], [\"F\", \"f\"]], \"small\": [[\"ONE\", \"1\"], [\"TWO\", \"2\"], [\"THREE\", \"3\"], [\"FOUR\", \"4\"], [\"FIVE\", \"5\"]]}"];
    let sizes = [(800, 1280, 1890), (1280, 800, 1890), (720, 1280, 2940), (1024, 600, 1700), (480, 800, 2500), (1920, 1080, 1200)]; // panels as they come, the first by default
    for (w, h, ppi) in sizes {
        let _swap = gfx::SizeSwap::to_at(w, h, ppi);
        for (k, pad) in pads.iter().enumerate() {
            let Ok(man) = gamepack::Manifest::parse(&about("x1", "X", pad)) else {
                t.ok(false, "a pad does not parse");
                continue;
            };
            let l = Games::lay_for(&man, 320, 200, false);
            let what = format!("{} x {}, pad {}", w, h, k);
            let p = l.0;
            t.ok(p.2 > w / 3 && p.0 >= 0 && p.1 >= 0 && p.0 + p.2 <= w && p.1 + p.3 <= h, &format!("{}: the picture is on the screen ({:?})", what, p));
            let shape = if man.aspect.0 > 0 { 4.0 / 3.0 } else { 1.6 };
            t.ok((p.2 as f64 / p.3 as f64 - shape).abs() < 0.02, &format!("{}: at its shape ({:?})", what, p));
            for (i, a) in l.1.iter().enumerate() {
                t.ok(a.0 >= 0 && a.1 >= 0 && a.0 + a.2 <= w && a.1 + a.3 <= h, &format!("{}: button {} is on the screen ({:?})", what, i, a));
                t.ok(!l.1[..i].iter().any(|b| overlap(*a, *b)), &format!("{}: button {} is on another ({:?})", what, i, a));
                t.ok(w > h || !overlap(*a, p), &format!("{}: button {} is on the picture", what, i));
            }
        }
        // the pages themselves draw at every size
        g.resized();
        g.tick(w as u64 * 100_000);
        let cv = g.render();
        t.ok(cv.px.len() == (w * h) as usize, "the tiles draw at this size");
    }
    // the scaler: whole pixels stay whole at a whole factor; the edges alone mix otherwise
    let src: Vec<u32> = (0..12).map(|i| [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0x00FF_FFFF][i % 4]).collect();
    let mut out = vec![0u32; 12 * 9];
    Scale::new((4, 3), (12, 9)).draw(&src, &mut out, 12, 0, 0);
    t.ok((0..108).all(|i| out[i] == src[(i / 12 / 3) * 4 + (i % 12) / 3]), "a picture three times as large is the same picture");
    let mut out = vec![0u32; 10 * 3];
    Scale::new((4, 3), (10, 3)).draw(&src, &mut out, 10, 0, 0);
    t.ok(out[0] == src[0] && out[1] == src[0] && out[3] == src[1] && out[9] == src[3] && out[2] != src[0] && out[2] != src[1], &format!("two and a half times: only the edge mixes ({:x?})", &out[..10]));
    drop(v);
    drop(g);
    let _ = std::fs::remove_dir_all(&d);
    t
}

/// `hom3nfe gamesshot PACKS STICKS OUT.png [step ...]`: the GAMES screen as it looks, driven by
/// steps: open:NAME, play, keep, hold, on, leave, wait:MS, key:NAME, up:NAME,
/// fingers:X,Y;X,Y (none: let go), tap:X,Y, pad:LABEL.
pub fn shot(dev: &str, media: &str, out: &str, steps: &[String]) -> Result<(), String> {
    std::env::set_var("HOM3_GAMES_DIR", dev);
    std::env::set_var("HOM3_MEDIA", media);
    let mut v = Drive { c: Client::new(1), now: 1000 };
    v.send(Touch::Key("games".to_string()));
    if let Some(g) = v.c.games.as_mut() {
        g.theme_from_app();
        g.resized();
    }
    v.step();
    let points = |s: &str| -> Vec<(i32, i32, i32)> {
        s.split(';')
            .enumerate()
            .filter_map(|(i, p)| {
                let (x, y) = p.split_once(',')?;
                Some((i as i32 + 1, x.trim().parse().ok()?, y.trim().parse().ok()?))
            })
            .collect()
    };
    for s in steps {
        let (what, arg) = s.split_once(':').unwrap_or((s.as_str(), ""));
        let done = match what {
            "open" => {
                let all = v.games().map(|g| g.spots()).unwrap_or_default();
                match all.iter().find(|s| s.0.starts_with("Open") && s.0.contains(arg)) {
                    Some((_, x, y)) => {
                        let (x, y) = (*x, *y);
                        v.tap(x, y);
                        true
                    }
                    None => false,
                }
            }
            "play" => v.press("Play"),
            "keep" => v.press("Keep"),
            "remove" => v.press("Remove"),
            "on" => v.press("Resume"),
            "leave" => v.press("Leave"),
            "hold" => {
                v.send(Touch::Code(88, true));
                true
            }
            "wait" => {
                let t0 = Instant::now();
                let ms: u128 = arg.parse().unwrap_or(100);
                while t0.elapsed().as_millis() < ms {
                    let was = v.now;
                    v.step();
                    v.now = was + 5;
                }
                true
            }
            "key" | "up" => {
                if v.c.busy() {
                    let k = gamepack::key_code(arg).unwrap_or(0);
                    v.send(Touch::Code(k, what == "key"));
                } else {
                    v.send(Touch::Key(arg.to_string()));
                }
                true
            }
            "tap" => {
                for (_, x, y) in points(arg) {
                    v.tap(x, y);
                }
                true
            }
            "fingers" => {
                v.send(Touch::Fingers(points(arg)));
                true
            }
            "pad" => {
                let places = v.games().map(|g| g.pad_places().1).unwrap_or_default();
                let f: Vec<(i32, i32, i32)> = arg.split('+').enumerate().filter_map(|(i, l)| places.iter().find(|p| p.0 == l).map(|p| (i as i32 + 20, p.1, p.2))).collect();
                v.send(Touch::Fingers(f));
                true
            }
            "tv" => {
                let (w, h) = arg.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).unwrap_or((1366, 768));
                let f = v.c.games.as_mut().and_then(|g| g.tv_frame(w, h)).unwrap_or_default();
                std::fs::write(format!("{}.tv.png", out.trim_end_matches(".png")), gfx::png_rgba(w as usize, h as usize, &f)).map_err(|e| format!("{}", e))?;
                true
            }
            _ => false,
        };
        if !done {
            return Err(format!("step {} found nothing ({})", s, v.state()));
        }
    }
    let speed = v.games().map(|g| g.speed()).unwrap_or_default();
    let cv = v.c.render();
    std::fs::write(out, cv.png()).map_err(|e| format!("{}", e))?;
    println!("{}: {}; {}", out, v.state(), speed);
    Ok(())
}
