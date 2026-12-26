//! The boot's read-ahead ("warm start"). The app's start is a long run of
//! file reads from the card (about 10 MiB/s) with Python's own work between
//! them; one after the other, the two add up. HOM3OS learns which sectors of
//! the system image a start asks for, in the order it asks, and keeps that
//! list on the card; at the next start a kernel thread reads them into the
//! sector cache ahead of the app, so the card works while Python works.
//!
//! Learned: every sector asked of the cache (bcache.rs) from the moment the
//! app is started until its first frame is on the panel (or 90 s).
//! Kept: in the reserved sectors after the vault record (below the saved
//! overlay), tied to the image it was learned on, hashed; rewritten only
//! when a start asked for noticeably more or less than the list holds.
//! Never in the way: the thread reads only while nobody waits for the card
//! (sd::contended), a reader never reads again what came in while it waited
//! (sd::read_blocks_once), and `hom3os.warm=off` leaves it all out.
//!
//! Ended by `stop` when the machine goes over to HOM3 Linux: the thread runs
//! on one of cores 1 to 3, and a core that runs a thread never reaches its
//! idle loop, where the handoff turns it off.

use crate::sd::{self, Card};
use crate::{bcache, h3fs, sched, sha256, time};
use crate::{put_dec, put_u64, puts};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Where the list lives: this many sectors after the vault record.
pub const AT_SECTORS: u64 = 1024;
/// Most runs a list holds (8 bytes each: 256 sectors of list at most).
pub const MAX_RUNS: usize = 16384;
/// Longest run: one card transfer.
pub const RUN_MAX: u32 = 256;
/// One bit per sector of the image: its first GiB.
pub const BITS: usize = 1 << 21;
const WORDS: usize = BITS / 64;
const MAGIC: &[u8; 8] = b"H3WARM01";
/// Learning ends at the app's first frame, or this long after its start.
const LEARN_MS: u64 = 90_000;
const LIST_SECTORS: usize = MAX_RUNS * 8 / 512;
/// The first sector after the list (its header sector, then its runs).
pub const END_SECTORS: u64 = AT_SECTORS + 1 + LIST_SECTORS as u64;
// the list starts past the vault's own sectors and ends below the saved overlay
const _: () = assert!(AT_SECTORS >= 8 && AT_SECTORS + 1 + (LIST_SECTORS as u64) <= crate::overlay::OFFSET_SECTORS);

static LEARN: AtomicBool = AtomicBool::new(false);
/// `stop` was called: the thread ends without comparing or writing a list
static STOPPED: AtomicBool = AtomicBool::new(false);
/// the thread exists (from `start` until its last line)
static ALIVE: AtomicBool = AtomicBool::new(false);
static SPIN: AtomicBool = AtomicBool::new(false);
static WAKE: AtomicBool = AtomicBool::new(false);
static FULL: AtomicBool = AtomicBool::new(false);
static RUN_N: AtomicUsize = AtomicUsize::new(0);
static WAIT_MS: AtomicU64 = AtomicU64::new(0);
static WAIT_N: AtomicU32 = AtomicU32::new(0);
static mut IMG0: u64 = 0; // the image's first sector on the card
static mut IMGN: u64 = 0; // its sectors
static mut VAULT: u64 = 0;
static mut T_START: u64 = 0;
static mut CARD: Option<Card> = None;
// Its working memory lies outside .bss, at a place of its own in the map of
// proc.rs (0xAE20_0000..0xAE30_0000): the kernel's own data does not grow by
// it, so nothing that follows that data (the framebuffers, the programs'
// regions) moves. Not zeroed at boot: `start` clears what must begin empty.
const BASE: usize = 0xAE20_0000;
const SEEN_AT: usize = BASE; // 256 KiB: one bit per sector of the image asked for this start
const WANT_AT: usize = BASE + 0x4_0000; // 256 KiB: one bit per sector of the list read at this start
const RUNS_AT: usize = BASE + 0x8_0000; // 128 KiB: this start's list (first sector within the image, count)
const SCRATCH_AT: usize = BASE + 0xA_0000; // 128 KiB: one run's sectors
const REC_AT: usize = BASE + 0xC_0000; // the list as it stands on the card: a header sector, then the runs
pub const REGION_END: usize = BASE + 0x10_0000;
const _: () = assert!(WORDS * 8 <= WANT_AT - SEEN_AT && WORDS * 8 <= RUNS_AT - WANT_AT && MAX_RUNS * 8 <= SCRATCH_AT - RUNS_AT && 256 * 512 <= REC_AT - SCRATCH_AT && REC_AT + (1 + LIST_SECTORS) * 512 <= REGION_END);

fn seen() -> *mut u64 {
    SEEN_AT as *mut u64
}
fn want() -> *mut u64 {
    WANT_AT as *mut u64
}
fn runs() -> *mut u32 {
    RUNS_AT as *mut u32
}
fn scratch() -> &'static mut [u32] {
    unsafe { core::slice::from_raw_parts_mut(SCRATCH_AT as *mut u32, 256 * 128) }
}
fn rec_words() -> &'static mut [u32] {
    unsafe { core::slice::from_raw_parts_mut(REC_AT as *mut u32, (1 + LIST_SECTORS) * 128) }
}
fn rec_bytes() -> &'static mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(REC_AT as *mut u8, (1 + LIST_SECTORS) * 512) }
}
fn span() -> (u64, u64) {
    unsafe { (core::ptr::read_volatile(core::ptr::addr_of!(IMG0)), core::ptr::read_volatile(core::ptr::addr_of!(IMGN))) }
}
fn chan() -> u64 {
    core::ptr::addr_of!(WAKE) as u64
}
fn bit_get(base: *const u64, s: u64) -> bool {
    unsafe { (base.add((s / 64) as usize).read_volatile() >> (s % 64)) & 1 == 1 }
}
fn bit_set(base: *mut u64, s: u64) {
    unsafe {
        let p = base.add((s / 64) as usize);
        p.write_volatile(p.read_volatile() | (1u64 << (s % 64)));
    }
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]])
}

// The list is added to from every core that reads a file: one short hold,
// interrupts masked, as the cache's own lock is taken (bcache.rs).
fn lk() -> u64 {
    let daif: u64;
    unsafe {
        core::arch::asm!("mrs {}, daif", out(reg) daif);
        core::arch::asm!("msr daifset, #2");
    }
    while SPIN.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
    daif
}
fn unlk(daif: u64) {
    SPIN.store(false, Ordering::Release);
    if daif & (1 << 7) == 0 {
        unsafe { core::arch::asm!("msr daifclr, #2") }
    }
}

/// A start is being learned (the cache tells this module what it is asked).
pub fn learning() -> bool {
    LEARN.load(Ordering::Acquire)
}

/// The cache was asked for `n` sectors from `lba` (bcache.rs: every reader
/// but this module's own thread). Sectors of the image asked for the first
/// time this start join the list, in the order they are asked.
pub fn asked(lba: u64, n: usize) {
    let (i0, cnt) = span();
    if cnt == 0 || lba + (n as u64) <= i0 {
        return;
    }
    // the part of the request that lies in the image, as sectors within it
    let mut s = lba.max(i0) - i0;
    let end = (lba + (n as u64) - i0).min(cnt).min(BITS as u64);
    if s >= end {
        return;
    }
    let k = lk();
    while s < end {
        if !bit_get(seen(), s) {
            bit_set(seen(), s);
            note(s as u32);
        }
        s += 1;
    }
    unlk(k);
}

/// A sector joins the list: on the end of the last run when it follows it
/// (a run is one card transfer at most), else as a new run. Under the lock.
fn note(s: u32) {
    let n = RUN_N.load(Ordering::Relaxed);
    let r = runs();
    unsafe {
        if n > 0 {
            let first = r.add(2 * (n - 1)).read_volatile();
            let len = r.add(2 * (n - 1) + 1).read_volatile();
            if first + len == s && len < RUN_MAX {
                r.add(2 * (n - 1) + 1).write_volatile(len + 1);
                return;
            }
        }
        if n < MAX_RUNS {
            r.add(2 * n).write_volatile(s);
            r.add(2 * n + 1).write_volatile(1);
            RUN_N.store(n + 1, Ordering::Release);
        } else {
            FULL.store(true, Ordering::Release);
        }
    }
}

/// A reader waited `ms` for sectors that were not in the cache (bcache.rs).
pub fn waited(ms: u64) {
    WAIT_MS.fetch_add(ms, Ordering::Relaxed);
    WAIT_N.fetch_add(1, Ordering::Relaxed);
}

/// The app's first frame is on the panel (screen.rs): its start is over.
pub fn first_frame() {
    if LEARN.swap(false, Ordering::AcqRel) {
        WAKE.store(true, Ordering::Release);
        sched::wake(chan(), 1);
    }
}

/// The read-ahead ends for good (linux.rs, before the cores are turned off):
/// the list's reading stops after the transfer under way, the wait for the
/// app's first frame ends, and the thread says so and is gone. A start cut
/// short is no measure of what a start asks for: the list on the card is
/// neither compared with it nor rewritten.
pub fn stop() {
    STOPPED.store(true, Ordering::Release);
    LEARN.store(false, Ordering::Release);
    WAKE.store(true, Ordering::Release);
    sched::wake(chan(), 1);
}

/// The read-ahead's thread still exists.
pub fn alive() -> bool {
    ALIVE.load(Ordering::Acquire)
}

/// From the boot, just before the app is started: learn this start, and
/// read ahead what the last one asked for. False when it could not begin.
pub fn start(c: Card, vault_lba: u64) -> bool {
    let (i0, cnt) = h3fs::image_span();
    if cnt == 0 || vault_lba == 0 || !sched::enabled() {
        return false;
    }
    unsafe {
        // nothing asked for yet, nothing wanted yet (this memory is not zeroed at boot)
        core::ptr::write_bytes(seen(), 0, WORDS);
        core::ptr::write_bytes(want(), 0, WORDS);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(IMG0), i0);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(IMGN), cnt);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(VAULT), vault_lba);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(T_START), time::uptime_ms_raw());
        core::ptr::write_volatile(core::ptr::addr_of_mut!(CARD), Some(c));
    }
    STOPPED.store(false, Ordering::Release);
    LEARN.store(true, Ordering::Release);
    ALIVE.store(true, Ordering::Release);
    match sched::spawn("warm", 1, worker) {
        Some(slot) => {
            // cores 1-3 when they run: core 0's loop and the app's fast cores stay free
            if crate::cpu::online() as u64 & 0b1110 != 0 {
                sched::set_affinity(slot, 0b1110);
            }
            true
        }
        None => {
            LEARN.store(false, Ordering::Release);
            ALIVE.store(false, Ordering::Release);
            puts("    warm: no kernel thread free: this start is neither read ahead nor learned\n");
            false
        }
    }
}

/// The header's own checks (pure): Some((runs, sectors))
/// when it is a list learned on this very image.
pub fn check_header(h: &[u8], i0: u64, cnt: u64, id: &[u8; 32]) -> Option<(usize, u64)> {
    if h.len() < 512 || &h[0..8] != MAGIC {
        return None;
    }
    if le64(h, 8) != i0 || le64(h, 16) != cnt || h[68..100] != id[..] {
        return None;
    }
    let n = le32(h, 28) as usize;
    if n == 0 || n > MAX_RUNS {
        return None;
    }
    Some((n, le32(h, 32) as u64))
}

/// The header sector of a list (pure).
pub fn build_header(h: &mut [u8], i0: u64, cnt: u64, id: &[u8; 32], n: usize, sectors: u64, runs_hash: &[u8; 32]) {
    for b in h.iter_mut() {
        *b = 0;
    }
    h[0..8].copy_from_slice(MAGIC);
    h[8..16].copy_from_slice(&i0.to_le_bytes());
    h[16..24].copy_from_slice(&cnt.to_le_bytes());
    h[28..32].copy_from_slice(&(n as u32).to_le_bytes());
    h[32..36].copy_from_slice(&(sectors as u32).to_le_bytes());
    h[36..68].copy_from_slice(runs_hash);
    h[68..100].copy_from_slice(id);
}

/// A new list is written when there was none, when more than 2% of what
/// this start asked for was not in it, or when more than 20% of it was not
/// asked for (pure). Nothing asked: nothing to write.
pub const fn should_rewrite(have: bool, asked: u64, missed: u64, wanted: u64, unused: u64) -> bool {
    if asked == 0 {
        return false;
    }
    if !have {
        return true;
    }
    missed * 50 > asked || unused * 5 > wanted
}

/// Read and check the list on the card: Some((runs, sectors)) when it is
/// whole and was learned on this image. Its runs are then in REC and its
/// sectors in WANT.
fn load(c: &Card, at: u64, i0: u64, cnt: u64, id: &[u8; 32]) -> Option<(usize, u64)> {
    sd::read_blocks(c, at, 1, &mut rec_words()[..128]).ok()?;
    let (n, total) = check_header(&rec_bytes()[..512], i0, cnt, id)?;
    let secs = (n * 8 + 511) / 512;
    let mut k = 0usize;
    while k < secs {
        let m = (secs - k).min(256);
        sd::read_blocks(c, at + 1 + k as u64, m, &mut rec_words()[(1 + k) * 128..(1 + k + m) * 128]).ok()?;
        k += m;
    }
    let b = rec_bytes();
    if sha256::digest(&b[512..512 + n * 8])[..] != b[36..68] {
        return None;
    }
    let limit = cnt.min(BITS as u64);
    let mut sum = 0u64;
    for i in 0..n {
        let first = le32(b, 512 + 8 * i) as u64;
        let len = le32(b, 512 + 8 * i + 4) as u64;
        if len == 0 || len > RUN_MAX as u64 || first + len > limit {
            return None;
        }
        sum += len;
    }
    if sum != total {
        return None;
    }
    for i in 0..n {
        let first = le32(b, 512 + 8 * i) as u64;
        let len = le32(b, 512 + 8 * i + 4) as u64;
        for s in first..first + len {
            bit_set(want(), s);
        }
    }
    Some((n, total))
}

/// This start's list onto the card: the runs, then the header that makes
/// them a list, each read back. True when it is there and whole.
fn save(c: &Card, at: u64, i0: u64, cnt: u64, id: &[u8; 32], n: usize) -> bool {
    let b = rec_bytes();
    let r = runs();
    let mut total = 0u64;
    for i in 0..n {
        let (first, len) = unsafe { (r.add(2 * i).read_volatile(), r.add(2 * i + 1).read_volatile()) };
        b[512 + 8 * i..512 + 8 * i + 4].copy_from_slice(&first.to_le_bytes());
        b[512 + 8 * i + 4..512 + 8 * i + 8].copy_from_slice(&len.to_le_bytes());
        total += len as u64;
    }
    let secs = (n * 8 + 511) / 512;
    for x in b[512 + n * 8..512 + secs * 512].iter_mut() {
        *x = 0;
    }
    let hash = sha256::digest(&b[512..512 + n * 8]);
    build_header(&mut b[..512], i0, cnt, id, n, total, &hash);
    let w = rec_words();
    let mut k = 0usize;
    while k < secs {
        let m = (secs - k).min(256);
        if sd::write_blocks(c, at + 1 + k as u64, m, &w[(1 + k) * 128..(1 + k + m) * 128]).is_err() {
            return false;
        }
        k += m;
    }
    if sd::write_blocks(c, at, 1, &w[..128]).is_err() {
        return false;
    }
    // read back, a transfer at a time
    let mut k = 0usize;
    while k < 1 + secs {
        let m = (1 + secs - k).min(256);
        let sc = scratch();
        if sd::read_blocks(c, at + k as u64, m, &mut sc[..m * 128]).is_err() || sc[..m * 128] != w[k * 128..(k + m) * 128] {
            return false;
        }
        k += m;
    }
    true
}

fn mib(sectors: u64) -> u32 {
    ((sectors + 1024) / 2048) as u32
}

extern "C" fn worker() {
    work();
    ALIVE.store(false, Ordering::Release);
}

fn work() {
    let c = match unsafe { core::ptr::read_volatile(core::ptr::addr_of!(CARD)) } {
        Some(c) => c,
        None => return,
    };
    let (i0, cnt) = span();
    let at = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(VAULT)) } + AT_SECTORS;
    let t_start = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(T_START)) };
    let id = h3fs::table_id();
    // 1. what the last start asked for, read ahead of this one
    let stored = load(&c, at, i0, cnt, &id);
    let mut ahead = 0u64;
    if let Some((n, _)) = stored {
        for i in 0..n {
            if !learning() {
                break;
            }
            let (first, len) = {
                let b = rec_bytes();
                (le32(b, 512 + 8 * i) as u64, le32(b, 512 + 8 * i + 4) as usize)
            };
            // never while a reader waits for the card: its read comes first
            while sd::contended() && learning() {
                sched::pause();
            }
            if let Ok(read) = bcache::fill_blocks(&c, i0 + first, len, scratch()) {
                ahead += read as u64;
            }
        }
    }
    // 2. until the app's first frame is on the panel, or the time is up
    while learning() {
        if time::uptime_ms_raw().saturating_sub(t_start) >= LEARN_MS {
            LEARN.store(false, Ordering::Release);
            break;
        }
        WAKE.store(false, Ordering::Release);
        let _ = sched::block(chan(), Some(200));
    }
    // stopped (the machine is going over to HOM3 Linux): said, and gone
    if STOPPED.load(Ordering::Acquire) {
        puts("\n    warm: stopped, ");
        put_dec(mib(ahead));
        puts(" MiB read ahead of the app by then; the list on the card is kept as it is\n");
        return;
    }
    // 3. what this start asked for, against what the list held
    let (mut asked_n, mut missed, mut unused) = (0u64, 0u64, 0u64);
    for wd in 0..WORDS {
        let (a, b) = unsafe { (seen().add(wd).read_volatile(), want().add(wd).read_volatile()) };
        asked_n += a.count_ones() as u64;
        missed += (a & !b).count_ones() as u64;
        unused += (b & !a).count_ones() as u64;
    }
    let wanted = stored.map(|(_, t)| t).unwrap_or(0);
    let n_now = RUN_N.load(Ordering::Acquire);
    let rewrite = should_rewrite(stored.is_some(), asked_n, missed, wanted, unused) && n_now > 0;
    let wrote = rewrite && save(&c, at, i0, cnt, &id, n_now);
    // 4. said once
    puts("\n    warm: ");
    if stored.is_some() {
        put_dec(mib(ahead));
        puts(" MiB read ahead of the app (the list held ");
        put_dec(mib(wanted));
        puts(" MiB; this start asked for ");
        put_dec(mib(asked_n));
        puts(", ");
        put_dec(mib(missed));
        puts(" of it not in the list)");
    } else {
        puts("nothing was read ahead (no list from an earlier start of this image); this start asked for ");
        put_dec(mib(asked_n));
        puts(" MiB");
    }
    puts("; readers waited on the card ");
    put_dec(WAIT_N.load(Ordering::Relaxed));
    puts(" times, ");
    put_u64(WAIT_MS.load(Ordering::Relaxed));
    puts(" ms in all; ");
    if wrote {
        puts("this start's list is on the card for the next one (");
        put_dec(n_now as u32);
        puts(" runs");
        if FULL.load(Ordering::Acquire) {
            puts(", full");
        }
        puts(")\n");
    } else if rewrite {
        puts("the new list could not be written (the next start reads ahead nothing new)\n");
    } else {
        puts("the list is kept as it is\n");
    }
}
