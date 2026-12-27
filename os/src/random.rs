//! Random numbers: for programs (getrandom, /dev/urandom, the 16 bytes every
//! program finds at its start) and for HOM3OS's own salts. Keys are made from
//! them, so nobody may be able to work them out: not from the outside, not
//! from this source, and not from numbers given out before.
//!
//! What goes in, each through SHA-256 into one pool of 32 bytes, so that the
//! result is as good as the best of them:
//!   the chip's own generator    a source of noise in the RK3588; in a virtual
//!                               machine the computer's, through virtio
//!   the start before this one   32 bytes it left on the card, used once and
//!                               replaced at once
//!   time                        how long one small piece of work takes,
//!                               thousands of times, against the counter; and
//!                               when interrupts come
//!
//! What comes out is ChaCha20 (RFC 8439) under a key the pool holds. A request
//! first makes the next key from the old one, which is then gone, and its
//! numbers under a key of their own. The chip's generator goes in again every
//! minute.
//!
//! The RK3588's generator: its registers' places and bits are those of the
//! binding and the driver Linux has for it (rockchip,rk3588-rng); its clock is
//! the firmware's, asked for before the first register is read.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::mmio::{poll_us, rd, wr};
use crate::sd::{self, Card};
use crate::sha256::Sha256;
use crate::{board, gic, put_dec, puts, time};

static mut POOL: [u8; 32] = [0; 32];
static STARTED: AtomicBool = AtomicBool::new(false);
/// The chip's (the machine's) own generator is among what went in.
static STRONG: AtomicBool = AtomicBool::new(false);
/// When interrupts came, folded together (gic.rs).
static WHEN: AtomicU64 = AtomicU64::new(0);

/// The sector of HOM3OS's region that holds 32 bytes for the next start.
const AT_SECTORS: u64 = 16;
const _: () = assert!(AT_SECTORS >= 8 && AT_SECTORS < crate::warm::AT_SECTORS);
const MAGIC: &[u8; 8] = b"HOM3RND1";

// ---------------------------------------------------------------- ChaCha20
fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

/// One block of 64 bytes (RFC 8439, 2.3).
fn block(key: &[u8; 32], counter: u32, nonce: [u32; 3]) -> [u8; 64] {
    let k = |i: usize| u32::from_le_bytes([key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]]);
    let first = [
        0x6170_7865, 0x3320_646E, 0x7962_2D32, 0x6B20_6574, k(0), k(1), k(2), k(3), k(4), k(5), k(6), k(7), counter, nonce[0], nonce[1], nonce[2],
    ];
    let mut s = first;
    for _ in 0..10 {
        quarter(&mut s, 0, 4, 8, 12);
        quarter(&mut s, 1, 5, 9, 13);
        quarter(&mut s, 2, 6, 10, 14);
        quarter(&mut s, 3, 7, 11, 15);
        quarter(&mut s, 0, 5, 10, 15);
        quarter(&mut s, 1, 6, 11, 12);
        quarter(&mut s, 2, 7, 8, 13);
        quarter(&mut s, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&s[i].wrapping_add(first[i]).to_le_bytes());
    }
    out
}

/// The RFC's own example (2.3.2): its first and last eight bytes.
fn self_test() -> bool {
    let key: [u8; 32] = core::array::from_fn(|i| i as u8);
    let b = block(&key, 1, [0x0900_0000, 0x4A00_0000, 0]);
    b[..8] == [0x10, 0xF1, 0xE7, 0xE4, 0xD1, 0x3B, 0x59, 0x15] && b[56..] == [0xCB, 0xD0, 0x83, 0xE8, 0xA2, 0x50, 0x3C, 0x4E]
}

// ---------------------------------------------------------------- the pool
/// `data` into the pool, under a letter that says what it is.
fn add(what: u8, data: &[u8]) {
    gic::critical(|| unsafe {
        let p = core::ptr::addr_of_mut!(POOL);
        let mut h = Sha256::new();
        h.update(&core::ptr::read_volatile(p));
        h.update(&[what]);
        h.update(&(data.len() as u64).to_le_bytes());
        h.update(data);
        core::ptr::write_volatile(p, h.finish());
    });
}

/// Random bytes.
pub fn fill(out: &mut [u8]) {
    if !STARTED.load(Ordering::Acquire) {
        // (nothing asks before `start`; if it ever does, time alone must do)
        add(b't', &timing());
    }
    let key = gic::critical(|| unsafe {
        let p = core::ptr::addr_of_mut!(POOL);
        let b = block(&core::ptr::read_volatile(p), 0, [time::cntpct() as u32, WHEN.load(Ordering::Relaxed) as u32, 0]);
        let (mut next, mut mine) = ([0u8; 32], [0u8; 32]);
        next.copy_from_slice(&b[..32]);
        mine.copy_from_slice(&b[32..]);
        core::ptr::write_volatile(p, next);
        mine
    });
    for (i, part) in out.chunks_mut(64).enumerate() {
        let b = block(&key, i as u32, [(i as u64 >> 32) as u32, 0, 1]);
        part.copy_from_slice(&b[..part.len()]);
    }
}

/// An interrupt came (gic.rs): when, folded into a word.
#[inline]
pub fn came() {
    let w = WHEN.load(Ordering::Relaxed);
    WHEN.store(w.rotate_left(7) ^ time::raw(), Ordering::Relaxed);
}

/// How long one small piece of work takes, 4096 times over: reads that jump
/// through 64 KiB, each where the last one's time sent it. The caches, the
/// memory's refresh and the counter's own beat against the cores' clock decide
/// it. As a digest.
fn timing() -> [u8; 32] {
    const WORDS: usize = 8192;
    static mut FIELD: [u64; WORDS] = [0; WORDS];
    let f = core::ptr::addr_of_mut!(FIELD) as *mut u64;
    let mut h = Sha256::new();
    let mut at = 0usize;
    let mut last = time::cntpct();
    for round in 0..4096u64 {
        let mut x = round ^ last;
        for _ in 0..24 {
            unsafe {
                let v = core::ptr::read_volatile(f.add(at));
                x = (x ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23);
                core::ptr::write_volatile(f.add(at), x);
            }
            at = x as usize % WORDS;
        }
        let now = time::cntpct();
        h.update(&(now.wrapping_sub(last) as u32).to_le_bytes());
        last = now;
    }
    h.update(&last.to_le_bytes());
    h.finish()
}

// ---------------------------------------------------------------- the RK3588's own generator
const RNG: usize = 0xFE37_8000;
const RNG_DO: usize = 0x00; // 1: make numbers, 0: rest
const RNG_STATE: usize = 0x04; // bit 9: it has a seed; 30: at work; 31: taking a new seed
const RNG_FORM: usize = 0x08; // bit 3: 32 bytes at a time
const RNG_DONE: usize = 0x14; // bit 0: numbers are there; writing it back clears it
const RNG_OUT: usize = 0x20; // eight words
const RNG_AGAIN: usize = 0x60; // a new seed after so many times 16 bytes
const RNG_ID: usize = 0xF0;
const RNG_IS: u32 = 0x46BC;
/// The number the firmware knows its clock by.
const RNG_CLOCK: u32 = 12;
static CHIP: AtomicBool = AtomicBool::new(false);

fn chip_start(dtb: *const u8) -> Result<(), &'static str> {
    // without its clock a register would never answer: the firmware is asked
    // first, and when it does not say yes nothing here is read
    crate::cpufreq::firmware_clock_on(dtb, RNG_CLOCK)?;
    let (id, fault) = crate::exc::guarded(|| rd(RNG + RNG_ID));
    if fault.is_some() || id != RNG_IS {
        return Err("the chip's generator does not say it is one");
    }
    let seeded = |s: u32| s & (1 << 9 | 1 << 30 | 1 << 31) == 1 << 9;
    if !poll_us(50_000, || seeded(rd(RNG + RNG_STATE))) {
        return Err("the chip's generator has no seed of its own yet");
    }
    wr(RNG + RNG_DONE, rd(RNG + RNG_DONE));
    wr(RNG + RNG_AGAIN, 1000);
    CHIP.store(true, Ordering::Release);
    Ok(())
}

/// 32 bytes of the chip's; false when it does not answer in time.
fn chip_read(out: &mut [u8]) -> bool {
    wr(RNG + RNG_DONE, rd(RNG + RNG_DONE));
    wr(RNG + RNG_FORM, 1 << 3);
    wr(RNG + RNG_DO, 1);
    let ok = poll_us(10_000, || rd(RNG + RNG_DONE) & 1 != 0);
    if ok {
        for (i, w) in out.chunks_mut(4).enumerate().take(8) {
            let v = rd(RNG + RNG_OUT + 4 * i).to_le_bytes();
            w.copy_from_slice(&v[..w.len()]);
        }
    }
    wr(RNG + RNG_DONE, rd(RNG + RNG_DONE));
    wr(RNG + RNG_DO, 0);
    ok
}

/// `out` from the generator this machine has: how many bytes it gave.
fn own(out: &mut [u8]) -> usize {
    if board::VM {
        let mut n = 0;
        while n < out.len() {
            let got = crate::virtio::chance(&mut out[n..]);
            if got == 0 {
                break;
            }
            n += got;
        }
        return n;
    }
    if !CHIP.load(Ordering::Acquire) {
        return 0;
    }
    let mut n = 0;
    for part in out.chunks_mut(32) {
        let len = part.len();
        if !chip_read(part) {
            break;
        }
        n += len;
    }
    n
}

/// Could 2048 bytes be noise at all? As many ones as zeros, near enough (one
/// good sample in a thousand million would fail), and no 32 bytes twice. A
/// generator that is stuck does not pass; this says nothing more.
pub fn plausible(b: &[u8]) -> bool {
    let ones: u32 = b.iter().map(|x| x.count_ones()).sum();
    let half = b.len() as u32 * 4;
    if b.len() != 2048 || ones.abs_diff(half) > 400 {
        return false;
    }
    let p = |i: usize| &b[32 * i..32 * i + 32];
    (0..64).all(|i| (0..i).all(|j| p(i) != p(j)))
}

/// At the start, before any program runs: everything in, and said. `chip`:
/// false leaves the RK3588's own generator alone (hom3os.rng=off, for a board
/// on which asking it would not come back).
pub fn start(dtb: *const u8, disk: Option<(&Card, u64)>, chip: bool) {
    puts("\n== random numbers\n");
    add(b't', &timing());
    add(b'b', &crate::rtc::build_epoch().to_le_bytes());

    // the chip's own
    let why = if board::VM {
        Err("the machine was started without `-device virtio-rng-device`")
    } else if chip {
        chip_start(dtb)
    } else {
        Err("not asked: hom3os.rng=off")
    };
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(SOUND), self_test());
        core::ptr::write_volatile(core::ptr::addr_of_mut!(WHY), why.err().unwrap_or("it did not answer"));
    }
    look();

    // the start before this one
    STARTED.store(true, Ordering::Release);
    let last = match disk {
        None => "nothing (no disk)\n",
        Some((c, region)) => from_last(c, region + AT_SECTORS),
    };
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(LAST), last) };
    verdict();
}

/// `random`, typed: the generator is asked once more, and the same is said.
pub fn again() {
    puts("random numbers\n");
    look();
    verdict();
}

static mut SOUND: bool = false; // ChaCha20 gives the standard's own example
static mut WHY: &str = ""; // why the generator gives nothing, where it does not
static mut LAST: &str = ""; // what the start before this one left

/// 2048 bytes from the generator this machine has, into the pool, and said.
fn look() {
    static mut RAW: [u8; 2048] = [0; 2048];
    let raw = unsafe { &mut *core::ptr::addr_of_mut!(RAW) };
    let n = own(raw);
    let good = n == raw.len() && plausible(raw);
    if n > 0 {
        add(b'c', &raw[..n]);
    }
    for b in raw.iter_mut() {
        unsafe { core::ptr::write_volatile(b, 0) };
    }
    if good && unsafe { core::ptr::read_volatile(core::ptr::addr_of!(SOUND)) } {
        STRONG.store(true, Ordering::Release); // (from then on: the pool forgets nothing)
    }
    puts(if board::VM { "    the computer's generator, through the machine: " } else { "    the chip's own generator: " });
    if good {
        puts("2048 bytes\n");
    } else if n > 0 {
        put_dec(n as u32);
        puts(" bytes, and they do not look like noise\n");
    } else {
        puts("nothing (");
        puts(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(WHY)) });
        puts(")\n");
    }
}

/// What it all comes to.
fn verdict() {
    puts("    the start before this one: ");
    puts(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(LAST)) });
    puts(if !unsafe { core::ptr::read_volatile(core::ptr::addr_of!(SOUND)) } {
        "  => FAIL (ChaCha20 does not give the standard's own example: no key made here is safe)\n"
    } else if STRONG.load(Ordering::Acquire) {
        "  => PASS\n"
    } else {
        "  => WARN (time and the last start alone decide them: make no key here that has to last)\n"
    });
}

/// 32 bytes the last start left, into the pool; 32 new ones in their place.
fn from_last(c: &Card, lba: u64) -> &'static str {
    let mut s = [0u32; 128];
    if sd::read_block(c, lba, &mut s).is_err() {
        return "nothing (the disk could not be read)\n";
    }
    let mut b = [0u8; 40];
    for i in 0..10 {
        b[4 * i..4 * i + 4].copy_from_slice(&s[i].to_le_bytes());
    }
    let had = &b[..8] == MAGIC;
    if had {
        add(b'l', &b[8..40]);
    }
    for w in c.cid {
        add(b'd', &w.to_le_bytes());
    }
    b[..8].copy_from_slice(MAGIC);
    fill(&mut b[8..40]);
    s = [0; 128];
    for i in 0..10 {
        s[i] = u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
    }
    match (sd::write_block(c, lba, &s).is_ok(), had) {
        (true, true) => "32 bytes, and new ones left for the next\n",
        (true, false) => "nothing yet; 32 bytes left for the next\n",
        (false, _) => "the next could not be left any (the disk refused the write)\n",
    }
}

/// From the main loop, once a minute: more of the chip's, and when interrupts
/// came since.
pub fn minute() {
    let mut raw = [0u8; 64];
    let n = own(&mut raw);
    add(b'c', &raw[..n]);
    add(b'i', &WHEN.load(Ordering::Relaxed).to_le_bytes());
}

/// The chip's (the machine's) own generator is among what went in: for
/// whoever wants to say so.
#[allow(dead_code)]
pub fn strong() -> bool {
    STRONG.load(Ordering::Acquire)
}
