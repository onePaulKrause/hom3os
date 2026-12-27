//! GICv3: the distributor (0xfe600000), each core's redistributor (core 0's at
//! 0xfe680000), the timer interrupt (the EL2 physical timer, PPI 26; PPI 30 at
//! EL1), interrupts between cores, and the dispatch of all of them. Registers
//! per the GICv3 architecture specification; bases and interrupt numbers from
//! the device tree.

use crate::exc::Frame;
use crate::mmio::{poll_us, rd, wr};

const GICD: usize = if crate::board::VM { crate::virt::GICD } else { 0xFE60_0000 };
const GICR: usize = if crate::board::VM { crate::virt::GICR } else { 0xFE68_0000 }; // core 0 RD_base; SGI_base = +0x10000
const GICD_CTLR: usize = 0x000;
const GICD_ISENABLER: usize = 0x100;
const GICD_ICENABLER: usize = 0x180;
const GICD_IPRIORITYR: usize = 0x400;
const GICD_IROUTER: usize = 0x6100;
const GICR_WAKER: usize = 0x014;
const SGI_IGROUPR0: usize = 0x10000 + 0x080;
const SGI_ISENABLER0: usize = 0x10000 + 0x100;
const SGI_ICENABLER0: usize = 0x10000 + 0x180;
const SGI_IPRIORITYR: usize = 0x10000 + 0x400;

pub const INTID_SGI_RESCHED: u32 = 0;
pub const INTID_TIMER_EL2: u32 = 26; // CNTHP (hyp physical)
pub const INTID_TIMER_VIRT: u32 = 27; // CNTV (virtual, CNTVOFF = 0)
pub const INTID_TIMER_EL1: u32 = 30; // CNTP (non-secure physical)
static mut WORKING_TIMER: u32 = 0; // first timer whose interrupt reached us
/// i2s@fe470000: interrupts = <GIC_SPI 180 LEVEL_HIGH>
pub const INTID_I2S0: u32 = 32 + 180;

/// The scheduler's tick, every 4 ms, in the counter's own beats (24 MHz on the RK3588).
static mut TICK: u64 = 24_000 * 4;

static mut EL: u64 = 2;
static mut COUNTS: [u32; 4] = [0; 4]; // timer, sgi, i2s, other
static mut RD: usize = GICR; // our redistributor frame (found by MPIDR)
static mut RD_INDEX: u32 = 0;
static mut MPIDR: u64 = 0;
static mut WAKE_OK: bool = false;
static mut ENTRIES: u32 = 0; // IRQ handler entries
static mut SPURIOUS: u32 = 0;
static mut LAST_IAR: u64 = 0;
const GICR_TYPER: usize = 0x008;
const GICR_STRIDE: usize = 0x20000;
const SGI_ISPENDR0: usize = 0x10000 + 0x200;

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

pub fn mpidr() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, mpidr_el1", out(reg) v) }
    v
}

/// Affinity as the GICR_TYPER / ICC_SGI1R layout: aff3<<24 | aff2<<16 | aff1<<8 | aff0.
fn aff_packed(m: u64) -> u32 {
    (((m >> 32) & 0xFF) << 24) as u32 | ((m & 0xFF_FFFF) as u32)
}

fn rd_base() -> usize {
    rv(core::ptr::addr_of!(RD))
}

/// A redistributor frame's 64-bit GICR_TYPER: whose it is.
fn typer(base: usize) -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("ldr {}, [{}]", out(reg) v, in(reg) base + GICR_TYPER) };
    v
}

/// Walk the redistributor frames and pick the one whose TYPER affinity is ours.
fn find_redistributor(m: u64) -> (usize, u32) {
    let want = aff_packed(m);
    let mut n = 0usize;
    loop {
        let base = GICR + n * GICR_STRIDE;
        let typer = typer(base);
        if (typer >> 32) as u32 == want {
            return (base, n as u32);
        }
        if typer & (1 << 4) != 0 || n >= 7 {
            break; // Last
        }
        n += 1;
    }
    (GICR, 0xFF) // not found: frame 0, flagged
}

fn priority(intid: u32, base: usize) {
    let reg = base + (intid as usize & !3);
    let shift = (intid & 3) * 8;
    let v = (rd(reg) & !(0xFF << shift)) | (0x80 << shift);
    wr(reg, v);
}

/// Does this processor have GICv3's own registers? The RK3588's do; a virtual
/// machine has them when it is started with a GICv3.
pub fn there() -> bool {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, id_aa64pfr0_el1", out(reg) v) };
    v >> 24 & 0xF != 0
}

/// Bring up the CPU interface, wake the redistributor, enable our interrupts.
pub fn init(el: u64) {
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(EL), el);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(TICK), crate::time::cntfrq().max(1000) / 250);
        // ICC_SRE_EL2: SRE | DFB | DIB | Enable
        if el == 2 {
            core::arch::asm!("msr S3_4_C12_C9_5, {}", "isb", in(reg) 0xFu64);
        }
        core::arch::asm!("msr S3_0_C12_C12_5, {}", "isb", in(reg) 0x7u64); // ICC_SRE_EL1 (RAO/WI when SRE_EL2.SRE)
        if el == 1 {
            core::arch::asm!("msr S3_0_C12_C12_5, {}", "isb", in(reg) 0x7u64); // ICC_SRE_EL1
        }
    }
    // Route physical IRQ/FIQ to EL2. With IMO = 0 they target EL1, and an
    // interrupt targeting a lower EL than the one executing is held, never
    // taken (ISR_EL1.I = 1, no exception).
    if el == 2 {
        unsafe {
            let mut hcr: u64;
            core::arch::asm!("mrs {}, hcr_el2", out(reg) hcr);
            hcr |= (1 << 4) | (1 << 3); // IMO | FMO
            core::arch::asm!("msr hcr_el2, {}", "isb", in(reg) hcr);
        }
    }
    // distributor: ARE_NS then EnableGrp1A (non-secure view)
    wr(GICD + GICD_CTLR, 1 << 4);
    wr(GICD + GICD_CTLR, (1 << 4) | (1 << 1));
    // our redistributor: the frame whose affinity matches MPIDR (m6a assumed frame 0)
    let m = mpidr();
    wv(core::ptr::addr_of_mut!(MPIDR), m);
    let (base, idx) = find_redistributor(m);
    wv(core::ptr::addr_of_mut!(RD), base);
    wv(core::ptr::addr_of_mut!(RD_INDEX), idx);
    // wake it: clear ProcessorSleep, wait for ChildrenAsleep == 0
    wr(base + GICR_WAKER, rd(base + GICR_WAKER) & !(1 << 1));
    let woke = poll_us(10_000, || rd(base + GICR_WAKER) & (1 << 2) == 0);
    wv(core::ptr::addr_of_mut!(WAKE_OK), woke);
    // SGIs/PPIs: group 1 (write ignored with EL3 present; BL31 sets NS G1), priority, enable
    wr(base + SGI_IGROUPR0, 0xFFFF_FFFF);
    // every core timer there is gets enabled; whichever interrupt arrives
    // first becomes the tick source (see handle_irq), the others are stopped
    let mut on = 1 << INTID_SGI_RESCHED;
    priority(INTID_SGI_RESCHED, base + SGI_IPRIORITYR);
    for t in timers() {
        priority(*t, base + SGI_IPRIORITYR);
        on |= 1 << *t;
    }
    wr(base + SGI_ISENABLER0, on);
    if el == 2 {
        unsafe { core::arch::asm!("msr S3_4_C14_C0_3, {}", in(reg) 0u64) } // CNTVOFF_EL2 = 0
    }
    unsafe {
        core::arch::asm!("msr S3_0_C4_C6_0, {}", in(reg) 0xF0u64); // ICC_PMR_EL1
        core::arch::asm!("msr S3_0_C12_C12_3, {}", in(reg) 0u64); // ICC_BPR1_EL1
        core::arch::asm!("msr S3_0_C12_C12_7, {}", "isb", in(reg) 1u64); // ICC_IGRPEN1_EL1
    }
}

/// The core timers the tick can come from here. Every board starts HOM3OS at
/// EL2, which has all three. Below it the EL2 timer is not there to be
/// touched, and in a virtual machine only the virtual one is certain (a Mac's
/// hypervisor gives a guest no other).
fn timers() -> &'static [u32] {
    if rv(core::ptr::addr_of!(EL)) == 2 {
        &[INTID_TIMER_EL2, INTID_TIMER_VIRT, INTID_TIMER_EL1]
    } else if crate::board::VM {
        &[INTID_TIMER_VIRT]
    } else {
        &[INTID_TIMER_VIRT, INTID_TIMER_EL1]
    }
}

/// Enable a shared peripheral interrupt, routed to core 0.
pub fn enable_spi(intid: u32) {
    let n = (intid / 32) as usize;
    priority(intid, GICD + GICD_IPRIORITYR);
    unsafe {
        core::arch::asm!("str xzr, [{}]", in(reg) GICD + GICD_IROUTER + 8 * intid as usize);
    }
    wr(GICD + GICD_ISENABLER + 4 * n, 1 << (intid % 32));
}

pub fn disable_spi(intid: u32) {
    let n = (intid / 32) as usize;
    wr(GICD + GICD_ICENABLER + 4 * n, 1 << (intid % 32));
}

/// Program one timer: TVAL then ENABLE (IMASK clear). 26 = CNTHP (EL2 only),
/// 27 = CNTV, 30 = CNTP; the last two are EL0 registers reachable from EL1/EL2.
pub fn timer_arm_one(intid: u32) {
    unsafe {
        match intid {
            INTID_TIMER_EL2 => {
                core::arch::asm!("msr S3_4_C14_C2_0, {}", in(reg) rv(core::ptr::addr_of!(TICK))); // CNTHP_TVAL_EL2
                core::arch::asm!("msr S3_4_C14_C2_1, {}", in(reg) 1u64); // CNTHP_CTL_EL2
            }
            INTID_TIMER_VIRT => {
                core::arch::asm!("msr S3_3_C14_C3_0, {}", in(reg) rv(core::ptr::addr_of!(TICK))); // CNTV_TVAL_EL0
                core::arch::asm!("msr S3_3_C14_C3_1, {}", in(reg) 1u64); // CNTV_CTL_EL0
            }
            _ => {
                core::arch::asm!("msr S3_3_C14_C2_0, {}", in(reg) rv(core::ptr::addr_of!(TICK))); // CNTP_TVAL_EL0
                core::arch::asm!("msr S3_3_C14_C2_1, {}", in(reg) 1u64); // CNTP_CTL_EL0
            }
        }
    }
}

pub fn timer_stop_one(intid: u32) {
    unsafe {
        match intid {
            INTID_TIMER_EL2 => core::arch::asm!("msr S3_4_C14_C2_1, {}", in(reg) 0u64),
            INTID_TIMER_VIRT => core::arch::asm!("msr S3_3_C14_C3_1, {}", in(reg) 0u64),
            _ => core::arch::asm!("msr S3_3_C14_C2_1, {}", in(reg) 0u64),
        }
    }
}

fn timer_ctl(intid: u32) -> u64 {
    let v: u64;
    unsafe {
        match intid {
            INTID_TIMER_EL2 => core::arch::asm!("mrs {}, S3_4_C14_C2_1", out(reg) v),
            INTID_TIMER_VIRT => core::arch::asm!("mrs {}, S3_3_C14_C3_1", out(reg) v),
            _ => core::arch::asm!("mrs {}, S3_3_C14_C2_1", out(reg) v),
        }
    }
    v
}

/// Arm the tick: the timer that has proven to deliver, or all of them until one does.
pub fn timer_arm() {
    let w = rv(core::ptr::addr_of!(WORKING_TIMER));
    if w != 0 {
        timer_arm_one(w);
        return;
    }
    for t in timers() {
        timer_arm_one(*t);
    }
}

pub fn working_timer() -> u32 {
    rv(core::ptr::addr_of!(WORKING_TIMER))
}

/// Send SGI `intid` to ourselves (this core's affinity, IRM = 0).
pub fn sgi_self(intid: u32) {
    let m = mpidr();
    let a0 = m & 0xF;
    let v: u64 = ((intid as u64) << 24) | (1 << a0) | (((m >> 8) & 0xFF) << 16) | (((m >> 16) & 0xFF) << 32) | (((m >> 32) & 0xFF) << 48);
    unsafe {
        core::arch::asm!("msr S3_0_C12_C11_5, {}", "isb", in(reg) v); // ICC_SGI1R_EL1
    }
}

/// Send SGI `intid` to core `cpu` (RK3588: MPIDR Aff1 = core, Aff0 = 0; a
/// virtual machine counts its cores in Aff0, a bit each here).
pub fn sgi_to(cpu: usize, intid: u32) {
    let to = if crate::board::CORE_SHIFT == 0 { 1u64 << (cpu & 0xF) } else { 1 | (((cpu as u64) & 0xFF) << 16) };
    let v: u64 = ((intid as u64) << 24) | to;
    unsafe {
        core::arch::asm!("msr S3_0_C12_C11_5, {}", "isb", in(reg) v); // ICC_SGI1R_EL1
    }
}

/// Per-core GIC setup on a secondary core (core 0 ran init()): system
/// register interface, IRQs to EL2, this core's redistributor awake, the
/// reschedule SGI and the tick timer's PPI enabled, priority mask open.
/// Returns false if the redistributor did not wake.
pub fn init_secondary(el: u64) -> bool {
    unsafe {
        if el == 2 {
            core::arch::asm!("msr S3_4_C12_C9_5, {}", "isb", in(reg) 0xFu64); // ICC_SRE_EL2
        }
        core::arch::asm!("msr S3_0_C12_C12_5, {}", "isb", in(reg) 0x7u64); // ICC_SRE_EL1
        if el == 2 {
            let mut hcr: u64;
            core::arch::asm!("mrs {}, hcr_el2", out(reg) hcr);
            hcr |= (1 << 4) | (1 << 3); // IMO | FMO
            core::arch::asm!("msr hcr_el2, {}", "isb", in(reg) hcr);
            core::arch::asm!("msr S3_4_C14_C0_3, {}", in(reg) 0u64); // CNTVOFF_EL2 = 0
        }
    }
    let (base, _) = find_redistributor(mpidr());
    wr(base + GICR_WAKER, rd(base + GICR_WAKER) & !(1 << 1));
    let woke = poll_us(10_000, || rd(base + GICR_WAKER) & (1 << 2) == 0);
    wr(base + SGI_IGROUPR0, 0xFFFF_FFFF);
    let timer = working_timer();
    for t in [timer, INTID_SGI_RESCHED].iter() {
        priority(*t, base + SGI_IPRIORITYR);
    }
    wr(base + SGI_ISENABLER0, (1 << timer) | (1 << INTID_SGI_RESCHED));
    unsafe {
        core::arch::asm!("msr S3_0_C4_C6_0, {}", in(reg) 0xF0u64); // ICC_PMR_EL1
        core::arch::asm!("msr S3_0_C12_C12_3, {}", in(reg) 0u64); // ICC_BPR1_EL1
        core::arch::asm!("msr S3_0_C12_C12_7, {}", "isb", in(reg) 1u64); // ICC_IGRPEN1_EL1
    }
    woke
}

/// A per-core interrupt (SGI or PPI) on for the calling core only.
pub fn enable_local(intid: u32) {
    let (base, _) = find_redistributor(mpidr());
    priority(intid, base + SGI_IPRIORITYR);
    wr(base + SGI_ISENABLER0, 1 << intid);
}

/// ... and off again.
pub fn disable_local(intid: u32) {
    let (base, _) = find_redistributor(mpidr());
    wr(base + SGI_ICENABLER0, 1 << intid);
}

pub fn irq_enable() {
    unsafe { core::arch::asm!("msr daifclr, #6") } // IRQ + SError
}

/// Run `f` with IRQs masked and the kernel lock held (cpu.rs; a no-op while
/// multi-core is off); restores the previous mask.
pub fn critical<T>(f: impl FnOnce() -> T) -> T {
    let daif: u64;
    unsafe {
        core::arch::asm!("mrs {}, daif", out(reg) daif);
        core::arch::asm!("msr daifset, #2");
    }
    crate::cpu::lock();
    let r = f();
    crate::cpu::unlock();
    if daif & (1 << 7) == 0 {
        unsafe { core::arch::asm!("msr daifclr, #2") }
    }
    r
}

fn bump(i: usize) {
    unsafe {
        let p = core::ptr::addr_of_mut!(COUNTS[i]);
        core::ptr::write_volatile(p, core::ptr::read_volatile(p).wrapping_add(1));
    }
}

pub fn counts() -> [u32; 4] {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(COUNTS)) }
}

static mut POLLED: bool = false;

/// Interrupt-source dispatch shared by the exception path and polled mode.
static mut UART_INTID: u32 = 0;

pub fn set_uart_intid(intid: u32) {
    wv(core::ptr::addr_of_mut!(UART_INTID), intid);
}

fn dispatch(intid: u32) {
    if intid != 0 && intid == rv(core::ptr::addr_of!(UART_INTID)) {
        bump(3);
        crate::uart_rx_irq();
        return;
    }
    match intid {
        // the virtual timer on core 7 while a guest lives there (hv.rs)
        INTID_TIMER_VIRT if crate::hv::vtimer_here() => crate::hv::vtimer_irq(),
        INTID_TIMER_EL2 | INTID_TIMER_VIRT | INTID_TIMER_EL1 if crate::cpu::id() != 0 => {
            // another core's tick: re-arm and time-slice; timekeeping is core 0's.
            // Only the tick source is re-armed: a stray from another timer (the
            // virtual one is a guest's) is left stopped
            let w = rv(core::ptr::addr_of!(WORKING_TIMER));
            if w == 0 || intid == w {
                timer_arm_one(intid);
                crate::sched::request();
            } else {
                timer_stop_one(intid);
            }
        }
        INTID_TIMER_EL2 | INTID_TIMER_VIRT | INTID_TIMER_EL1 => {
            bump(0);
            let w = rv(core::ptr::addr_of!(WORKING_TIMER));
            let at_el2 = rv(core::ptr::addr_of!(EL)) == 2;
            // The first delivery decides the tick source, except that at EL2 the
            // EL2 timer is preferred over the virtual one: the virtual timer is a
            // guest's (`vm`). Which of two timers armed for the same moment is
            // delivered first is a race, and losing it leaves none for
            // a guest, so a virtual first delivery at EL2 is taken provisionally
            // with the EL2 timer kept armed, and the EL2 timer's first delivery,
            // a tick later, takes over and silences the virtual one.
            let take = w == 0 || (at_el2 && w == INTID_TIMER_VIRT && intid == INTID_TIMER_EL2);
            if take {
                wv(core::ptr::addr_of_mut!(WORKING_TIMER), intid);
                for t in timers() {
                    let keep_el2 = at_el2 && intid == INTID_TIMER_VIRT && *t == INTID_TIMER_EL2;
                    if *t != intid && !keep_el2 {
                        timer_stop_one(*t);
                    }
                }
            } else if intid != w {
                // the EL2 timer still armed after a provisional virtual pick, or a
                // stray: not the tick; no re-arm for it
                return;
            }
            if intid == rv(core::ptr::addr_of!(WORKING_TIMER)) || take {
                timer_arm_one(intid);
                crate::sched::tick();
            }
            if at_el2 && w == INTID_TIMER_VIRT && intid == INTID_TIMER_EL2 {
                // took over from the provisional virtual pick: keep the EL2 one armed
                timer_arm_one(INTID_TIMER_EL2);
            }
        }
        INTID_SGI_RESCHED => {
            bump(1);
            crate::sched::request();
        }
        INTID_I2S0 => {
            bump(2);
            crate::audio::irq();
        }
        x if x != 0 && x == crate::screen::vsync_intid() => {
            bump(2);
            crate::screen::vsync_irq();
        }
        x if x != 0 && x == crate::touch::irq_intid() => {
            bump(2);
            crate::touch::irq();
        }
        _ => bump(3),
    }
}

/// Acknowledge every pending group-1 interrupt, dispatch, EOI; then let the
/// scheduler decide which frame to resume.
pub fn handle_irq(frame: *mut Frame) -> *mut Frame {
    wv(core::ptr::addr_of_mut!(ENTRIES), rv(core::ptr::addr_of!(ENTRIES)).wrapping_add(1));
    crate::random::came();
    loop {
        let iar: u64;
        unsafe { core::arch::asm!("mrs {}, S3_0_C12_C12_0", out(reg) iar) } // ICC_IAR1_EL1
        wv(core::ptr::addr_of_mut!(LAST_IAR), iar);
        let intid = (iar & 0xFF_FFFF) as u32;
        if intid >= 1020 {
            wv(core::ptr::addr_of_mut!(SPURIOUS), rv(core::ptr::addr_of!(SPURIOUS)).wrapping_add(1));
            break; // spurious / none pending
        }
        dispatch(intid);
        unsafe { core::arch::asm!("msr S3_0_C12_C12_1, {}", in(reg) iar) } // ICC_EOIR1_EL1
    }
    // a program asked to end whose main thread is in its own code: it leaves
    // through the exit trampoline as this interrupt returns (proc.rs)
    crate::proc::end_at_irq(frame);
    crate::sched::after_irq(frame)
}

/// Poll the CPU interface once: acknowledge, dispatch and EOI one pending
/// group-1 interrupt without an exception. Returns the INTID it handled.
pub fn poll_once() -> Option<u32> {
    let iar: u64;
    unsafe { core::arch::asm!("mrs {}, S3_0_C12_C12_0", out(reg) iar) }
    let intid = (iar & 0xFF_FFFF) as u32;
    if intid >= 1020 {
        return None;
    }
    wv(core::ptr::addr_of_mut!(LAST_IAR), iar);
    dispatch(intid);
    unsafe { core::arch::asm!("msr S3_0_C12_C12_1, {}", in(reg) iar) }
    Some(intid)
}

/// Polled mode: the main loop calls this every iteration when exceptions
/// never arrived; ticks and the FIFO refill still happen, threads do not run.
pub fn poll_service() -> u32 {
    let mut n = 0;
    while n < 8 && poll_once().is_some() {
        n += 1;
    }
    n
}

pub fn set_polled(on: bool) {
    wv(core::ptr::addr_of_mut!(POLLED), on);
}

pub fn polled() -> bool {
    rv(core::ptr::addr_of!(POLLED))
}

/// ICC_HPPIR1_EL1: the CPU interface's own highest-priority pending group-1
/// interrupt (1023 = none) — the direct answer to "does the CPU interface see it".
pub fn hppir1() -> u32 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, S3_0_C12_C12_2", out(reg) v) }
    (v & 0xFF_FFFF) as u32
}

pub fn entries() -> u32 {
    rv(core::ptr::addr_of!(ENTRIES))
}

/// Software-generated interrupt to ourselves, then report whether it pended
/// and whether the exception path ran: separates "GIC" from "core routing".
pub fn sgi_test() -> (bool, u32) {
    let before = entries();
    sgi_self(INTID_SGI_RESCHED);
    crate::time::delay_us(1_000);
    let pend = rd(rd_base() + SGI_ISPENDR0) & (1 << INTID_SGI_RESCHED) != 0;
    (pend, entries().wrapping_sub(before))
}

fn sysreg(name: &str, v: u64) {
    crate::puts("    ");
    crate::puts(name);
    crate::puts(" = ");
    crate::put_hex(v);
    crate::puts("\n");
}

/// (any timer condition met (ISTATUS), any timer PPI pending at the redistributor)
pub fn timer_state() -> (bool, bool) {
    let met = timers().iter().any(|&t| timer_ctl(t) & (1 << 2) != 0);
    let pend = rd(rd_base() + SGI_ISPENDR0) & timers().iter().fold(0, |m, &t| m | 1 << t) != 0;
    (met, pend)
}

/// Everything between the timer and the handler, read back from the hardware.
pub fn dump() {
    if rv(core::ptr::addr_of!(EL)) != 2 {
        crate::puts("    HOM3OS runs at EL1 here, and these registers can be read at EL2 alone\n");
        return;
    }
    let (mut v1, mut v2, mut v3, mut v4, mut v5, mut v6, mut v7, mut v8, mut v9): (u64, u64, u64, u64, u64, u64, u64, u64, u64) = (0, 0, 0, 0, 0, 0, 0, 0, 0);
    let (mut hcr, mut sctlr, mut icc_ctlr, mut bpr1): (u64, u64, u64, u64) = (0, 0, 0, 0);
    unsafe {
        core::arch::asm!("mrs {}, currentel", out(reg) v1);
        core::arch::asm!("mrs {}, daif", out(reg) v2);
        core::arch::asm!("mrs {}, S3_4_C12_C9_5", out(reg) v3); // ICC_SRE_EL2
        core::arch::asm!("mrs {}, S3_0_C4_C6_0", out(reg) v4); // ICC_PMR_EL1
        core::arch::asm!("mrs {}, S3_0_C12_C12_7", out(reg) v5); // ICC_IGRPEN1_EL1
        core::arch::asm!("mrs {}, S3_0_C12_C11_3", out(reg) v6); // ICC_RPR_EL1
        core::arch::asm!("mrs {}, S3_4_C14_C2_1", out(reg) v7); // CNTHP_CTL_EL2
        core::arch::asm!("mrs {}, S3_4_C14_C2_0", out(reg) v8); // CNTHP_TVAL_EL2
        core::arch::asm!("mrs {}, S3_4_C14_C1_0", out(reg) v9); // CNTHCTL_EL2
        core::arch::asm!("mrs {}, hcr_el2", out(reg) hcr);
        core::arch::asm!("mrs {}, sctlr_el2", out(reg) sctlr);
        core::arch::asm!("mrs {}, S3_0_C12_C12_4", out(reg) icc_ctlr); // ICC_CTLR_EL1
        core::arch::asm!("mrs {}, S3_0_C12_C12_3", out(reg) bpr1); // ICC_BPR1_EL1
    }
    let base = rd_base();
    sysreg("MPIDR_EL1", rv(core::ptr::addr_of!(MPIDR)));
    sysreg("CurrentEL", v1 >> 2);
    sysreg("DAIF (I masked = bit 7)", v2);
    sysreg("HCR_EL2", hcr);
    sysreg("SCTLR_EL2", sctlr);
    sysreg("ICC_SRE_EL2", v3);
    sysreg("ICC_CTLR_EL1", icc_ctlr);
    sysreg("ICC_BPR1_EL1", bpr1);
    sysreg("ICC_PMR_EL1", v4);
    sysreg("ICC_IGRPEN1_EL1", v5);
    sysreg("ICC_RPR_EL1 (running prio)", v6);
    // Group-0 registers (ICC_IGRPEN0/HPPIR0/IAR0/...) are owned by BL31 on this
    // firmware: a non-secure access traps to EL3 and BL31 resets the SoC
    // (m8c boot loop). Never read them.
    let (mut isr, mut sre1): (u64, u64) = (0, 0);
    unsafe {
        core::arch::asm!("mrs {}, isr_el1", out(reg) isr);
        core::arch::asm!("mrs {}, S3_0_C12_C12_5", out(reg) sre1); // ICC_SRE_EL1 (allowed: SRE_EL2.Enable = 1)
    }
    sysreg("ISR_EL1 (core sees pending: I b7 F b6 A b8)", isr);
    sysreg("ICC_SRE_EL1", sre1);
    sysreg("ICC_HPPIR1_EL1 (cpu-if highest pending grp1, 1023 = none)", hppir1() as u64);
    sysreg("CNTHP_CTL_EL2 (ENABLE b0 IMASK b1 ISTATUS b2)", v7);
    sysreg("CNTV_CTL_EL0", timer_ctl(INTID_TIMER_VIRT));
    sysreg("CNTP_CTL_EL0", timer_ctl(INTID_TIMER_EL1));
    sysreg("working timer intid (0 = none yet)", working_timer() as u64);
    sysreg("polled mode", polled() as u64);
    sysreg("CNTHP_TVAL_EL2", v8 & 0xFFFF_FFFF);
    sysreg("CNTHCTL_EL2", v9);
    sysreg("CNTPCT", crate::time::cntpct());
    crate::mmio::show("GICD_CTLR", GICD + GICD_CTLR);
    crate::mmio::show("GICD_TYPER", GICD + 0x004);
    sysreg("redistributor frame index (0xff = not found, using 0)", rv(core::ptr::addr_of!(RD_INDEX)) as u64);
    sysreg("redistributor base", base as u64);
    crate::mmio::show("GICR_CTLR", base);
    sysreg("GICR_TYPER", typer(base));
    crate::mmio::show("GICR_WAKER", base + GICR_WAKER);
    sysreg("wake ok", rv(core::ptr::addr_of!(WAKE_OK)) as u64);
    crate::mmio::show("GICR IGROUPR0", base + SGI_IGROUPR0);
    crate::mmio::show("GICR ISENABLER0", base + SGI_ISENABLER0);
    crate::mmio::show("GICR ISPENDR0", base + SGI_ISPENDR0);
    crate::mmio::show("GICR ISACTIVER0", base + 0x10000 + 0x300);
    crate::mmio::show("GICR IPRIORITYR[24..27]", base + SGI_IPRIORITYR + 24);
    crate::mmio::show("GICR IPRIORITYR[28..31]", base + SGI_IPRIORITYR + 28);
    crate::mmio::show("GICR IPRIORITYR[0..3]", base + SGI_IPRIORITYR);
    crate::mmio::show("GICR ICFGR1", base + 0x10000 + 0xC08);
    sysreg("irq handler entries", rv(core::ptr::addr_of!(ENTRIES)) as u64);
    sysreg("spurious acks", rv(core::ptr::addr_of!(SPURIOUS)) as u64);
    sysreg("last IAR", rv(core::ptr::addr_of!(LAST_IAR)));
}
