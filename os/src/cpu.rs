//! Cores and the big kernel lock.
//!
//! HOM3OS runs every core in one address space at one exception level, and
//! every thread keeps its state as an exception frame on its own stack, so a
//! thread can resume on any core. Kernel data is protected by one recursive
//! ticket lock, taken on every exception entry (system calls, interrupts,
//! faults) and inside gic::critical. Code that relied on masked interrupts on
//! one core is therefore correct on eight: the lock gives it the same
//! exclusion against the other cores.
//!
//! While multi-core is off (before the other cores are started, or with
//! `hom3os.smp=off`) the lock is a no-op and the single-core path is exactly
//! what it was.
//!
//! Rules: the lock is only taken with interrupts masked on this core; a
//! thread switch carries the lock depth with the thread (sched.rs), so a
//! thread that blocks inside a system call holds the lock again when it is
//! resumed, on whichever core.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

pub const NCPU: usize = 8;
const NONE: u32 = 0xFF;

static SMP: AtomicBool = AtomicBool::new(false);
static ONLINE: AtomicU32 = AtomicU32::new(1);
static NEXT: AtomicU32 = AtomicU32::new(0);
static SERVING: AtomicU32 = AtomicU32::new(0);
static OWNER: AtomicU32 = AtomicU32::new(NONE);
// Who holds the lock and since when (the counter at the 0 -> 1 take), and
// what for (a tag the holder sets: a system call's number): read by a waiter
// that has waited too long, to say who froze the machine.
static SINCE: AtomicU64 = AtomicU64::new(0);
static TAG: AtomicU64 = AtomicU64::new(0);
static SAID: AtomicU32 = AtomicU32::new(u32::MAX); // the ticket last reported (once per hold)
/// A waiter reports after this long (the counter runs at 24 MHz).
const REPORT_TICKS: u64 = 2 * 24_000_000;

fn counter() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, cntpct_el0", out(reg) v) };
    v
}

/// What the holder is doing, for a waiter's report: (kind << 56) | detail.
/// 1 = a system call (detail: its number and the thread), 2 = an interrupt.
pub fn set_tag(tag: u64) {
    if OWNER.load(Ordering::Relaxed) == id() as u32 {
        TAG.store(tag, Ordering::Relaxed);
    }
}

fn dec(mut v: u64, put: &mut dyn FnMut(&[u8])) {
    let mut d = [0u8; 20];
    let mut k = 20;
    loop {
        k -= 1;
        d[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    put(&d[k..]);
}

/// One line straight to the UART, no lock: a waiter's report.
fn say(held_ms: u64, core: u32, tag: u64) {
    let mut line = [0u8; 120];
    let mut n = 0usize;
    let mut put = |s: &[u8]| {
        for &b in s {
            if n < line.len() {
                line[n] = b;
                n += 1;
            }
        }
    };
    put(b"\n!! kernel lock held ");
    dec(held_ms, &mut put);
    put(b" ms by core ");
    dec(core as u64, &mut put);
    match tag >> 56 {
        1 => {
            put(b" in system call ");
            dec(tag & 0xFFFF, &mut put);
            put(b" of thread ");
            dec((tag >> 16) & 0xFFFF, &mut put);
        }
        2 => put(b" in an interrupt"),
        _ => put(b" in kernel code"),
    }
    put(b" (the machine waits for it)\n");
    crate::uart_raw_write(&line[..n]);
}
static mut DEPTH: [u32; NCPU] = [0; NCPU];

/// This core's number, as Linux numbers them on the RK3588 (MPIDR Aff1):
/// 0-3 the A55s, 4-7 the A76s.
#[inline]
pub fn id() -> usize {
    let m: u64;
    unsafe { core::arch::asm!("mrs {}, mpidr_el1", out(reg) m) };
    ((m >> 8) & 0x7) as usize
}

/// Multi-core is running (the lock is real).
#[inline]
pub fn smp() -> bool {
    SMP.load(Ordering::Acquire)
}

/// Cores that run threads (bit per core).
pub fn online() -> u64 {
    ONLINE.load(Ordering::Acquire) as u64
}

pub fn set_online(mask: u64) {
    ONLINE.store((mask & 0xFF) as u32 | 1, Ordering::Release);
}

fn depth_p(c: usize) -> *mut u32 {
    unsafe { core::ptr::addr_of_mut!(DEPTH[c]) }
}

/// Take the kernel lock (recursive per core). Interrupts must be masked.
#[inline]
pub fn lock() {
    if !smp() {
        return;
    }
    let me = id() as u32;
    let p = depth_p(me as usize);
    if OWNER.load(Ordering::Relaxed) == me {
        unsafe { core::ptr::write_volatile(p, core::ptr::read_volatile(p) + 1) };
        return;
    }
    let ticket = NEXT.fetch_add(1, Ordering::Relaxed);
    let t0 = counter();
    let mut next_check = t0 + REPORT_TICKS;
    while SERVING.load(Ordering::Acquire) != ticket {
        core::hint::spin_loop();
        let now = counter();
        if now >= next_check {
            next_check = now + REPORT_TICKS;
            // this wait is long: say who holds the lock, once per hold
            let serving = SERVING.load(Ordering::Acquire);
            if SAID.swap(serving, Ordering::AcqRel) != serving {
                let held = now.saturating_sub(SINCE.load(Ordering::Relaxed)) / 24_000;
                say(held, OWNER.load(Ordering::Relaxed), TAG.load(Ordering::Relaxed));
            }
        }
    }
    OWNER.store(me, Ordering::Relaxed);
    SINCE.store(counter(), Ordering::Relaxed);
    TAG.store(0, Ordering::Relaxed);
    unsafe { core::ptr::write_volatile(p, 1) };
}

/// Leave the kernel lock entirely for a long stretch that needs none of the
/// state it guards (a card read into memory only this thread can reach yet),
/// so other cores' interrupts, ticks and system calls go on meanwhile.
/// Returns the depth `relock` restores; 0 when this core did not hold it.
pub fn unlock_all() -> u32 {
    if !smp() {
        return 0;
    }
    let me = id();
    let p = depth_p(me);
    let d = unsafe { core::ptr::read_volatile(p) };
    if d == 0 || OWNER.load(Ordering::Relaxed) != me as u32 {
        return 0;
    }
    unsafe { core::ptr::write_volatile(p, 0) };
    OWNER.store(NONE, Ordering::Relaxed);
    SERVING.fetch_add(1, Ordering::Release);
    d
}

/// Take the kernel lock back after `unlock_all`, at the depth it had.
/// Interrupts are masked while it waits for its turn (lock's rule: an
/// interrupt taken mid-wait would queue behind its own core and never run),
/// then put back as they were.
pub fn relock(d: u32) {
    if d == 0 {
        return;
    }
    let daif: u64;
    unsafe {
        core::arch::asm!("mrs {}, daif", out(reg) daif);
        core::arch::asm!("msr daifset, #2");
    }
    lock();
    set_depth(d);
    if daif & (1 << 7) == 0 {
        unsafe { core::arch::asm!("msr daifclr, #2") }
    }
}

/// Drop one level of the kernel lock; the last level releases it.
#[inline]
pub fn unlock() {
    if !smp() {
        return;
    }
    let me = id();
    let p = depth_p(me);
    let d = unsafe { core::ptr::read_volatile(p) };
    if d == 0 || OWNER.load(Ordering::Relaxed) != me as u32 {
        return;
    }
    unsafe { core::ptr::write_volatile(p, d - 1) };
    if d == 1 {
        OWNER.store(NONE, Ordering::Relaxed);
        SERVING.fetch_add(1, Ordering::Release);
    }
}

/// This core's lock depth (the scheduler moves it with threads).
pub fn depth() -> u32 {
    unsafe { core::ptr::read_volatile(depth_p(id())) }
}

/// Set this core's lock depth. Only the scheduler, while this core owns the
/// lock (depth >= 1 before and after).
pub fn set_depth(d: u32) {
    unsafe { core::ptr::write_volatile(depth_p(id()), d) };
}

/// Switch the lock on. Called once on core 0 from thread context (not inside
/// any critical section), after the other cores are waiting to start.
pub fn enable_smp() {
    unsafe { core::arch::asm!("msr daifset, #2") };
    SMP.store(true, Ordering::Release);
    unsafe { core::arch::asm!("dsb sy", "sev") };
    unsafe { core::arch::asm!("msr daifclr, #2") };
}
