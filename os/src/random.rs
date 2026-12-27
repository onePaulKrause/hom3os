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
//! Time alone is not relied on: nobody has measured how much of it cannot be
//! known. Until the generator's numbers are in the pool, or 32 bytes the start
//! before left that had them in, a program that asks gets none (syscall.rs)
//! and the app, which makes its keys from them, is not started (main.rs). The
//! generator is asked again and again meanwhile, and the app starts when it
//! answers.
//!
//! The RK3588's generator: its registers' places and bits are those of the
//! binding and the driver Linux has for it (rockchip,rk3588-rng); its clock is
//! the firmware's, asked for before the first register is read.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::mmio::{poll_us, rd, wr};
use crate::sd::{self, Card};
use crate::sha256::Sha256;
use crate::{board, gic, put_dec, puts, time};

static mut POOL: [u8; 32] = [0; 32];
static STARTED: AtomicBool = AtomicBool::new(false);
/// There is something in the pool that nobody else can know: the numbers of
/// this machine's generator, from this start or from the one before.
static STRONG: AtomicBool = AtomicBool::new(false);
/// When interrupts came, folded together (gic.rs).
static WHEN: AtomicU64 = AtomicU64::new(0);

/// The sector of HOM3OS's region that holds 32 bytes for the next start: one
/// of two names, the bytes, and what says they were made for this very disk.
/// The second name: there was something to rely on as they were made, and so
/// they are something to rely on themselves, once, on that disk. (On a copy of
/// it they are not: whoever has the other copy has them too.)
const AT_SECTORS: u64 = 16;
const _: () = assert!(AT_SECTORS >= 8 && AT_SECTORS < crate::warm::AT_SECTORS);
const MAGIC: [&[u8; 8]; 2] = [b"HOM3RND1", b"HOM3RND2"];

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
/// It may be asked at all, and the device tree that names its clock.
static ASK: AtomicBool = AtomicBool::new(false);
static TREE: AtomicUsize = AtomicUsize::new(0);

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
    ASK.store(chip, Ordering::Relaxed);
    TREE.store(dtb as usize, Ordering::Relaxed);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(SOUND), self_test()) };

    // the chip's own
    say(ask());

    // the start before this one
    STARTED.store(true, Ordering::Release);
    let last = match disk {
        None => "nothing (no disk)\n",
        Some((c, region)) => from_last(c, region + AT_SECTORS),
    };
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(LAST), last) };
    verdict();
    NEXT.store(time::uptime_ms_raw() + if strong() { MINUTE } else { SECOND }, Ordering::Relaxed);
}

/// `random`, typed: the generator is asked once more, and the same is said.
pub fn again() {
    puts("random numbers\n");
    say(ask());
    verdict();
}

static mut SOUND: bool = false; // ChaCha20 gives the standard's own example
static mut WHY: &str = ""; // why the generator gives nothing, where it does not
static mut LAST: &str = ""; // what the start before this one left

fn sound() -> bool {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(SOUND)) }
}

/// 2048 bytes from the generator this machine has, into the pool: how many it
/// gave, and whether they can be noise. One that has not come up is started
/// first.
fn ask() -> (usize, bool) {
    static mut RAW: [u8; 2048] = [0; 2048];
    if !CHIP.load(Ordering::Acquire) {
        let why = if board::VM {
            Err("it gives none, or the machine was started without `-device virtio-rng-device`")
        } else if ASK.load(Ordering::Relaxed) {
            chip_start(TREE.load(Ordering::Relaxed) as *const u8)
        } else {
            Err("not asked: hom3os.rng=off, or a recovery start")
        };
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(WHY), why.err().unwrap_or("it did not answer")) };
    }
    let raw = unsafe { &mut *core::ptr::addr_of_mut!(RAW) };
    let n = own(raw);
    let good = n == raw.len() && plausible(raw);
    if n > 0 {
        add(b'c', &raw[..n]);
    }
    for b in raw.iter_mut() {
        unsafe { core::ptr::write_volatile(b, 0) };
    }
    if good && sound() {
        STRONG.store(true, Ordering::Release); // (from then on: the pool forgets nothing)
    }
    (n, good)
}

/// What the generator gave, in words.
fn say((n, good): (usize, bool)) {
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
    puts(if !sound() {
        "  => FAIL (ChaCha20 does not give the standard's own example: programs get none, and the app is not started)\n"
    } else if strong() {
        "  => PASS\n"
    } else {
        "  => WARN (time alone decides them: programs get none, and the app waits)\n"
    });
}

/// What says that `b`, a name and 32 bytes, was made for this disk.
fn made_for(b: &[u8], c: &Card) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b);
    for w in c.cid {
        h.update(&w.to_le_bytes());
    }
    h.finish()
}

/// 32 bytes the last start left, into the pool; 32 new ones in their place.
fn from_last(c: &Card, lba: u64) -> &'static str {
    let mut s = [0u32; 128];
    if sd::read_block(c, lba, &mut s).is_err() {
        return "nothing (the disk could not be read)\n";
    }
    let mut b = [0u8; 72];
    for i in 0..18 {
        b[4 * i..4 * i + 4].copy_from_slice(&s[i].to_le_bytes());
    }
    let had = MAGIC.iter().position(|m| &b[..8] == *m);
    let ours = b[40..] == made_for(&b[..40], c);
    if had.is_some() {
        add(b'l', &b[8..40]);
    }
    for w in c.cid {
        add(b'd', &w.to_le_bytes());
    }
    // they count once: when others stand in their place, and not before
    let good = had == Some(1) && ours && sound();
    let left = leave(c, lba, good || strong());
    if good && left {
        STRONG.store(true, Ordering::Release);
    }
    LEFT.store(strong(), Ordering::Relaxed);
    match (left, had) {
        (true, Some(1)) if ours => "32 bytes, a generator's among what they were made from; new ones left for the next\n",
        (true, Some(1)) => "32 bytes, made for another disk; new ones left for the next\n",
        (true, Some(_)) => "32 bytes, made without a generator; new ones left for the next\n",
        (true, None) => "nothing yet; 32 bytes left for the next\n",
        (false, _) => "the next could not be left any (the disk did not take them)\n",
    }
}

/// 32 new bytes on the card for the next start, read back from there.
fn leave(c: &Card, lba: u64, good: bool) -> bool {
    let mut b = [0u8; 72];
    b[..8].copy_from_slice(MAGIC[good as usize]);
    fill(&mut b[8..40]);
    let ours = made_for(&b[..40], c);
    b[40..].copy_from_slice(&ours);
    let mut s = [0u32; 128];
    for i in 0..18 {
        s[i] = u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
    }
    let mut back = [0u32; 128];
    sd::write_block(c, lba, &s).is_ok() && sd::read_block(c, lba, &mut back).is_ok() && back == s
}

const SECOND: u64 = 1_000;
const MINUTE: u64 = 60_000;
static NEXT: AtomicU64 = AtomicU64::new(0);
static TRIES: AtomicU32 = AtomicU32::new(0);
/// The next start has been left bytes to rely on, or the disk would not take
/// them.
static LEFT: AtomicBool = AtomicBool::new(false);

/// From the main loop. Once a minute more of the generator's goes in, and when
/// interrupts came since. While there is nothing to rely on, the generator is
/// asked again: every second for a minute, then every half minute. When it
/// answers, that is said, and the next start gets bytes to rely on too.
pub fn tick(now_ms: u64, disk: Option<(&Card, u64)>) {
    if now_ms < NEXT.load(Ordering::Relaxed) {
        return;
    }
    add(b'i', &WHEN.load(Ordering::Relaxed).to_le_bytes());
    if !strong() {
        let n = TRIES.fetch_add(1, Ordering::Relaxed);
        NEXT.store(now_ms + if n < 60 { SECOND } else { MINUTE / 2 }, Ordering::Relaxed);
        let got = ask();
        if !strong() {
            return;
        }
        puts("random numbers\n");
        say(got);
        verdict();
    } else {
        let mut raw = [0u8; 64];
        let n = own(&mut raw);
        add(b'c', &raw[..n]);
    }
    NEXT.store(now_ms + MINUTE, Ordering::Relaxed);
    if let (Some((c, region)), false) = (disk, LEFT.swap(true, Ordering::Relaxed)) {
        leave(c, region + AT_SECTORS, true);
    }
}

/// Is this machine's generator asked at all in this start?
pub fn asks() -> bool {
    board::VM || ASK.load(Ordering::Relaxed)
}

/// Is there something to rely on: may a key be made from what `fill` gives?
pub fn strong() -> bool {
    STRONG.load(Ordering::Acquire)
}

/// A program asked while there was not, and got none: said, once a minute at
/// the most.
pub fn refused() {
    static SAID: AtomicU64 = AtomicU64::new(0);
    let now = time::uptime_ms_raw() + 1;
    let was = SAID.load(Ordering::Relaxed);
    if was == 0 || now >= was + MINUTE {
        SAID.store(now, Ordering::Relaxed);
        puts("random numbers: a program asked for some, and there are none to rely on (`random` says why)\n");
    }
}
