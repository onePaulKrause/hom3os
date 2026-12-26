//! Sector cache in front of the card: direct-mapped, 384 MiB of 512-byte
//! sectors at BCACHE_BASE (outside .bss); tags are lba + 1 so the zeroed
//! .bss means empty. The image never changes while
//! HOM3OS runs, so cached sectors are never stale; `invalidate_all` exists
//! for the vault writer. Misses are read in one multi-block transfer per run.

use crate::sd::{self, Card, SdErr};

pub const BCACHE_BASE: usize = 0x9500_0000;
const SLOTS: usize = 786432; // 384 MiB
const NO_TAG: u32 = 0;

static mut TAGS: [u32; SLOTS] = [NO_TAG; SLOTS];
static mut HITS: u64 = 0;
static mut MISSES: u64 = 0;

fn slot_of(lba: u64) -> usize {
    (lba as usize) % SLOTS
}

fn slot_ptr(slot: usize) -> *mut u32 {
    (BCACHE_BASE + slot * 512) as *mut u32
}

/// Tag of a slot: the sector number + 1 it holds, 0 = empty.
fn tag(slot: usize) -> u64 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(TAGS[slot])) as u64 }
}

fn set_tag(slot: usize, lba_plus_one: u64) {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(TAGS[slot]), lba_plus_one as u32) }
}

fn bump(p: *mut u64) {
    unsafe { core::ptr::write_volatile(p, core::ptr::read_volatile(p) + 1) }
}

pub fn stats() -> (u64, u64) {
    unsafe { (core::ptr::read_volatile(core::ptr::addr_of!(HITS)), core::ptr::read_volatile(core::ptr::addr_of!(MISSES))) }
}

/// Every cached sector forgotten: the card changed under the cache (the
/// program store replaced by update.rs).
pub fn invalidate_all() {
    for i in 0..SLOTS {
        set_tag(i, NO_TAG as u64);
    }
}

// The cache is read from several cores at once (big image reads run without
// the kernel lock): a slot's tag and data change together, under this lock,
// with interrupts masked so a holder is never preempted (each hold copies at
// most one 512-byte sector).
static CLOCK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn clock() -> u64 {
    let daif: u64;
    unsafe {
        core::arch::asm!("mrs {}, daif", out(reg) daif);
        core::arch::asm!("msr daifset, #2");
    }
    while CLOCK.compare_exchange(false, true, core::sync::atomic::Ordering::Acquire, core::sync::atomic::Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
    daif
}

fn cunlock(daif: u64) {
    CLOCK.store(false, core::sync::atomic::Ordering::Release);
    if daif & (1 << 7) == 0 {
        unsafe { core::arch::asm!("msr daifclr, #2") }
    }
}

/// Copy sector `l` from the cache into `dst` if it is there; true when it was.
fn take(l: u64, dst: *mut u32) -> bool {
    let s = slot_of(l);
    let k = clock();
    let hit = tag(s) == l + 1;
    if hit {
        unsafe { core::ptr::copy_nonoverlapping(slot_ptr(s), dst, 128) };
    }
    cunlock(k);
    hit
}

fn cached(l: u64) -> bool {
    let s = slot_of(l);
    let k = clock();
    let hit = tag(s) == l + 1;
    cunlock(k);
    hit
}

/// Put sector `l` (from `src`) into its slot.
fn keep(l: u64, src: *const u32) {
    let s = slot_of(l);
    let k = clock();
    unsafe { core::ptr::copy_nonoverlapping(src, slot_ptr(s), 128) };
    set_tag(s, l + 1);
    cunlock(k);
}

/// Read `n` sectors from `lba` into `out` (n * 128 words), through the cache.
pub fn read_blocks(c: &Card, lba: u64, n: usize, out: &mut [u32]) -> Result<(), SdErr> {
    let n = n.min(out.len() / 128);
    // the boot's read-ahead learns what a start asks for (warm.rs)
    let learning = crate::warm::learning();
    if learning {
        crate::warm::asked(lba, n);
    }
    read_through(c, lba, n, out, learning).map(|_| ())
}

/// The read-ahead's own reads (warm.rs): the same road into the cache, not
/// learned from. Returns the sectors that had to come from the card.
pub fn fill_blocks(c: &Card, lba: u64, n: usize, out: &mut [u32]) -> Result<usize, SdErr> {
    let n = n.min(out.len() / 128);
    read_through(c, lba, n, out, false)
}

fn read_through(c: &Card, lba: u64, n: usize, out: &mut [u32], timed: bool) -> Result<usize, SdErr> {
    let mut i = 0usize;
    let mut from_card = 0usize;
    while i < n {
        if take(lba + i as u64, unsafe { out.as_mut_ptr().add(i * 128) }) {
            bump(core::ptr::addr_of_mut!(HITS));
            i += 1;
            continue;
        }
        // run of misses, at most 256 sectors, stopping at the next hit
        let mut run = 1usize;
        while i + run < n && run < 256 && !cached(lba + (i + run) as u64) {
            run += 1;
        }
        // The card read itself outside the cache's lock (the card has its
        // own). Once the card is this thread's, it looks again: another
        // thread may have read some of these very sectors while it waited.
        // Only the ones still missing, from the first, come off the card (the
        // rest are taken from the cache by the loop), and what is read goes
        // into the cache before the card is let go.
        let base = lba + i as u64;
        let t0 = if timed { crate::time::uptime_ms_raw() } else { 0 };
        let read = sd::read_blocks_once(
            c,
            base,
            run,
            &mut out[i * 128..(i + run) * 128],
            || {
                let mut m = 0usize;
                while m < run && !cached(base + m as u64) {
                    m += 1;
                }
                m
            },
            |d| {
                for k in 0..d.len() / 128 {
                    keep(base + k as u64, unsafe { d.as_ptr().add(k * 128) });
                }
            },
        )?;
        if timed {
            crate::warm::waited(crate::time::uptime_ms_raw().saturating_sub(t0));
        }
        if read == 0 {
            continue; // it came in while this thread waited: the loop takes it from the cache
        }
        bump(core::ptr::addr_of_mut!(MISSES));
        from_card += read;
        i += read;
    }
    Ok(from_card)
}

/// One sector through the cache.
pub fn read_block(c: &Card, lba: u64, out: &mut [u32; 128]) -> Result<(), SdErr> {
    read_blocks(c, lba, 1, out)
}
