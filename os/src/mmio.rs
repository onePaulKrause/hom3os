//! MMIO primitives for the native display path.
//!
//! Every access is one 32-bit volatile load/store. Rockchip "hiword" registers
//! (CRU, GRF, IOC, GPIO, PMU) carry a write-enable mask in bits [31:16], so a
//! field update is a single store and never a read-modify-write. Every poll is
//! bounded by the arch timer: nothing in the display path can spin forever.
//! (A load from an unpowered/unclocked block can still stall the bus; the
//! bring-up prints a breadcrumb before the first touch of each block so the
//! last UART line names the culprit if that ever happens.)

use crate::time;

#[inline(always)]
pub fn rd(a: usize) -> u32 {
    if crate::board::VM {
        return crate::virt::load(a);
    }
    unsafe { core::ptr::read_volatile(a as *const u32) }
}

/// A store with no journal entry (the journal's own replay, and anything that
/// must not be put back).
#[inline(always)]
pub fn raw_wr(a: usize, v: u32) {
    if crate::board::VM {
        return crate::virt::store(a, v);
    }
    unsafe { core::ptr::write_volatile(a as *mut u32, v) }
}

#[inline(always)]
pub fn wr(a: usize, v: u32) {
    journal::note(a, false);
    raw_wr(a, v);
}

/// `out.len()` bytes from `a` in the device DMA window. The window is not
/// cached, so every load is a trip to the memory: 16 bytes a trip, the last
/// few one by one. (Byte by byte, a stick gave 5 MiB a second, and most of
/// the time went here.)
pub fn from_dma(a: usize, out: &mut [u8]) {
    let whole = if a % 16 == 0 { out.len() / 16 * 16 } else { 0 };
    for (k, c) in out[..whole].chunks_exact_mut(16).enumerate() {
        let v = unsafe { core::ptr::read_volatile((a + 16 * k) as *const u128) };
        c.copy_from_slice(&v.to_le_bytes());
    }
    for (k, b) in out.iter_mut().enumerate().skip(whole) {
        *b = unsafe { core::ptr::read_volatile((a + k) as *const u8) };
    }
}

/// `data` into the device DMA window at `a`, the same way.
pub fn to_dma(a: usize, data: &[u8]) {
    let whole = if a % 16 == 0 { data.len() / 16 * 16 } else { 0 };
    for (k, c) in data[..whole].chunks_exact(16).enumerate() {
        let mut v = [0u8; 16];
        v.copy_from_slice(c);
        unsafe { core::ptr::write_volatile((a + 16 * k) as *mut u128, u128::from_le_bytes(v)) };
    }
    for (k, b) in data.iter().enumerate().skip(whole) {
        unsafe { core::ptr::write_volatile((a + k) as *mut u8, *b) };
    }
}

/// Rockchip write-mask register: set the bits of `mask` (low 16 bits) to `val`.
#[inline(always)]
pub fn hiword(a: usize, mask: u32, val: u32) {
    let m = mask & 0xFFFF;
    journal::note(a, true);
    raw_wr(a, (m << 16) | (val & m));
}

/// The leave-it-as-found journal: the first write HOM3OS makes to each clock,
/// reset, GRF, pin-mux or GPIO register records the value found there (the
/// power-on state, or what U-Boot left) and the write style. At the handoff
/// to HOM3 Linux the journal is replayed in reverse, so the kernel finds every
/// one of those registers as a boot loader with no display would have left
/// it. Masked registers get their whole low half back; plain registers (the
/// fractional dividers) their whole word. Not journaled: the CPU clusters'
/// CRUs (the cores keep their rate), the PMU (power domains have their own
/// sequencing), and every device's own registers (reset or re-initialised by
/// its driver).
pub mod journal {
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    const CAP: usize = 1024;
    #[derive(Clone, Copy)]
    pub struct Entry {
        pub addr: u32,
        pub old: u32,
        pub masked: bool,
        pub keep: bool, // first written while the display was brought up: the panel's
    }
    static mut LOG: [Entry; CAP] = [Entry { addr: 0, old: 0, masked: false, keep: false }; CAP];
    // While set, a register's first write is marked as the display's (keep):
    // the handoff that leaves the panel on for Linux does not put those back.
    static KEEP: AtomicBool = AtomicBool::new(false);

    /// Registers first written from now on belong to the display (on) / are
    /// ordinary (off). display.rs wraps its bring-up with it.
    pub fn keep_phase(on: bool) {
        KEEP.store(on, Ordering::Relaxed);
    }

    /// How many registers on record are the display's.
    pub fn kept() -> usize {
        let n = N.load(Ordering::Relaxed);
        let log = unsafe { &*core::ptr::addr_of!(LOG) };
        log[..n].iter().filter(|e| e.keep).count()
    }
    static N: AtomicUsize = AtomicUsize::new(0);
    static LOST: AtomicUsize = AtomicUsize::new(0);
    static LOCK: AtomicBool = AtomicBool::new(false);
    static OFF: AtomicBool = AtomicBool::new(false);

    /// Registers put back at the handoff: CRU, PHP CRU, PMU1 CRU, every GRF,
    /// every IOC (PMU1, PMU2, BUS, VCCIO1_4, VCCIO3_5, VCCIO2, VCCIO6 and the
    /// eMMC pins' own: the pins' functions, pulls and drive), GPIO0 and
    /// GPIO1-4 (the whole block in each case).
    pub fn tracked(a: usize) -> bool {
        (0xFD7C_0000..0xFD7C_6000).contains(&a)
            || (0xFD7C_8000..0xFD7C_C000).contains(&a)
            || (0xFD7F_0000..0xFD7F_6000).contains(&a)
            || (0xFD58_0000..0xFD5F_0000).contains(&a)
            || (0xFD5F_0000..0xFD5F_E000).contains(&a)
            || (0xFD8A_0000..0xFD8A_1000).contains(&a)
            || ((0xFEC2_0000..0xFEC6_0000).contains(&a) && a & 0xFFFF < 0x100)
    }

    /// Record the value at `a` before HOM3OS's first write to it.
    #[inline(always)]
    pub fn note(a: usize, masked: bool) {
        if !tracked(a) || OFF.load(Ordering::Relaxed) {
            return;
        }
        note_slow(a, masked);
    }

    /// IRQs masked while the lock is held: a handler on this core that writes a
    /// tracked register (a GPIO interrupt acknowledge) would otherwise spin on
    /// a lock its own interrupted code holds. Other cores just wait a moment.
    #[inline(never)]
    fn note_slow(a: usize, masked: bool) {
        let daif: u64;
        unsafe {
            core::arch::asm!("mrs {}, daif", out(reg) daif);
            core::arch::asm!("msr daifset, #2");
        }
        while LOCK.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {}
        let n = N.load(Ordering::Relaxed);
        let log = unsafe { &mut *core::ptr::addr_of_mut!(LOG) };
        let mut seen = false;
        for e in log[..n].iter() {
            if e.addr == a as u32 {
                seen = true;
                break;
            }
        }
        if !seen {
            if n < CAP {
                log[n] = Entry { addr: a as u32, old: super::rd(a), masked, keep: KEEP.load(Ordering::Relaxed) };
                N.store(n + 1, Ordering::Relaxed);
            } else {
                LOST.fetch_add(1, Ordering::Relaxed);
            }
        }
        LOCK.store(false, Ordering::Release);
        if daif & (1 << 7) == 0 {
            unsafe { core::arch::asm!("msr daifclr, #2") }
        }
    }

    /// How many registers are on record, and how many first writes were lost
    /// to a full journal.
    pub fn count() -> (usize, usize) {
        (N.load(Ordering::Relaxed), LOST.load(Ordering::Relaxed))
    }

    /// Put every journaled register back, last written first, and stop
    /// journaling (nothing after this is meant to be undone). Returns the
    /// number restored.
    pub fn restore() -> usize {
        restore_inner(false)
    }

    /// The same, leaving the display's registers (keep) as they are: the
    /// panel stays powered, reset released, lit and driven, for a Linux
    /// whose tree says the panel is already on. Returns the number put back.
    pub fn restore_keeping_display() -> usize {
        restore_inner(true)
    }

    /// The write that puts one journaled register back: (value, whether to
    /// write at all). A write-masked register carries its mask in the high
    /// half, so kept bits are simply left out of the mask; a plain register
    /// with kept bits is merged with what is there now.
    pub fn put_back(old: u32, masked: bool, now: u32, keep: u32) -> (u32, bool) {
        if masked {
            let k = keep & 0xFFFF;
            ((old & 0xFFFF & !k) | ((0xFFFF & !k) << 16), k != 0xFFFF)
        } else {
            ((old & !keep) | (now & keep), keep != 0xFFFF_FFFF)
        }
    }

    /// The handoff that holds the panel's link. Clock, reset and GRF
    /// registers first written while the panel was brought up stay as HOM3OS
    /// runs them (the DSI host and its PHY go on holding the lanes in their
    /// stop state); every pin register (mux, pulls, GPIO level and
    /// direction) goes back except the bits in `keep` (the panel's power and
    /// reset lines); everything else goes back whole.
    pub fn restore_holding_link(keep: &[(usize, u32)]) -> usize {
        restore_full(false, true, keep)
    }

    /// Pin registers: every IOC block (mux, pulls, drive) and the GPIO banks.
    pub fn is_pin_reg(a: usize) -> bool {
        (0xFD5F_0000..0xFD5F_E000).contains(&a) || (0xFD8A_0000..0xFD8A_1000).contains(&a) || (0xFEC2_0000..0xFEC6_0000).contains(&a)
    }

    fn restore_inner(keep_display: bool) -> usize {
        restore_full(keep_display, false, &[])
    }

    fn restore_full(keep_display: bool, hold_link: bool, keep: &[(usize, u32)]) -> usize {
        OFF.store(true, Ordering::Relaxed);
        let n = N.load(Ordering::Relaxed);
        let log = unsafe { &*core::ptr::addr_of!(LOG) };
        let mut put = 0;
        for e in log[..n].iter().rev() {
            let a = e.addr as usize;
            if e.keep && (keep_display || (hold_link && !is_pin_reg(a))) {
                continue;
            }
            let mut k = 0u32;
            for &(ka, km) in keep {
                if ka == a {
                    k |= km;
                }
            }
            let now = if k != 0 && !e.masked { super::rd(a) } else { 0 };
            let (v, write) = put_back(e.old, e.masked, now, k);
            if write {
                super::raw_wr(a, v);
            }
            put += 1;
        }
        put
    }
}

/// Plain read-modify-write for registers without a write mask.
#[inline(always)]
pub fn rmw(a: usize, clear: u32, set: u32) {
    let v = (rd(a) & !clear) | set;
    wr(a, v);
}

/// Poll `f` until it returns true or `us` microseconds elapse.
/// Returns the final verdict (one last check after the deadline).
pub fn poll_us<F: FnMut() -> bool>(us: u64, mut f: F) -> bool {
    let deadline = time::Deadline::after_us(us);
    loop {
        if f() {
            return true;
        }
        if deadline.expired() {
            return f();
        }
        core::hint::spin_loop();
    }
}

static mut VERBOSE: bool = false;

/// `hom3os.verbose=on`: bring-up register dumps on the console.
pub fn set_verbose(on: bool) {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(VERBOSE), on) };
}

pub fn verbose() -> bool {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(VERBOSE)) }
}

/// Print "    name [addr] = value" (verbose boots only) and return the value.
pub fn show(name: &str, a: usize) -> u32 {
    let v = rd(a);
    if !verbose() {
        return v;
    }
    crate::puts("    ");
    crate::puts(name);
    crate::puts(" [");
    crate::put_hex32(a as u32);
    crate::puts("] = ");
    crate::put_hex32(v);
    crate::puts("\n");
    v
}

/// Print "    name = value" for an already-read or computed value (verbose boots only).
pub fn note(name: &str, v: u32) {
    if !verbose() {
        return;
    }
    crate::puts("    ");
    crate::puts(name);
    crate::puts(" = ");
    crate::put_hex32(v);
    crate::puts("\n");
}

/// Print "    name = <decimal>" for a computed quantity (verbose boots only).
pub fn note_dec(name: &str, v: u64) {
    if !verbose() {
        return;
    }
    crate::puts("    ");
    crate::puts(name);
    crate::puts(" = ");
    crate::put_u64(v);
    crate::puts("\n");
}
