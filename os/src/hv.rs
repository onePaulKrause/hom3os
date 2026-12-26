//! HOM3 Linux as a guest under HOM3OS: the card's own HOM3 Linux boots inside
//! HOM3OS while HOM3OS and the app keep running. Linux never touches the real
//! hardware. It sees memory (512 MiB low, 2.5 GiB more where the board has it),
//! two to four CPUs, a GICv3, the virtual timer, a serial port, a disk
//! (vblk.rs), a screen, a keyboard, a mouse and a touch panel (vinput.rs) and a
//! link for USB devices handed to it (vcon.rs, vusb.rs), all HOM3OS's to give.
//!
//! Its first CPU is a scheduler thread pinned to core 7 (the others to cores of
//! their own) whose saved frame returns to EL1 instead of EL2: its exits come in through the lower-EL vectors
//! (exc.rs, isolation.rs -> exit here) and its time slices through the
//! ordinary scheduler. Host code runs at EL2 and never touches the EL1
//! registers, the virtual timer or the GIC's virtual interface, so all of the
//! guest's CPU state stays in its core's registers while other threads run
//! there; TPIDR_EL0 travels with the thread (sched.rs saves it on every
//! switch). Stage 2 maps the guest's memory at IPA 0x4000_0000 to
//! 0xC040_0000 (free in HOM3OS's map, proc.rs); the GIC distributor and
//! redistributor and the serial port are unmapped, so their accesses trap and
//! are emulated. The virtual timer (PPI 27) is the guest's: HOM3OS ticks on
//! the EL2 timer (PPI 26).
//!
//! Sources: Arm ARM D1 (exception entry, HCR_EL2, ESR_EL2 ISS encodings), D5
//! (stage-2 descriptors, VTCR_EL2), GICv3/v4 architecture spec (distributor
//! and redistributor registers, ICH_* list registers), PSCI 1.1 (DEN0022),
//! SMCCC (DEN0028), the Linux arm64 boot protocol (Image header, x0 = DTB),
//! the 16550 and DesignWare APB UART register maps, devicetree spec 0.4.

use crate::exc::Frame;
use crate::{cpu, gic, put_dec, put_hex, put_u64, puts, sched};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

// ---------------------------------------------------------------- layout
const GUEST_PA: usize = 0xC040_0000;
const GUEST_SIZE: usize = 0x2000_0000;
const GUEST_IPA: u64 = 0x4000_0000;
// Above the low window (its top is the guest's screen, kept out of its page
// allocator, so no buffer spans the two): IPA 0x6000_0000 up to 4 GiB onto
// DRAM above 4 GiB, which HOM3OS maps for this (mmu.rs) when the firmware's
// DDR record shows it. 512 MiB + 2.5 GiB: 3 GiB for the guest, which GDM and
// a desktop need (HOM3 Linux uses about 700 MB idle natively).
pub const GUEST_HIGH_PA: u64 = crate::mmu::HIGH_BASE;
pub const GUEST_HIGH_SIZE: u64 = 0xA000_0000;

/// True when the guest gets its memory above 4 GiB too.
pub fn high_ram() -> bool {
    crate::mmu::high_ram()
}

/// The guest's memory in all, as its device tree describes it.
fn guest_ram() -> u64 {
    GUEST_SIZE as u64 + if high_ram() { GUEST_HIGH_SIZE } else { 0 }
}
// The guest's screen: the top 4 MiB of its RAM is a
// simple-framebuffer to its kernel (reserved from its page allocator), and
// the panel's window points straight at it while the guest's screen is up.
const GUEST_FB_SIZE: usize = 0x40_0000;
const GUEST_FB_OFF: usize = GUEST_SIZE - GUEST_FB_SIZE;
pub const GUEST_FB_PA: usize = GUEST_PA + GUEST_FB_OFF;
const GUEST_FB_IPA: u64 = GUEST_IPA + GUEST_FB_OFF as u64;
const KERNEL_OFF: usize = 0x0020_0000;
const INITRD_OFF: usize = 0x0800_0000;
const INITRD_CAP: usize = 0x0600_0000;
const DTB_OFF: usize = 0x0F00_0000;
const DTB_CAP: usize = 0x0001_0000;
const GICD_IPA: u64 = 0x0800_0000;
const GICD_SIZE: u64 = 0x1_0000;
const GICR_IPA: u64 = 0x080A_0000;
const GICR_SIZE: u64 = 0x2_0000;
const UART_IPA: u64 = 0x0900_0000;
const UART_SIZE: u64 = 0x1000;
const UART_INTID: u32 = 33;
const VTIMER_INTID: u32 = 27;
const NIRQ: usize = 96;
const PRIO: u8 = 1;

// ---------------------------------------------------------------- the guest's CPUs
/// The most CPUs a guest gets.
pub const MAX_VCPU: usize = 4;
/// The core each of the guest's CPUs lives on, held for it alone (sched.rs):
/// the four Cortex-A76s, core 7 first (the one a one-CPU guest always had).
/// All four are alike, so the guest sees identical CPUs. Each CPU's EL1
/// registers, virtual timer and list registers simply stay in its core.
pub const VCPU_CORE: [usize; MAX_VCPU] = [7, 6, 5, 4];
/// CPUs for the next start (`vm cpus N`): two by default (cores 7 and 6).
/// Programs run on the big cores only (cpufreq::program_mask), so every big
/// core the guest holds is one the app loses: two each. Base120 gave the
/// guest three and wrote that the app kept "one A76 beside its four A55s";
/// it kept the one A76 alone, and in that run the app stopped answering
/// while Linux ran. sched.rs now also lets a program onto every free core
/// when the guest leaves it fewer than two of its own.
static WANT_CPUS: AtomicUsize = AtomicUsize::new(2);
/// CPUs this guest was started with (its device tree names them).
static NCPUS: AtomicUsize = AtomicUsize::new(1);
// a CPU of the guest: off; switched on, its thread on the way to its core; running
const V_OFF: u32 = 0;
const V_PENDING: u32 = 1;
const V_ON: u32 = 2;
#[allow(clippy::declare_interior_mutable_const)]
const A8: AtomicU8 = AtomicU8::new(0);
#[allow(clippy::declare_interior_mutable_const)]
const A32: AtomicU32 = AtomicU32::new(0);
#[allow(clippy::declare_interior_mutable_const)]
const A64: AtomicU64 = AtomicU64::new(0);
#[allow(clippy::declare_interior_mutable_const)]
const ASLOT: AtomicUsize = AtomicUsize::new(usize::MAX);
#[allow(clippy::declare_interior_mutable_const)]
const AFALSE: AtomicBool = AtomicBool::new(false);
static VSTATE: [AtomicU32; MAX_VCPU] = [A32; MAX_VCPU];
static VSLOT: [AtomicUsize; MAX_VCPU] = [ASLOT; MAX_VCPU];
static VENTRY: [AtomicU64; MAX_VCPU] = [A64; MAX_VCPU];
static VCTX: [AtomicU64; MAX_VCPU] = [A64; MAX_VCPU];
/// The host's HCR_EL2 on that CPU's core, put back when the CPU leaves.
static VHCR: [AtomicU64; MAX_VCPU] = [A64; MAX_VCPU];
/// A reschedule interrupt is on its way to that CPU's core and not yet looked at.
static KICKED: [AtomicBool; MAX_VCPU] = [AFALSE; MAX_VCPU];
/// The guest's threads holding a core: the guest is gone when the last leaves.
static ALIVE: AtomicU32 = AtomicU32::new(0);
static STOP_SAID: AtomicBool = AtomicBool::new(false);

/// The guest CPU that lives on core `c` (MAX_VCPU: none).
pub fn vcpu_of(c: usize) -> usize {
    match c {
        7 => 0,
        6 => 1,
        5 => 2,
        4 => 3,
        _ => MAX_VCPU,
    }
}

/// The guest CPU this core runs (the callers are on a guest's core).
fn me() -> usize {
    let v = vcpu_of(cpu::id());
    if v < MAX_VCPU {
        v
    } else {
        0
    }
}

fn ncpus() -> usize {
    NCPUS.load(Ordering::Acquire)
}

fn vstate(v: usize) -> u32 {
    VSTATE[v].load(Ordering::Acquire)
}

/// The first of the guest's CPUs that runs (its CPU 0 unless that one was
/// switched off).
fn first_on() -> usize {
    for v in 0..MAX_VCPU {
        if vstate(v) == V_ON {
            return v;
        }
    }
    0
}

/// `vm cpus N`: how many CPUs the next guest gets.
pub fn set_cpus(n: usize) {
    if n == 0 || n > MAX_VCPU {
        puts("vm: 1 to 4 CPUs (the Cortex-A76 cores 7, 6, 5, 4, in that order)\n");
        return;
    }
    WANT_CPUS.store(n, Ordering::Release);
    puts("vm: ");
    put_dec(n as u32);
    puts(if n == 1 { " CPU" } else { " CPUs" });
    puts(if running() { " from its next start (this one keeps what it has)\n" } else { " for HOM3 Linux inside HOM3OS\n" });
}
// The serial port is the guest's one console: its boot text goes to TERM and
// the serial console (`vm`), not onto its own screen, which HOM3OS keeps behind HOM3's
// mark until the guest has drawn its login (fb_graphic). With the kernel's
// messages on that screen too (console=tty0) the window would open on boot
// text, then a blank console with a cursor, for a minute.
// systemd.mask: the card's system enables a login on ttyFIQ0 (the board's FIQ
// console), which a guest has not got: systemd waited 90 s for that device
// before its graphical target
const CMDLINE_BASE: &str = "console=ttyS0,1500000 earlycon=uart8250,mmio32,0x09000000 nokaslr cma=16M systemd.mask=serial-getty@ttyFIQ0.service";
const CMDLINE_SHELL: &str = " rdinit=/bin/sh"; // `vm shell`: the initrd's shell
const CMDLINE_GUEST: &str = " hom3.window=1 systemd.mask=apport.service";
const CMD_CAP: usize = 512;
static mut CMD: [u8; CMD_CAP] = [0; CMD_CAP];
static mut CMD_N: usize = 0;

/// The command line as built for this start.
fn cmdline() -> &'static str {
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(CMD_N)) };
    let b = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(CMD) as *const u8, n) };
    core::str::from_utf8(b).unwrap_or(CMDLINE_BASE)
}

/// `vm`: the real system from the card (root= as the boot menu's command
/// line names it, with its rootfstype and rootwait); `vm shell`: the initrd's
/// shell.
fn build_cmdline(c: &crate::sd::Card, found: &crate::linux::Found, shell: bool) -> Result<(), &'static str> {
    let cmd = unsafe { &mut *core::ptr::addr_of_mut!(CMD) };
    let mut n = 0usize;
    for b in CMDLINE_BASE.bytes() {
        cmd[n] = b;
        n += 1;
    }
    if shell {
        for b in CMDLINE_SHELL.bytes() {
            cmd[n] = b;
            n += 1;
        }
    } else {
        let mut tail = [0u8; 256];
        let tn = crate::linux::root_args(c, found, &mut tail)?;
        if tn == 0 {
            return Err("the boot menu's command line names no root= for HOM3 Linux (hom3li/cmdline on the card)");
        }
        cmd[n] = b' ';
        n += 1;
        for &b in &tail[..tn] {
            if n < CMD_CAP {
                cmd[n] = b;
                n += 1;
            }
        }
        // which desktop its login offers first (BOOT > HOM3 Linux desktop)
        for &b in crate::linux::desktop_arg() {
            if n < CMD_CAP {
                cmd[n] = b;
                n += 1;
            }
        }
        // it runs inside HOM3OS: HOM3 Linux's own units that only make sense
        // with the whole machine stay out of its start, and so does the
        // crash reporter (seconds of a CPU at every start)
        for &b in CMDLINE_GUEST.as_bytes() {
            if n < CMD_CAP {
                cmd[n] = b;
                n += 1;
            }
        }
        // and the time, when HOM3OS knows it
        let mut tw = [0u8; 32];
        let twn = crate::linux::time_arg(&mut tw);
        for &b in &tw[..twn] {
            if n < CMD_CAP {
                cmd[n] = b;
                n += 1;
            }
        }
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(CMD_N), n) };
    Ok(())
}
// a trapped system register's identity in ESR_EL2's ISS (op0, op2, op1, CRn,
// CRm; Rt and the direction masked out): ICC_SGI1R_EL1 is op0 3, op1 0,
// CRn 12, CRm 11, op2 5
const SYSREG_MASK: u64 = (3 << 20) | (7 << 17) | (7 << 14) | (0xF << 10) | (0xF << 1);
pub const SGI1R_ID: u64 = (3 << 20) | (5 << 17) | (0 << 14) | (12 << 10) | (11 << 1);

// HCR_EL2 while the guest lives on core 7: stage 2 on, physical interrupts
// and SErrors to EL2, TLB/IC maintenance broadcast, SMC trapped (PSCI),
// IMPLEMENTATION DEFINED and ACTLR accesses trapped, EL1 AArch64.
const HCR_VM: u64 = 1 << 0;
const HCR_SWIO: u64 = 1 << 1;
const HCR_FMO: u64 = 1 << 3;
const HCR_IMO: u64 = 1 << 4;
const HCR_AMO: u64 = 1 << 5;
const HCR_FB: u64 = 1 << 9;
const HCR_TSC: u64 = 1 << 19;
const HCR_TIDCP: u64 = 1 << 20;
const HCR_TACR: u64 = 1 << 21;
const HCR_RW: u64 = 1 << 31;
pub const HCR_GUEST: u64 = HCR_VM | HCR_SWIO | HCR_FMO | HCR_IMO | HCR_AMO | HCR_FB | HCR_TSC | HCR_TIDCP | HCR_TACR | HCR_RW;
// VTCR_EL2: 32-bit IPA (T0SZ 32), 4 KiB granule starting at level 1 (SL0 1),
// write-back walks, inner shareable, 40-bit PA (PS 2: the guest's memory
// above 4 GiB), RES1 bit 31.
pub const VTCR: u64 = (1 << 31) | (0b010 << 16) | (3 << 12) | (1 << 10) | (1 << 8) | (1 << 6) | 32;
const VMID: u64 = 1;
// a stage-2 2 MiB block: normal write-back (MemAttr 1111), read/write (S2AP
// 11), inner shareable, access flag set, executable
const S2_BLOCK: u64 = 0b01 | (0b1111 << 2) | (0b11 << 6) | (0b11 << 8) | (1 << 10);
const S2_TABLE: u64 = 0b11;

// ---------------------------------------------------------------- state
static RUNNING: AtomicBool = AtomicBool::new(false);
static ATTACHED: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static EXITS: AtomicU32 = AtomicU32::new(0);
static MMIO: AtomicU32 = AtomicU32::new(0);
static UNMAPPED_SAID: AtomicBool = AtomicBool::new(false);
static mut DTB_IPA: u64 = 0;

#[repr(C, align(4096))]
struct Table([u64; 512]);
static mut S2_L1: Table = Table([0; 512]);
static mut S2_L2: [Table; 3] = [Table([0; 512]), Table([0; 512]), Table([0; 512])];

// The emulated GIC, split as the real one is. Exits from the guest's CPUs
// run on their own cores at once, without the kernel lock, so every word is
// atomic and every change to a bitmap is one atomic bit operation.
/// The distributor's: the shared interrupts, 32 and up.
struct Dist {
    ctlr: AtomicU32,
    enabled: [AtomicU32; 3],
    pending: [AtomicU32; 3],
    group: [AtomicU32; 3],
    cfg: [AtomicU32; 6],
    prio: [AtomicU8; NIRQ],
    router: [AtomicU64; NIRQ],
}
/// A redistributor's: one CPU's own interrupts, 0 to 31 (SGIs and PPIs).
struct Redist {
    enabled: AtomicU32,
    pending: AtomicU32,
    group: AtomicU32,
    cfg: [AtomicU32; 2],
    prio: [AtomicU8; 32],
    waker: AtomicU32,
}
static GD: Dist = Dist { ctlr: A32, enabled: [A32; 3], pending: [A32; 3], group: [A32; 3], cfg: [A32; 6], prio: [A8; NIRQ], router: [A64; NIRQ] };
#[allow(clippy::declare_interior_mutable_const)]
const REDIST0: Redist = Redist { enabled: A32, pending: A32, group: A32, cfg: [A32; 2], prio: [A8; 32], waker: A32 };
static GR: [Redist; MAX_VCPU] = [REDIST0; MAX_VCPU];

/// Before a guest starts: the GIC as it is out of reset, every CPU off.
fn vgic_reset() {
    GD.ctlr.store(0, Ordering::Relaxed);
    for w in 0..3 {
        GD.enabled[w].store(0, Ordering::Relaxed);
        GD.pending[w].store(0, Ordering::Relaxed);
        GD.group[w].store(0, Ordering::Relaxed);
    }
    for c in GD.cfg.iter() {
        c.store(0, Ordering::Relaxed);
    }
    for i in 0..NIRQ {
        GD.prio[i].store(0, Ordering::Relaxed);
        GD.router[i].store(0, Ordering::Relaxed);
    }
    for v in 0..MAX_VCPU {
        let r = &GR[v];
        r.enabled.store(0, Ordering::Relaxed);
        r.pending.store(0, Ordering::Relaxed);
        r.group.store(0, Ordering::Relaxed);
        r.cfg[0].store(0, Ordering::Relaxed);
        r.cfg[1].store(0, Ordering::Relaxed);
        for p in r.prio.iter() {
            p.store(0, Ordering::Relaxed);
        }
        r.waker.store(6, Ordering::Relaxed); // asleep until the guest wakes it
        VSTATE[v].store(V_OFF, Ordering::Relaxed);
        VSLOT[v].store(usize::MAX, Ordering::Relaxed);
        KICKED[v].store(false, Ordering::Relaxed);
    }
}

struct Uart {
    ier: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    dll: u8,
    dlm: u8,
    fcr: u8,
    thri: bool,
}
const UART0: Uart = Uart { ier: 0, lcr: 0, mcr: 0, scr: 0, dll: 0, dlm: 0, fcr: 0, thri: false };
static mut UART: Uart = UART0;

// console input for the guest (core 0 -> core 7) and its output while detached
const RXN: usize = 4096;
static mut RXB: [u8; RXN] = [0; RXN];
static RXH: AtomicUsize = AtomicUsize::new(0);
static RXT: AtomicUsize = AtomicUsize::new(0);
const TXN: usize = 65536;
static mut TXB: [u8; TXN] = [0; TXN];
static TXH: AtomicUsize = AtomicUsize::new(0);
static TXT: AtomicUsize = AtomicUsize::new(0);

fn ua() -> &'static mut Uart {
    unsafe { &mut *core::ptr::addr_of_mut!(UART) }
}

pub fn running() -> bool {
    RUNNING.load(Ordering::Acquire)
}
pub fn attached() -> bool {
    ATTACHED.load(Ordering::Acquire)
}

/// A lower-EL exception on this core is the guest's: the thread running here
/// is the guest CPU this core is held for.
pub fn guest_here() -> bool {
    if !running() {
        return false;
    }
    let v = vcpu_of(cpu::id());
    v < MAX_VCPU && VSLOT[v].load(Ordering::Acquire) == sched::current()
}

/// The virtual timer interrupt on this core is the guest's: one of its CPUs
/// lives here.
pub fn vtimer_here() -> bool {
    if !running() {
        return false;
    }
    let v = vcpu_of(cpu::id());
    v < MAX_VCPU && vstate(v) != V_OFF
}

// ---------------------------------------------------------------- console
/// A byte typed while attached (main loop, core 0).
pub fn console_in(b: u8) {
    let h = RXH.load(Ordering::Relaxed);
    let t = RXT.load(Ordering::Acquire);
    if (h + 1) % RXN == t {
        return;
    }
    unsafe { core::ptr::write_volatile((core::ptr::addr_of_mut!(RXB) as *mut u8).add(h), b) };
    RXH.store((h + 1) % RXN, Ordering::Release);
    poke(); // the guest's core takes it at its next exit: now
}

static SCREEN_DOWN: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------- window mode
/// `vm window`, BOOT > HOM3 Linux in a window, and `vm screen`: HOM3 Linux's
/// view goes up on the panel at once, showing HOM3's mark; its keyboard,
/// mouse and touch are its (vinput.rs), the top band is HOM3OS's, and the
/// serial console's prompt is HOM3OS's. The moment the guest has drawn its login (fb_graphic)
/// the panel goes to its own screen (not at its first frame: that is boot
/// text, then a blank console with a cursor until the login comes). Set while the view still has to go up (behind the PIN
/// gate it waits for the unlock).
static WANT_WINDOW: AtomicBool = AtomicBool::new(false);
static WINDOW_NEXT_MS: AtomicU64 = AtomicU64::new(0);
/// The guest's screen has graphics on it (its login, its desktop), or showing
/// it was asked for outright (`vm show`) or the cap passed: from then on its
/// view shows its own screen.
static READY: AtomicBool = AtomicBool::new(false);
static READY_NEXT_MS: AtomicU64 = AtomicU64::new(0);
static STARTED_MS: AtomicU64 = AtomicU64::new(0);
/// When its start was asked for (the tap, or `vm`): the wait the user sees
/// runs from here, through the load of its kernel, to its login.
static ASKED_MS: AtomicU64 = AtomicU64::new(0);

/// The kernel loaded for this start has the two drivers USB in the window
/// runs on (found by their names in its image).
static USB_KERNEL: AtomicBool = AtomicBool::new(false);
pub fn usb_kernel() -> bool {
    USB_KERNEL.load(Ordering::Acquire)
}

/// `needle` somewhere in `hay` (a kernel image is plain bytes: its drivers'
/// names stand in it as text).
pub fn image_has(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || hay.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let last = hay.len() - needle.len();
    let mut i = 0;
    while i <= last {
        if hay[i] == first && &hay[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}

/// HOM3 Linux is on its way up: its kernel loading, or running without its
/// login drawn yet. HOM3OS's own background fetches hold off meanwhile (the
/// card and the cores are what its start waits on).
pub fn starting() -> bool {
    loading() || (running() && !READY.load(Ordering::Acquire))
}

/// How many CPUs its next start gets (`vm cpus N`, BOOT > HOM3 Linux window).
pub fn cpus() -> usize {
    WANT_CPUS.load(Ordering::Acquire)
}
/// A guest that has drawn no graphics by now shows whatever it has (a system
/// with a text login only is not hidden for ever).
const WINDOW_CAP_MS: u64 = 300_000;
/// A guest whose screen is still untouched this long after its start has a
/// kernel without a screen of its own: its console in TERM instead.
const NO_SCREEN_MS: u64 = 60_000;
/// Said when HOM3 Linux's own screen comes up: where it is and how to get
/// back, in this board's own terms (a board with no panel has its window on
/// the monitor and no touch).
fn msg_on_screen() -> &'static str {
    if crate::board::panel().is_some() {
        "vm: HOM3 Linux's own screen is on the panel: touch, the keyboard and the mouse are its; swipe down from the top band for HOM3OS's screens (`vm screen` brings it back); this prompt is HOM3OS's (`vm` attaches its console)\n"
    } else {
        "vm: HOM3 Linux's own screen is on the monitor: the keyboard and the mouse are its; click the top band for HOM3OS's screens (`vm screen` brings it back); this prompt is HOM3OS's (`vm` attaches its console)\n"
    }
}

/// The start asked for its window (BOOT > HOM3 Linux in a window), not its
/// terminal: start() then leaves its console unattached and the mark up.
static WINDOWED: AtomicBool = AtomicBool::new(false);

pub fn start_window(c: &crate::sd::Card) {
    WINDOWED.store(true, Ordering::Release);
    WANT_WINDOW.store(true, Ordering::Release);
    WINDOW_NEXT_MS.store(0, Ordering::Relaxed);
    if !running() {
        start_async(c, false);
    }
    show_window(); // its view at once: HOM3's mark until its login is drawn
}

/// `vm`, BOOT > HOM3 Linux terminal: its console on TERM and the serial
/// console (started first if need be); window mode off.
pub fn start_terminal(c: &crate::sd::Card) {
    WINDOWED.store(false, Ordering::Release);
    WANT_WINDOW.store(false, Ordering::Release);
    if running() {
        crate::screen::hide_vm();
        attach();
        crate::screen::show_console_for_guest();
        crate::ui::WANT_TAB.store(3, Ordering::Release);
        return;
    }
    start_async(c, false);
}

/// The guest's view on the panel: its own screen once it has drawn its
/// login, HOM3's mark until then; its console let go from the
/// serial one.
fn show_window() {
    let ready = READY.load(Ordering::Acquire);
    let was_up = crate::screen::vm_shown();
    crate::screen::show_vm(GUEST_FB_PA, ready);
    if crate::screen::vm_shown() {
        WANT_WINDOW.store(false, Ordering::Release); // it is up: leaving it is the user's to do
        ATTACHED.store(false, Ordering::Release);
        if ready {
            puts(msg_on_screen());
        } else if !was_up {
            puts(if crate::board::panel().is_some() {
                "vm: HOM3 Linux is starting behind HOM3's mark; its own screen opens when its login is drawn (swipe down from the top band for HOM3OS's screens meanwhile; `vm show` opens it now)\n"
            } else {
                "vm: HOM3 Linux is starting behind HOM3's mark; its own screen opens when its login is drawn (click the top band for HOM3OS's screens meanwhile; `vm show` opens it now)\n"
            });
        }
    }
}

/// `vm screen`, BOOT > its window: the guest's view on the panel (and the
/// monitor's mirror); a tap on the band brings HOM3OS's screens back.
pub fn show_screen() {
    if !running() {
        puts("vm: no guest running\n");
        return;
    }
    let up = crate::time::uptime_ms_raw().saturating_sub(STARTED_MS.load(Ordering::Relaxed));
    if fb_drawn() || up < NO_SCREEN_MS {
        show_window();
    } else {
        // this kernel draws no screen of its own (no simple framebuffer driver):
        // its console on the panel instead, in HOM3OS's TERM view, typed into
        // with the USB keyboard while it is attached
        crate::screen::show_console_for_guest();
        crate::ui::WANT_TAB.store(3, Ordering::Release);
        puts("vm: HOM3 Linux's console is on the panel (TERM; the USB keyboard types into it); swipe down from the top band for the app\n");
    }
}

/// `vm show`: the guest's own screen now, whatever is on it.
pub fn show_now() {
    if !running() {
        puts("vm: no guest running\n");
        return;
    }
    READY.store(true, Ordering::Release);
    show_window();
}

/// The guest has a view worth going back to: its kernel draws a screen of
/// its own (its framebuffer is not blank), or it started under a minute ago
/// and HOM3's mark stands in for a screen still to come.
pub fn has_screen() -> bool {
    running() && (fb_drawn() || crate::time::uptime_ms_raw().saturating_sub(STARTED_MS.load(Ordering::Relaxed)) < NO_SCREEN_MS)
}

/// The guest's screen starts filled with this near-black (RGB 1,2,3: no eye
/// tells it from black): any pixel that differs was written by the guest. Its
/// top byte, which the display ignores (XRGB8888), is 0x5A: neither Linux's
/// console (0x00) nor GNOME (0x00 or 0xFF) writes that, so no colour the guest
/// draws can match it. 0x00010101 could: Ubuntu's console palette makes black
/// exactly 1,1,1, so after setvtrgb the cleared console would read as untouched
/// and `vm window` would keep waiting.
const FB_UNTOUCHED: u32 = 0x5A01_0203;

/// Has the guest drawn into its framebuffer? (a sample of pixels)
fn fb_drawn() -> bool {
    let p = GUEST_FB_PA as *const u32;
    let n = GUEST_FB_SIZE / 4;
    let mut i = 0usize;
    while i < n {
        // the guest writes its screen write-combined, straight to memory: the
        // line is dropped from HOM3OS's caches first, so the read sees memory
        let a = unsafe { p.add(i) } as usize;
        unsafe { core::arch::asm!("dc civac, {}", "dsb sy", in(reg) a) };
        if unsafe { core::ptr::read_volatile(p.add(i)) } != FB_UNTOUCHED {
            return true;
        }
        i += 4099; // a prime stride: a sample across the whole frame
    }
    false
}

/// `vm back`: HOM3OS's screens.
pub fn hide_screen() {
    crate::screen::hide_vm();
}

/// Core 0, each main-loop pass: a stopped guest's screen comes down; in window
/// mode, the guest's screen comes up at its first frame (looked at every 250
/// ms; behind the PIN gate it waits for the unlock).
pub fn tick() {
    if SCREEN_DOWN.swap(false, Ordering::AcqRel) {
        crate::screen::hide_vm();
        WANT_WINDOW.store(false, Ordering::Release);
    }
    safe_stop_tick();
    let now = crate::time::uptime_ms_raw();
    let coming = running() || LOADING.load(Ordering::Acquire);
    if !coming {
        // it ended, or never started: no view waits for it, no mark stays up
        WANT_WINDOW.store(false, Ordering::Release);
        if crate::screen::vm_splash() {
            crate::screen::hide_vm();
        }
        return;
    }
    if WANT_WINDOW.load(Ordering::Acquire) && now >= WINDOW_NEXT_MS.load(Ordering::Relaxed) {
        WINDOW_NEXT_MS.store(now + 250, Ordering::Relaxed);
        show_window(); // behind the PIN gate until now: up after the unlock
    }
    // has the guest drawn its login? Looked at four times a second until it has.
    if running() && !READY.load(Ordering::Acquire) && now >= READY_NEXT_MS.load(Ordering::Relaxed) {
        READY_NEXT_MS.store(now + 250, Ordering::Relaxed);
        let graphic = fb_graphic();
        if graphic || now.saturating_sub(STARTED_MS.load(Ordering::Relaxed)) >= WINDOW_CAP_MS {
            READY.store(true, Ordering::Release);
            // how long the start took, said once: the wait is what the user judges
            let asked = ASKED_MS.load(Ordering::Relaxed);
            let started = STARTED_MS.load(Ordering::Relaxed);
            puts(if graphic { "\nvm: HOM3 Linux drew its login " } else { "\nvm: HOM3 Linux drew no graphics in " });
            put_dec((now.saturating_sub(asked) / 1000) as u32);
            puts(" s after its start was asked for (");
            put_dec((started.saturating_sub(asked) / 1000) as u32);
            puts(" s loading its kernel from the card, then ");
            put_dec((now.saturating_sub(started) / 1000) as u32);
            puts(" s on ");
            put_dec(ALIVE.load(Ordering::Acquire) as u32);
            puts(" CPU(s))\n");
            // what its disk did meanwhile: a start that waits on the card shows here
            let (reqs, rdn, rd, wr, busy) = crate::vblk::traffic();
            puts("vm: meanwhile its disk: ");
            put_dec((rd / 2048) as u32);
            puts(" MiB read and ");
            put_dec((wr / 2048) as u32);
            puts(" MiB written in ");
            put_dec(reqs);
            puts(" requests (");
            put_dec(rdn);
            puts(" reads of ");
            put_dec(if rdn == 0 { 0 } else { (rd / 2 / rdn as u64) as u32 });
            puts(" KiB on average) and ");
            put_dec(crate::vblk::calls());
            puts(" card calls; serving them kept the card busy ");
            put_dec((busy / 1000) as u32);
            puts(" s of the ");
            put_dec((now.saturating_sub(started) / 1000) as u32);
            puts("\n");
            if crate::screen::vm_splash() {
                crate::screen::vm_ready(); // the panel goes from the mark to its screen
                puts(msg_on_screen());
            }
        }
    }
}

/// More distinct colours than this among a grid of the guest's pixels: it
/// has drawn graphics. A text console has 16 colours at most, however full;
/// a blank screen with a cursor has a handful; a login screen's anti-aliased
/// text and shading have hundreds.
pub const GRAPHIC_COLOURS: usize = 24;

/// One more sampled pixel: true once more than GRAPHIC_COLOURS distinct
/// colours have been seen. `seen` holds them, `n` how many.
pub fn note_colour(seen: &mut [u32; GRAPHIC_COLOURS + 1], n: &mut usize, v: u32) -> bool {
    if !seen[..*n].contains(&v) {
        seen[*n] = v;
        *n += 1;
    }
    *n > GRAPHIC_COLOURS
}

/// The guest's screen shows graphics, not a text console and not nothing:
/// every eighth pixel of every eighth line, the untouched fill left out, the
/// byte the display ignores masked off.
fn fb_graphic() -> bool {
    let (_, pw, ph, pstride) = crate::screen::panel();
    let (w, h, stride) = if pw == 0 { (800usize, 1280usize, 800usize) } else { (pw, ph, pstride) };
    if h * stride * 4 > GUEST_FB_SIZE {
        return false;
    }
    let p = GUEST_FB_PA as *const u32;
    let mut seen = [0u32; GRAPHIC_COLOURS + 1];
    let mut n = 0usize;
    let mut y = 4usize;
    while y < h {
        // the guest writes its screen write-combined, straight to memory: the
        // sampled lines are dropped from HOM3OS's caches first (fb_drawn)
        let mut x = 4usize;
        while x < w {
            let a = unsafe { p.add(y * stride + x) } as usize;
            unsafe { core::arch::asm!("dc civac, {}", in(reg) a) };
            x += 8;
        }
        unsafe { core::arch::asm!("dsb sy") };
        let mut x = 4usize;
        while x < w {
            let v = unsafe { core::ptr::read_volatile(p.add(y * stride + x)) };
            if v != FB_UNTOUCHED && note_colour(&mut seen, &mut n, v & 0x00FF_FFFF) {
                return true;
            }
            x += 8;
        }
        y += 8;
    }
    false
}

/// Make guest CPU `t` leave the guest now and look at what waits for it
/// (`sync`): the reschedule interrupt, sent directly to its core (sched's
/// own kick only wakes idle cores, and that core is running the guest).
/// Sent once per look: the flag is cleared by the CPU before it looks, so a
/// kick that arrives after its look began is never swallowed.
fn kick(t: usize) {
    if t >= MAX_VCPU || VCPU_CORE[t] == cpu::id() || vstate(t) != V_ON {
        return;
    }
    if !KICKED[t].swap(true, Ordering::AcqRel) {
        gic::sgi_to(VCPU_CORE[t], gic::INTID_SGI_RESCHED);
    }
}

/// A device raised shared interrupt `intid` (the disk's thread, the main
/// loop): the guest CPU it is routed to looks now.
pub fn irq_poke(intid: u32) {
    if running() {
        kick(route(intid));
    }
}

/// Console bytes for the guest: the CPU its serial interrupt goes to looks now.
pub fn poke() {
    irq_poke(UART_INTID);
}

/// Every CPU of the guest leaves the guest now (a stop).
fn poke_all() {
    for v in 0..MAX_VCPU {
        if vstate(v) != V_OFF && VCPU_CORE[v] != cpu::id() {
            gic::sgi_to(VCPU_CORE[v], gic::INTID_SGI_RESCHED);
        }
    }
}

fn rx_avail() -> bool {
    RXH.load(Ordering::Acquire) != RXT.load(Ordering::Relaxed)
}

fn rx_pop() -> Option<u8> {
    let t = RXT.load(Ordering::Relaxed);
    if RXH.load(Ordering::Acquire) == t {
        return None;
    }
    let b = unsafe { core::ptr::read_volatile((core::ptr::addr_of!(RXB) as *const u8).add(t)) };
    RXT.store((t + 1) % RXN, Ordering::Release);
    Some(b)
}

fn rx_flush() {
    RXT.store(RXH.load(Ordering::Acquire), Ordering::Release);
}

/// A byte the guest wrote: to the console when attached, kept otherwise.
fn out_byte(b: u8) {
    if attached() {
        crate::put_bytes(&[b]);
        return;
    }
    let h = TXH.load(Ordering::Relaxed);
    let t = TXT.load(Ordering::Acquire);
    if (h + 1) % TXN == t {
        TXT.store((t + 1) % TXN, Ordering::Release); // full: the oldest goes
    }
    unsafe { core::ptr::write_volatile((core::ptr::addr_of_mut!(TXB) as *mut u8).add(h), b) };
    TXH.store((h + 1) % TXN, Ordering::Release);
}

/// The console to the guest again: what it wrote meanwhile first.
pub fn attach() {
    if !running() {
        puts("vm: no guest is running (`vm` starts one)\n");
        return;
    }
    puts("vm: attached (Ctrl-] returns to HOM3OS)\n");
    loop {
        let t = TXT.load(Ordering::Relaxed);
        if TXH.load(Ordering::Acquire) == t {
            break;
        }
        let b = unsafe { core::ptr::read_volatile((core::ptr::addr_of!(TXB) as *const u8).add(t)) };
        crate::put_bytes(&[b]);
        TXT.store((t + 1) % TXN, Ordering::Release);
    }
    ATTACHED.store(true, Ordering::Release);
}

pub fn detach() {
    ATTACHED.store(false, Ordering::Release);
    puts("\nvm: detached; the guest keeps running (`vm` returns to it, `vm stop` ends it)\n> ");
}

// ---------------------------------------------------------------- a stop that leaves its disk clean
// Ending the guest at once is a power cut to a system whose root is the card's
// HOM3 Linux partition, the one a direct start of HOM3 Linux boots from: every
// start after one has a journal to recover. So `vm stop` and BOOT > Stop ask
// the guest's kernel first, through its own emergency keys typed on the guest's keyboard: Alt+SysRq+S (sync), +U
// (file systems read-only), +O (power off). The kernel answers these itself
// whatever holds its screen; an Ubuntu-based system allows these three by
// default (kernel.sysrq 176: sync, remount, power off). Each step waits for
// the guest's disk to go quiet; its power-off then ends it (PSCI). If it
// has not powered off after a few seconds (its keyboard not up yet, the keys
// switched off on that system), or the stop is asked for a second time, it
// is ended at once, as before.
static SAFE: AtomicU32 = AtomicU32::new(0); // 0 none; 1 asked; 2 sync sent; 3 read-only sent; 4 power-off sent
static SAFE_MS: AtomicU64 = AtomicU64::new(0);
const KEY_S: u16 = 31;
const KEY_U: u16 = 22;
const KEY_O: u16 = 24;
const SAFE_QUIET_MS: u64 = 700; // no write for this long: the step before is done
const SAFE_STEP_MIN_MS: u64 = 500;
const SAFE_STEP_MAX_MS: u64 = 8000;
const SAFE_OFF_MS: u64 = 6000; // after the power-off key: ended at once if still running

/// End the guest now: every CPU of it leaves at its next exit.
fn hard_stop() {
    STOP.store(true, Ordering::Release);
    poke_all();
}

/// `vm stop`, BOOT > Stop (main loop, core 0).
pub fn request_stop() {
    if !running() {
        puts("vm: no guest is running\n");
        return;
    }
    if SAFE.load(Ordering::Acquire) != 0 {
        SAFE.store(0, Ordering::Release);
        puts("vm: ending HOM3 Linux at once\n");
        hard_stop();
        return;
    }
    if !crate::vinput::keyboard_live() {
        puts("vm: stopping the guest (its keyboard is not up yet: ended at once)\n");
        hard_stop();
        return;
    }
    SAFE_MS.store(crate::time::uptime_ms_raw(), Ordering::Relaxed);
    SAFE.store(1, Ordering::Release);
    puts("vm: stopping HOM3 Linux: its disk synced and made read-only, then its own power-off (a few seconds; `vm stop` again ends it at once)\n");
}

/// The next step of a safe stop is due: after the step's minimum
/// wait once the guest's disk has been quiet, or at the step's cap.
pub fn safe_step_due(now: u64, at: u64, last_write: u64) -> bool {
    let waited = now.saturating_sub(at);
    waited >= SAFE_STEP_MAX_MS || (waited >= SAFE_STEP_MIN_MS && now.saturating_sub(last_write) >= SAFE_QUIET_MS)
}

/// The safe stop, step by step (core 0: the guest's keyboard is fed from here).
fn safe_stop_tick() {
    let st = SAFE.load(Ordering::Acquire);
    if st == 0 {
        return;
    }
    if !running() {
        SAFE.store(0, Ordering::Release); // it powered off (or ended some other way)
        return;
    }
    let now = crate::time::uptime_ms_raw();
    let at = SAFE_MS.load(Ordering::Relaxed);
    let next = |key: u16, to: u32| {
        crate::vinput::sysrq(key);
        SAFE_MS.store(now, Ordering::Relaxed);
        SAFE.store(to, Ordering::Release);
    };
    match st {
        1 => next(KEY_S, 2),
        2 if safe_step_due(now, at, crate::vblk::last_write_ms()) => next(KEY_U, 3),
        3 if safe_step_due(now, at, crate::vblk::last_write_ms()) => next(KEY_O, 4),
        4 if now.saturating_sub(at) >= SAFE_OFF_MS => {
            SAFE.store(0, Ordering::Release);
            puts("vm: HOM3 Linux did not power off by itself: ended at once\n");
            hard_stop();
        }
        _ => {}
    }
}

/// Stop the guest and wait for it, from the main loop's own thread while
/// that loop is not coming round (the handoff to full HOM3 Linux, which
/// mounts the same file system next; Restart and Shut down): the clean stop
/// is driven from here, with the guest's keyboard fed from here, for up to
/// `max_ms`; then it is ended at once. True when the guest is gone (its cores
/// are HOM3OS's again).
pub fn stop_and_wait(max_ms: u64) -> bool {
    if !running() {
        return true;
    }
    if SAFE.load(Ordering::Acquire) == 0 {
        request_stop();
    }
    let t0 = crate::time::uptime_ms_raw();
    while running() && crate::time::uptime_ms_raw().saturating_sub(t0) < max_ms {
        safe_stop_tick();
        crate::vinput::tick(); // the keys of the stop reach the guest from this thread
        sched::sleep_ms(5);
    }
    if running() {
        SAFE.store(0, Ordering::Release);
        puts("vm: HOM3 Linux did not power off in time: ended at once\n");
        hard_stop();
        let t1 = crate::time::uptime_ms_raw();
        while running() && crate::time::uptime_ms_raw().saturating_sub(t1) < 2000 {
            sched::sleep_ms(5);
        }
    }
    SAFE.store(0, Ordering::Release);
    !running()
}

/// `vm info`.
pub fn info() {
    puts("vm: ");
    if running() {
        puts("running, ");
        say_cpus(ncpus());
        let mut up = 0u32;
        for v in 0..MAX_VCPU {
            if vstate(v) == V_ON {
                up += 1;
            }
        }
        puts(", ");
        put_dec(up);
        puts(" up, ");
        say_ram();
        puts("; exits ");
        put_dec(EXITS.load(Ordering::Relaxed));
        puts(", emulated accesses ");
        put_dec(MMIO.load(Ordering::Relaxed));
        let (reqs, errs) = crate::vblk::counts();
        puts("; disk requests ");
        put_dec(reqs);
        puts(" (failed ");
        put_dec(errs);
        puts(")");
        crate::vinput::say_counts();
        puts(if attached() { "; attached\n" } else { "; detached\n" });
    } else {
        puts("no guest running\n");
    }
}

// ---------------------------------------------------------------- the GIC's virtual interface
fn nlr() -> usize {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, S3_4_C12_C11_1", out(reg) v) }; // ICH_VTR_EL2
    ((v & 0x1F) as usize + 1).min(4)
}

fn lr_read(n: usize) -> u64 {
    let v: u64;
    unsafe {
        match n {
            0 => core::arch::asm!("mrs {}, S3_4_C12_C12_0", out(reg) v),
            1 => core::arch::asm!("mrs {}, S3_4_C12_C12_1", out(reg) v),
            2 => core::arch::asm!("mrs {}, S3_4_C12_C12_2", out(reg) v),
            3 => core::arch::asm!("mrs {}, S3_4_C12_C12_3", out(reg) v),
            _ => v = 0,
        }
    }
    v
}

fn lr_write(n: usize, v: u64) {
    unsafe {
        match n {
            0 => core::arch::asm!("msr S3_4_C12_C12_0, {}", in(reg) v),
            1 => core::arch::asm!("msr S3_4_C12_C12_1, {}", in(reg) v),
            2 => core::arch::asm!("msr S3_4_C12_C12_2, {}", in(reg) v),
            3 => core::arch::asm!("msr S3_4_C12_C12_3, {}", in(reg) v),
            _ => {}
        }
    }
}

/// Interrupt `intid` is enabled for guest CPU `v`: its own word for 0 to 31,
/// the shared ones above.
fn irq_enabled(v: usize, intid: u32) -> bool {
    if intid < 32 {
        GR[v].enabled.load(Ordering::Acquire) & (1 << intid) != 0
    } else if (intid as usize) < NIRQ {
        GD.enabled[intid as usize / 32].load(Ordering::Acquire) & (1 << (intid % 32)) != 0
    } else {
        false
    }
}

fn irq_prio(v: usize, intid: u32) -> u8 {
    if intid < 32 {
        GR[v].prio[intid as usize].load(Ordering::Relaxed)
    } else {
        GD.prio[intid as usize % NIRQ].load(Ordering::Relaxed)
    }
}

/// Keep `intid` pending (for CPU `v` when it is one of its own): one atomic
/// bit, whichever core does it.
fn pend(v: usize, intid: u32) {
    if intid < 32 {
        GR[v].pending.fetch_or(1 << intid, Ordering::AcqRel);
    } else if (intid as usize) < NIRQ {
        GD.pending[intid as usize / 32].fetch_or(1 << (intid % 32), Ordering::AcqRel);
    }
}

fn unpend(v: usize, intid: u32) {
    if intid < 32 {
        GR[v].pending.fetch_and(!(1 << intid), Ordering::AcqRel);
    } else if (intid as usize) < NIRQ {
        GD.pending[intid as usize / 32].fetch_and(!(1 << (intid % 32)), Ordering::AcqRel);
    }
}

/// The guest CPU a shared interrupt goes to: the one its IROUTER names
/// (affinity 0.0.0.n, not "any") while that CPU runs, else the first that does.
pub fn route(intid: u32) -> usize {
    let r = GD.router[intid as usize % NIRQ].load(Ordering::Relaxed);
    route_of(r, |v| vstate(v) == V_ON, first_on())
}

/// The routing rule itself: `on(n)` says whether CPU n runs.
pub fn route_of(router: u64, on: impl Fn(usize) -> bool, fallback: usize) -> usize {
    let a = (router & 0xFF) as usize;
    if router & (1 << 31) == 0 && router & 0xFF_00FF_FF00 == 0 && a < MAX_VCPU && on(a) {
        a
    } else {
        fallback
    }
}

/// A list-register value: pending, group 1, the guest's priority for it.
pub fn lr_value(intid: u32, prio: u8) -> u64 {
    (1u64 << 62) | (1u64 << 60) | ((prio as u64) << 48) | intid as u64
}

/// What a list register that already holds the interrupt becomes when the
/// interrupt is raised again. Pending or pending-and-active: as it
/// is. Active only: pending again behind the handler now running (an IPI or
/// a device's edge that arrives mid-handler is otherwise lost, and a waiting
/// CPU with it), except for `level` sources, which are sampled again at
/// every exit instead (pending one behind a handler that has just lowered
/// the line would be a spurious interrupt).
pub fn lr_again(lr: u64, level: bool) -> u64 {
    if lr >> 62 == 0b10 && !level {
        lr | (1u64 << 62)
    } else {
        lr
    }
}

/// Offer `intid` to the guest CPU of this core: into its list registers
/// (merged when it is already there, else a free one). False when none is
/// free: the caller keeps it pending for the next look.
fn inject(v: usize, intid: u32, level: bool) -> bool {
    let n = nlr();
    for i in 0..n {
        let lr = lr_read(i);
        if lr >> 62 != 0 && (lr & 0xFFFF_FFFF) as u32 == intid {
            let again = lr_again(lr, level);
            if again != lr {
                lr_write(i, again);
            }
            return true;
        }
    }
    for i in 0..n {
        if lr_read(i) >> 62 == 0 {
            lr_write(i, lr_value(intid, irq_prio(v, intid)));
            return true;
        }
    }
    false
}

/// Take a pending interrupt into this CPU's list registers: the pending bit
/// goes first and comes back if no register was free, so an edge raised by
/// another core meanwhile is kept, never cleared unseen.
fn deliver(v: usize, intid: u32) {
    unpend(v, intid);
    if !inject(v, intid, false) {
        pend(v, intid);
    }
}

/// After every exit, on the guest CPU's own core: what the devices raised,
/// then every pending and enabled interrupt that is this CPU's goes into its
/// list registers; one that is another CPU's gets that CPU a kick.
fn sync() {
    let v = me();
    KICKED[v].store(false, Ordering::Release); // before the look: a later kick is a new one
    // the serial port's line, sampled: offered while it is high
    if uart_level() && irq_enabled(v, UART_INTID) {
        let t = route(UART_INTID);
        if t == v {
            inject(v, UART_INTID, true);
        } else {
            kick(t);
        }
    }
    // the devices' edges: taken once, by whichever CPU looks first, and kept
    // as pending for the CPU they are routed to
    if crate::vblk::irq_take() {
        pend(v, crate::vblk::INTID);
    }
    for i in 0..crate::vinput::N {
        if crate::vinput::irq_take(i) {
            pend(v, crate::vinput::INTID[i]);
        }
    }
    if crate::vcon::irq_take() {
        pend(v, crate::vcon::INTID);
    }
    for w in 1..3 {
        let mut p = GD.pending[w].load(Ordering::Acquire) & GD.enabled[w].load(Ordering::Acquire);
        while p != 0 {
            let b = p.trailing_zeros();
            p &= p - 1;
            let intid = (w as u32) * 32 + b;
            let t = route(intid);
            if t == v {
                deliver(v, intid);
            } else {
                kick(t);
            }
        }
    }
    // this CPU's own: IPIs from the others, its timer
    let mut p = GR[v].pending.load(Ordering::Acquire) & GR[v].enabled.load(Ordering::Acquire);
    while p != 0 {
        let b = p.trailing_zeros();
        p &= p - 1;
        deliver(v, b);
    }
}

/// The virtual timer fired on a guest CPU's core (gic.rs dispatch): its
/// output masked (the guest's handler masks it too and re-arms it with the
/// next event), the interrupt offered to that CPU; a second expiry while its
/// handler still runs is kept pending behind it.
pub fn vtimer_irq() {
    let ctl: u64;
    unsafe { core::arch::asm!("mrs {}, S3_3_C14_C3_1", out(reg) ctl) }; // CNTV_CTL_EL0
    if ctl & 0b101 == 0b101 && ctl & 0b010 == 0 {
        unsafe { core::arch::asm!("msr S3_3_C14_C3_1, {}", "isb", in(reg) ctl | 0b010) };
        let v = me();
        if !irq_enabled(v, VTIMER_INTID) || !inject(v, VTIMER_INTID, false) {
            pend(v, VTIMER_INTID);
        }
    }
}

// ---------------------------------------------------------------- distributor and redistributor
/// A set-enable/clear-enable/set-pending/clear-pending word of the shared
/// interrupts: writes are one atomic bit operation (two of the guest's CPUs
/// may be changing different interrupts of the same word at once). Word 0 is
/// each CPU's own, in its redistributor.
fn bits_rw(a: &[AtomicU32; 3], w: usize, write: bool, val: u32, set: bool) -> u64 {
    if w == 0 || w >= 3 {
        return 0;
    }
    if write {
        if set {
            a[w].fetch_or(val, Ordering::AcqRel);
        } else {
            a[w].fetch_and(!val, Ordering::AcqRel);
        }
        0
    } else {
        a[w].load(Ordering::Acquire) as u64
    }
}

/// The same for one CPU's own word.
fn bits0_rw(a: &AtomicU32, write: bool, val: u32, set: bool) -> u64 {
    if write {
        if set {
            a.fetch_or(val, Ordering::AcqRel);
        } else {
            a.fetch_and(!val, Ordering::AcqRel);
        }
        0
    } else {
        a.load(Ordering::Acquire) as u64
    }
}

fn prio_rw(p: &[AtomicU8], base: usize, write: bool, val: u64, size: u32) -> u64 {
    let mut r = 0u64;
    for k in 0..size as usize {
        let i = base + k;
        if i < p.len() {
            if write {
                p[i].store((val >> (8 * k)) as u8, Ordering::Relaxed);
            } else {
                r |= (p[i].load(Ordering::Relaxed) as u64) << (8 * k);
            }
        }
    }
    r
}

/// GICD (64 KiB at 0x0800_0000): 96 interrupts, one security state (DS).
pub fn gicd(off: u64, write: bool, val: u64, size: u32) -> u64 {
    let o = off as usize;
    let w = val as u32;
    match o {
        0x0000 => {
            if write {
                GD.ctlr.store(w & 0x13, Ordering::Relaxed);
                0
            } else {
                (GD.ctlr.load(Ordering::Relaxed) | (1 << 6)) as u64 // DS: one security state; RWP never set
            }
        }
        0x0004 => (9 << 19) | 2,        // TYPER: 10-bit IDs, 96 interrupts
        0x0008 => 0x0000_043B,          // IIDR: Arm
        0x0080..=0x00FF => {
            let i = (o - 0x80) / 4;
            if i == 0 || i >= 3 {
                0
            } else if write {
                GD.group[i].store(w, Ordering::Relaxed);
                0
            } else {
                GD.group[i].load(Ordering::Relaxed) as u64
            }
        }
        0x0100..=0x017F => bits_rw(&GD.enabled, (o - 0x100) / 4, write, w, true),
        0x0180..=0x01FF => bits_rw(&GD.enabled, (o - 0x180) / 4, write, w, false),
        0x0200..=0x027F => bits_rw(&GD.pending, (o - 0x200) / 4, write, w, true),
        0x0280..=0x02FF => bits_rw(&GD.pending, (o - 0x280) / 4, write, w, false),
        0x0400..=0x07FF => if o < 0x400 + 32 { 0 } else { prio_rw(&GD.prio, o - 0x400, write, val, size) },
        0x0C00..=0x0CFF => {
            let i = (o - 0xC00) / 4;
            if i < 2 || i >= 6 {
                0
            } else if write {
                GD.cfg[i].store(w, Ordering::Relaxed);
                0
            } else {
                GD.cfg[i].load(Ordering::Relaxed) as u64
            }
        }
        0x6000..=0x7FFF => {
            let i = (o - 0x6000) / 8;
            if !(32..NIRQ).contains(&i) {
                0
            } else if write {
                GD.router[i].store(val, Ordering::Relaxed);
                0
            } else {
                GD.router[i].load(Ordering::Relaxed)
            }
        }
        0xFFE8 => 0x30, // PIDR2: GICv3
        _ => 0,
    }
}

/// A redistributor's TYPER for guest CPU `v` of `n`: its processor number
/// and its affinity (0.0.0.v, as VMPIDR_EL2 gives that CPU), Last on the
/// final frame so the guest's walk over the frames stops there.
pub fn gicr_typer(v: usize, n: usize) -> u64 {
    ((v as u64) << 32) | ((v as u64) << 8) | if v + 1 == n { 1 << 4 } else { 0 }
}

/// GICR (0x080A_0000): one RD frame + SGI frame (128 KiB) per CPU of the
/// guest, in order.
pub fn gicr(off: u64, write: bool, val: u64, size: u32) -> u64 {
    let v = (off / GICR_SIZE) as usize;
    if v >= MAX_VCPU {
        return 0;
    }
    let r = &GR[v];
    let o = (off % GICR_SIZE) as usize;
    let w = val as u32;
    if o < 0x10000 {
        return match o {
            0x0000 => 0,                  // CTLR: no LPIs, RWP clear
            0x0004 => 0x0000_043B,        // IIDR
            // TYPER: read whole (Linux does) or by halves
            0x0008 => if size == 8 { gicr_typer(v, ncpus()) } else { gicr_typer(v, ncpus()) & 0xFFFF_FFFF },
            0x000C => gicr_typer(v, ncpus()) >> 32,
            0x0014 => {
                if write {
                    r.waker.store((w & 2) | ((w & 2) << 1), Ordering::Relaxed); // ChildrenAsleep follows ProcessorSleep
                    0
                } else {
                    r.waker.load(Ordering::Relaxed) as u64
                }
            }
            0xFFE8 => 0x30,               // PIDR2: GICv3
            _ => 0,
        };
    }
    match o - 0x10000 {
        0x0080 => {
            if write {
                r.group.store(w, Ordering::Relaxed);
                0
            } else {
                r.group.load(Ordering::Relaxed) as u64
            }
        }
        0x0100 => bits0_rw(&r.enabled, write, w, true),
        0x0180 => bits0_rw(&r.enabled, write, w, false),
        0x0200 => bits0_rw(&r.pending, write, w, true),
        0x0280 => bits0_rw(&r.pending, write, w, false),
        x @ 0x0400..=0x041F => prio_rw(&r.prio, x - 0x400, write, val, size),
        0x0C00 | 0x0C04 => {
            let i = (o - 0x10000 - 0xC00) / 4;
            if write {
                r.cfg[i].store(w, Ordering::Relaxed);
                0
            } else {
                r.cfg[i].load(Ordering::Relaxed) as u64
            }
        }
        _ => 0,
    }
}

// ---------------------------------------------------------------- the serial port (16550, DesignWare's extras)
fn uart_level() -> bool {
    let u = ua();
    (u.ier & 1 != 0 && rx_avail()) || (u.ier & 2 != 0 && u.thri)
}

fn iir(u: &mut Uart) -> u64 {
    let fifo = if u.fcr & 1 != 0 { 0xC0 } else { 0 };
    if u.ier & 1 != 0 && rx_avail() {
        return 0x04 | fifo;
    }
    if u.ier & 2 != 0 && u.thri {
        u.thri = false; // reading IIR acknowledges the THR-empty interrupt
        return 0x02 | fifo;
    }
    0x01 | fifo
}

/// One access to the serial port (reg-shift 2: registers 4 bytes apart).
pub fn uart(off: u64, write: bool, val: u64) -> u64 {
    let u = ua();
    let dlab = u.lcr & 0x80 != 0;
    let b = val as u8;
    match (off, write) {
        (0x00, false) => if dlab { u.dll as u64 } else { rx_pop().unwrap_or(0) as u64 },
        (0x00, true) => {
            if dlab {
                u.dll = b;
            } else if u.mcr & 0x10 != 0 {
                console_in(b); // loopback (MCR bit 4): the byte comes back as received
                u.thri = true;
            } else {
                out_byte(b);
                u.thri = true; // sent at once: the holding register is empty again
            }
            0
        }
        (0x04, false) => if dlab { u.dlm as u64 } else { u.ier as u64 },
        (0x04, true) => {
            if dlab {
                u.dlm = b;
            } else {
                let was = u.ier;
                u.ier = b & 0x0F;
                if u.ier & 2 != 0 && was & 2 == 0 {
                    u.thri = true; // enabling it with the register empty raises it
                }
            }
            0
        }
        (0x08, false) => iir(u),
        (0x08, true) => {
            u.fcr = b;
            if b & 2 != 0 {
                rx_flush();
            }
            0
        }
        (0x0C, false) => u.lcr as u64,
        (0x0C, true) => {
            u.lcr = b;
            0
        }
        (0x10, false) => u.mcr as u64,
        (0x10, true) => {
            u.mcr = b;
            0
        }
        (0x14, false) => (if rx_avail() { 1 } else { 0 }) | 0x60, // LSR: data ready; THRE and TEMT
        (0x18, false) => {
            if u.mcr & 0x10 != 0 {
                let m = u.mcr as u64;
                ((m & 2) << 3) | ((m & 1) << 5) | ((m & 4) << 4) | ((m & 8) << 4) // MSR in loopback
            } else {
                0xB0 // MSR: DCD, DSR, CTS
            }
        }
        (0x1C, false) => u.scr as u64,
        (0x1C, true) => {
            u.scr = b;
            0
        }
        (0x7C, false) => 0x06 | (if rx_avail() { 0x08 } else { 0 }), // USR: not busy, TX FIFO empty
        _ => 0,
    }
}

// ---------------------------------------------------------------- exits
/// An exit from the guest (isolation.rs): kind 0 synchronous, 1 IRQ, 2 SError.
pub fn exit(kind: u64, esr: u64, far: u64, frame: *mut Frame) -> *mut Frame {
    EXITS.fetch_add(1, Ordering::Relaxed);
    if kind == 1 {
        let next = gic::handle_irq(frame);
        sync();
        if STOP.load(Ordering::Acquire) {
            leave(unsafe { &mut *frame }, "ended from HOM3OS");
        }
        return next;
    }
    let f = unsafe { &mut *frame };
    if kind == 2 {
        stop(f, "an SError from the guest");
        return frame;
    }
    let ec = (esr >> 26) & 0x3F;
    match ec {
        0x16 | 0x17 => {
            // HVC: the return address is already past it. SMC (trapped): it
            // is the SMC itself, stepped over when the guest goes on.
            match psci(f) {
                After::Go => {
                    if ec == 0x17 {
                        f.elr += 4;
                    }
                }
                After::CpuOff => {
                    leave_cpu(f);
                    return frame;
                }
                After::Stop(why) => {
                    stop(f, why);
                    return frame;
                }
            }
        }
        0x24 => {
            if !mmio(f, esr, far) {
                stop_with(f, "a device access HOM3OS cannot emulate", ec, esr, far);
                return frame;
            }
            f.elr += 4;
        }
        0x18 => {
            // a trapped system register. ICC_SGI1R_EL1 (traps with IMO set):
            // the guest's IPIs, kept pending for each CPU named (itself too:
            // Linux sends itself IPIs for deferred work) and the others
            // kicked; the rest (IMPLEMENTATION DEFINED, ACTLR, the physical
            // timer, debug): reads as zero, writes ignored
            let rt = ((esr >> 5) & 0x1F) as usize;
            let read = esr & 1 != 0;
            if !read && esr & SYSREG_MASK == SGI1R_ID {
                let v = if rt < 31 { f.x[rt] } else { 0 };
                let s = me();
                let id = ((v >> 24) & 0xF) as u32;
                let hit = sgi_targets(v, s, ncpus());
                for t in 0..MAX_VCPU {
                    if hit & (1 << t) != 0 && vstate(t) == V_ON {
                        pend(t, id);
                        if t != s {
                            kick(t);
                        }
                    }
                }
            } else if read && rt < 31 {
                f.x[rt] = 0;
            }
            f.elr += 4;
        }
        0x01 => f.elr += 4, // WFI/WFE, if ever trapped
        _ => {
            stop_with(f, "an exception HOM3OS does not handle", ec, esr, far);
            return frame;
        }
    }
    sync();
    if STOP.load(Ordering::Acquire) {
        leave(f, "ended from HOM3OS");
    }
    frame
}

/// The guest CPUs an ICC_SGI1R_EL1 value names, as a bit mask, sent by CPU
/// `s` of `n`: "all but self" (IRM), or the target list within affinity
/// 0.0.0.x (every CPU of the guest is there). CPUs the guest has not got
/// are never named.
pub fn sgi_targets(v: u64, s: usize, n: usize) -> u32 {
    let all = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
    if v & (1 << 40) != 0 {
        return all & !(1u32 << s);
    }
    if (v >> 16) & 0xFF != 0 || (v >> 32) & 0xFF != 0 || (v >> 48) & 0xFF != 0 {
        return 0;
    }
    (v & 0xFFFF) as u32 & all
}

/// What the guest does after a PSCI call.
pub enum After {
    /// goes on (the answer is in x0)
    Go,
    /// this CPU turned itself off
    CpuOff,
    /// the whole guest is done
    Stop(&'static str),
}

// PSCI's answers
const PSCI_SUCCESS: i64 = 0;
const PSCI_NOT_SUPPORTED: i64 = -1;
const PSCI_INVALID_PARAMETERS: i64 = -2;
const PSCI_DENIED: i64 = -3;
const PSCI_ALREADY_ON: i64 = -4;
const PSCI_ON_PENDING: i64 = -5;

/// A PSCI target (an MPIDR) as one of this guest's CPUs: affinity 0.0.0.n
/// with n below `n_cpus`.
pub fn psci_cpu(target: u64, n_cpus: usize) -> Option<usize> {
    let n = (target & 0xFF) as usize;
    if target & 0xFF_00FF_FF00 != 0 || n >= n_cpus {
        None
    } else {
        Some(n)
    }
}

/// CPU_ON: guest CPU `target` starts at `entry` with `ctx` in x0, on its own
/// core, as a thread of its own that holds that core.
fn cpu_on(target: u64, entry: u64, ctx: u64) -> i64 {
    let n = match psci_cpu(target, ncpus()) {
        Some(n) => n,
        None => return PSCI_INVALID_PARAMETERS,
    };
    match VSTATE[n].compare_exchange(V_OFF, V_PENDING, Ordering::AcqRel, Ordering::Acquire) {
        Err(V_ON) => return PSCI_ALREADY_ON,
        Err(_) => return PSCI_ON_PENDING,
        Ok(_) => {}
    }
    VENTRY[n].store(entry, Ordering::Release);
    VCTX[n].store(ctx, Ordering::Release);
    KICKED[n].store(false, Ordering::Release);
    match sched::spawn("vcpu", PRIO, vcpu_secondary) {
        Some(slot) => {
            ALIVE.fetch_add(1, Ordering::AcqRel);
            VSLOT[n].store(slot, Ordering::Release); // the thread finds itself by this
            sched::set_affinity(slot, 1 << VCPU_CORE[n]);
            sched::hold_core(VCPU_CORE[n], slot); // that core is this CPU's alone until it leaves
            PSCI_SUCCESS
        }
        None => {
            VSTATE[n].store(V_OFF, Ordering::Release);
            puts("\n    vm: no kernel thread free for another CPU of the guest: it goes on with fewer\n");
            PSCI_DENIED
        }
    }
}

/// PSCI 1.0 and SMCCC over HVC/SMC.
pub fn psci(f: &mut Frame) -> After {
    let fid = f.x[0] as u32;
    let r: i64 = match fid {
        0x8400_0000 => 0x1_0000,                // PSCI_VERSION: 1.0
        0x8400_0001 | 0xC400_0001 => PSCI_SUCCESS, // CPU_SUSPEND: back at once
        0x8400_0002 => return After::CpuOff,
        0x8400_0003 | 0xC400_0003 => cpu_on(f.x[1], f.x[2], f.x[3]),
        0x8400_0004 | 0xC400_0004 => match psci_cpu(f.x[1], ncpus()) {
            // AFFINITY_INFO: 0 on, 1 off, 2 on its way
            Some(n) => match vstate(n) {
                V_ON => 0,
                V_PENDING => 2,
                _ => 1,
            },
            None => PSCI_INVALID_PARAMETERS,
        },
        0x8400_0006 => 2,                       // MIGRATE_INFO_TYPE: no migration
        0x8400_0008 => return After::Stop("the guest powered off"),
        0x8400_0009 => return After::Stop("the guest asked to restart (`vm` starts it again)"),
        0x8400_000A => match f.x[1] as u32 {
            0x8400_0000..=0x8400_0004 | 0x8400_0006 | 0x8400_0008..=0x8400_000A | 0xC400_0001 | 0xC400_0003 | 0xC400_0004 => PSCI_SUCCESS,
            _ => PSCI_NOT_SUPPORTED,
        },
        _ => PSCI_NOT_SUPPORTED,                // SMCCC 1.0, no extras
    };
    f.x[0] = r as u64;
    After::Go
}

/// A data abort on unmapped guest memory: the GIC's or the serial port's.
fn mmio(f: &mut Frame, esr: u64, far: u64) -> bool {
    if esr & (1 << 24) == 0 {
        return false; // no instruction syndrome (e.g. a load pair): not emulated
    }
    MMIO.fetch_add(1, Ordering::Relaxed);
    let size = 1u32 << ((esr >> 22) & 3);
    let sse = esr & (1 << 21) != 0;
    let srt = ((esr >> 16) & 0x1F) as usize;
    let sf = esr & (1 << 15) != 0;
    let write = esr & (1 << 6) != 0;
    let hpfar: u64;
    unsafe { core::arch::asm!("mrs {}, S3_4_C6_C0_4", out(reg) hpfar) }; // HPFAR_EL2
    let ipa = (((hpfar >> 4) & 0xF_FFFF_FFFF) << 12) | (far & 0xFFF);
    let val = if srt < 31 { f.x[srt] } else { 0 };
    let r = if (GICD_IPA..GICD_IPA + GICD_SIZE).contains(&ipa) {
        gicd(ipa - GICD_IPA, write, val, size)
    } else if (GICR_IPA..GICR_IPA + GICR_SIZE * ncpus() as u64).contains(&ipa) {
        gicr(ipa - GICR_IPA, write, val, size)
    } else if (UART_IPA..UART_IPA + UART_SIZE).contains(&ipa) {
        uart(ipa - UART_IPA, write, val)
    } else if (crate::vblk::IPA..crate::vblk::IPA + crate::vblk::SIZE).contains(&ipa) {
        crate::vblk::mmio(ipa - crate::vblk::IPA, write, val, size)
    } else if let Some(i) = crate::vinput::which(ipa) {
        crate::vinput::mmio(i, ipa - crate::vinput::IPA[i], write, val, size)
    } else if (crate::vcon::IPA..crate::vcon::IPA + crate::vcon::SIZE).contains(&ipa) {
        crate::vcon::mmio(ipa - crate::vcon::IPA, write, val, size)
    } else {
        if !UNMAPPED_SAID.swap(true, Ordering::Relaxed) {
            puts("\n    vm: the guest touched unmapped address ");
            put_hex(ipa);
            puts(" (reads 0, writes ignored; said once)\n");
        }
        0
    };
    if !write && srt < 31 {
        f.x[srt] = load_value(r, size, sse, sf);
    }
    true
}

/// What a load of `size` bytes puts in its register.
pub fn load_value(r: u64, size: u32, sse: bool, sf: bool) -> u64 {
    let bits = size * 8;
    let mut v = if bits >= 64 { r } else { r & ((1u64 << bits) - 1) };
    if sse && bits < 64 && v & (1u64 << (bits - 1)) != 0 {
        v |= !((1u64 << bits) - 1);
    }
    if !sf {
        v &= 0xFFFF_FFFF;
    }
    v
}

fn stop_with(f: &mut Frame, why: &str, ec: u64, esr: u64, far: u64) {
    puts("\n    vm: ");
    puts(why);
    puts(": EC ");
    put_hex(ec);
    puts(", ESR ");
    put_hex(esr);
    puts(", at ");
    put_hex(f.elr);
    puts(", FAR ");
    put_hex(far);
    puts("\n");
    stop(f, "see the line above");
}

/// Why the guest stops, said once (each of its CPUs passes here).
fn say_stop(why: &str) {
    if !STOP_SAID.swap(true, Ordering::AcqRel) {
        puts("\n    vm: stopped: ");
        puts(why);
        puts("\n> ");
    }
}

/// Guest CPU `v` is gone: its core back to the host's settings when it had
/// been set up (`was_on`), the hold on that core released, its records
/// closed. With the guest's last CPU the guest itself is gone: its screen
/// comes down on core 0 (tick) and a new one may start.
fn cpu_gone(v: usize, was_on: bool) {
    if was_on {
        core_off(v);
    }
    sched::release_core(VCPU_CORE[v]); // the host's EL2 controls are back: that core takes any thread again
    VSTATE[v].store(V_OFF, Ordering::Release);
    VSLOT[v].store(usize::MAX, Ordering::Release);
    if ALIVE.fetch_sub(1, Ordering::AcqRel) == 1 {
        SCREEN_DOWN.store(true, Ordering::Release);
        ATTACHED.store(false, Ordering::Release);
        STOP.store(false, Ordering::Release);
        RUNNING.store(false, Ordering::Release);
    }
}

/// The thread of a guest CPU finishes as an ordinary kernel thread
/// (vcpu_finished at EL2, then the scheduler's thread exit).
fn finish(f: &mut Frame) {
    f.elr = vcpu_finished as *const () as usize as u64;
    f.spsr = 0x49; // EL2h, as kernel threads run
    f.x[30] = sched::thread_exit_addr();
}

/// The whole guest ends, from this CPU: the others are told (the stop flag
/// and a kick each) and leave at their next exit; a new guest can start
/// only when the last of them has.
fn stop(f: &mut Frame, why: &str) {
    STOP.store(true, Ordering::Release);
    say_stop(why);
    poke_all();
    cpu_gone(me(), true);
    finish(f);
}

/// This CPU follows a stop begun elsewhere (HOM3OS, or another of its CPUs).
fn leave(f: &mut Frame, why: &str) {
    say_stop(why);
    cpu_gone(me(), true);
    finish(f);
}

/// PSCI CPU_OFF: this CPU alone leaves; the guest goes on with the others
/// (and is gone with its last).
fn leave_cpu(f: &mut Frame) {
    if ALIVE.load(Ordering::Acquire) <= 1 {
        say_stop("the guest turned its last CPU off");
    }
    cpu_gone(me(), true);
    finish(f);
}

extern "C" fn vcpu_finished() {}

// ---------------------------------------------------------------- a guest CPU's core
/// The core this thread stands on becomes guest CPU `v`: the host's HCR_EL2
/// kept for the way back, the guest's stage 2, timer rules, virtual GIC
/// interface and identity (affinity 0.0.0.v) in the core's EL2 registers.
fn core_on(v: usize) {
    let l1 = core::ptr::addr_of!(S2_L1) as u64;
    unsafe {
        let h: u64;
        core::arch::asm!("mrs {}, hcr_el2", out(reg) h);
        VHCR[v].store(h, Ordering::Release);
        core::arch::asm!("msr sctlr_el1, {}", in(reg) 0x30D0_0800u64);
        core::arch::asm!("msr cpacr_el1, {}", in(reg) 3u64 << 20);
        core::arch::asm!("msr S3_4_C0_C0_5, {}", in(reg) 0x8000_0000u64 | v as u64); // VMPIDR_EL2: this CPU's number
        core::arch::asm!("msr S3_4_C14_C0_3, {}", in(reg) 0u64); // CNTVOFF_EL2: one time for all its CPUs
        let midr: u64;
        core::arch::asm!("mrs {}, midr_el1", out(reg) midr);
        core::arch::asm!("msr S3_4_C0_C0_0, {}", in(reg) midr); // VPIDR_EL2
        let ch: u64;
        core::arch::asm!("mrs {}, S3_4_C14_C1_0", out(reg) ch); // CNTHCTL_EL2
        core::arch::asm!("msr S3_4_C14_C1_0, {}", in(reg) (ch & !3) | 1); // counter readable, physical timer trapped
        core::arch::asm!("msr S3_3_C14_C3_1, {}", in(reg) 0u64); // CNTV_CTL_EL0
        let sre: u64;
        core::arch::asm!("mrs {}, S3_4_C12_C9_5", out(reg) sre); // ICC_SRE_EL2
        core::arch::asm!("msr S3_4_C12_C9_5, {}", "isb", in(reg) sre | 0x9); // SRE, Enable for EL1
        core::arch::asm!("msr S3_4_C12_C11_7, {}", in(reg) 0u64); // ICH_VMCR_EL2
    }
    for i in 0..4 {
        lr_write(i, 0);
    }
    unsafe {
        core::arch::asm!("msr S3_4_C12_C11_0, {}", in(reg) 1u64); // ICH_HCR_EL2.En
        core::arch::asm!("msr S3_4_C2_C1_2, {}", in(reg) VTCR); // VTCR_EL2
        core::arch::asm!("msr S3_4_C2_C1_0, {}", in(reg) (VMID << 48) | l1); // VTTBR_EL2
        core::arch::asm!("isb", "tlbi vmalls12e1is", "dsb ish", "isb");
        let h = VHCR[v].load(Ordering::Acquire);
        core::arch::asm!("msr hcr_el2, {}", "isb", in(reg) HCR_GUEST | (h & (HCR_IMO | HCR_FMO)));
    }
    gic::enable_local(VTIMER_INTID);
}

fn core_off(v: usize) {
    gic::disable_local(VTIMER_INTID);
    unsafe {
        core::arch::asm!("msr S3_3_C14_C3_1, {}", in(reg) 0u64); // CNTV_CTL_EL0
        core::arch::asm!("msr S3_4_C12_C11_0, {}", in(reg) 0u64); // ICH_HCR_EL2
    }
    for i in 0..4 {
        lr_write(i, 0);
    }
    unsafe {
        let h = VHCR[v].load(Ordering::Acquire);
        core::arch::asm!("msr hcr_el2, {}", "isb", in(reg) h);
        core::arch::asm!("msr S3_4_C2_C1_0, {}", "isb", in(reg) 0u64); // VTTBR_EL2
    }
}

extern "C" {
    fn hv_launch(f: *mut Frame) -> !;
}

/// The calling thread, a guest CPU's at its start, moves to core `c`: it is
/// pinned there and the core is held for it, so each voluntary yield lets
/// the scheduler move it at once (no tick to wait for). A kernel thread with
/// interrupts on: the one place a yield is repeated (sched::pause is the
/// wait everywhere else; a yield with interrupts masked switches nothing).
fn onto_core(c: usize) {
    while cpu::id() != c || !running() {
        sched::yield_now(); // on its core, and the guest marked running, before the host's controls change there
    }
}

/// The guest's first CPU: on core 7, set up, then into the guest for good.
extern "C" fn vcpu_entry() {
    onto_core(VCPU_CORE[0]);
    core_on(0);
    let mut f = Frame { x: [0; 31], elr: 0, spsr: 0x3C5, pad: 0, v: [0; 32], fpcr: 0, fpsr: 0 };
    f.elr = VENTRY[0].load(Ordering::Acquire);
    f.x[0] = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DTB_IPA)) };
    puts("    vm: core 7 enters the guest at ");
    put_hex(f.elr);
    puts("\n");
    VSTATE[0].store(V_ON, Ordering::Release);
    unsafe { hv_launch(&mut f) }
}

/// A further CPU of the guest (PSCI CPU_ON): its thread finds which CPU it
/// is, moves to that CPU's core, and enters the guest where the guest's
/// kernel asked, with its context value, at EL1 with interrupts masked and
/// the MMU off, as PSCI promises.
extern "C" fn vcpu_secondary() {
    let slot = sched::current();
    // which CPU: the one this thread's slot was stored for (cpu_on stores it
    // right after the spawn, so the wait is a few instructions long)
    let v = loop {
        let mut found = MAX_VCPU;
        for n in 1..MAX_VCPU {
            if VSLOT[n].load(Ordering::Acquire) == slot {
                found = n;
            }
        }
        if found < MAX_VCPU {
            break found;
        }
        sched::pause(); // a tick, with interrupts in: never a spin
    };
    onto_core(VCPU_CORE[v]); // on its own core before that core's controls change
    if STOP.load(Ordering::Acquire) || !running() {
        cpu_gone(v, false); // the guest stopped while this CPU was on its way
        return;
    }
    core_on(v);
    let mut f = Frame { x: [0; 31], elr: 0, spsr: 0x3C5, pad: 0, v: [0; 32], fpcr: 0, fpsr: 0 };
    f.elr = VENTRY[v].load(Ordering::Acquire);
    f.x[0] = VCTX[v].load(Ordering::Acquire);
    VSTATE[v].store(V_ON, Ordering::Release);
    unsafe { hv_launch(&mut f) }
}

/// The guest's CPUs, said: how many, and the cores they are on.
fn say_cpus(n: usize) {
    put_dec(n as u32);
    puts(if n == 1 { " CPU (core " } else { " CPUs (cores " });
    for k in 0..n {
        if k > 0 {
            puts(", ");
        }
        put_dec(VCPU_CORE[k] as u32);
    }
    puts(")");
}

/// The guest's memory, said: where it lies, and where the guest sees it.
fn say_ram() {
    if high_ram() {
        puts("3 GiB (512 MiB at 0xc0400000 and 2560 MiB at 0x100000000; it sees 0x40000000)");
    } else {
        puts("512 MiB at 0xc0400000 (it sees 0x40000000; no DDR record for memory above 4 GiB)");
    }
}

// ---------------------------------------------------------------- stage 2
/// The guest's memory: IPA 0x4000_0000 + 512 MiB onto 0xC040_0000, then (when
/// HOM3OS has it) IPA 0x6000_0000 up to 4 GiB onto 0x1_0000_0000, 2 MiB
/// blocks through three level-2 tables (IPA 1, 2 and 3 GiB); everything else
/// unmapped (devices trap).
pub fn s2_build() {
    let l1 = unsafe { &mut *core::ptr::addr_of_mut!(S2_L1) };
    let l2 = unsafe { &mut *core::ptr::addr_of_mut!(S2_L2) };
    for e in l1.0.iter_mut() {
        *e = 0;
    }
    for t in l2.iter_mut() {
        for e in t.0.iter_mut() {
            *e = 0;
        }
    }
    let low = GUEST_SIZE / 0x20_0000;
    for i in 0..low {
        l2[0].0[i] = (GUEST_PA + i * 0x20_0000) as u64 | S2_BLOCK;
    }
    let high = high_ram();
    if high {
        for k in 0..(GUEST_HIGH_SIZE / 0x20_0000) as usize {
            let idx = low + k; // 2 MiB blocks from IPA 0x4000_0000
            l2[idx / 512].0[idx % 512] = (GUEST_HIGH_PA + (k as u64) * 0x20_0000) | S2_BLOCK;
        }
    }
    let l2_base = core::ptr::addr_of!(S2_L2) as u64; // three 4 KiB tables, 4 KiB aligned
    for t in 0..3usize {
        if t == 0 || high {
            l1.0[(GUEST_IPA >> 30) as usize + t] = (l2_base + (t as u64) * 4096) | S2_TABLE;
        }
    }
    clean(core::ptr::addr_of!(S2_L1) as usize, 4096);
    clean(core::ptr::addr_of!(S2_L2) as usize, 3 * 4096);
}

/// Clean a range to the point of coherency (the guest starts with caches off).
fn clean(start: usize, len: usize) {
    let ctr: u64;
    unsafe { core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr) };
    let line = 4usize << ((ctr >> 16) & 0xF);
    let mut a = start & !(line - 1);
    while a < start + len {
        unsafe { core::arch::asm!("dc cvac, {}", in(reg) a) };
        a += line;
    }
    unsafe { core::arch::asm!("dsb sy") };
}

/// Clean and invalidate a range: what HOM3OS wrote reaches memory and leaves its
/// caches, so the guest's write-combined screen (and the display, which reads
/// memory) is never overwritten by a late eviction, and HOM3OS's next read
/// comes from memory, not from a line cached before the guest drew.
fn clean_inval(start: usize, len: usize) {
    let ctr: u64;
    unsafe { core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr) };
    let line = 4usize << ((ctr >> 16) & 0xF);
    let mut a = start & !(line - 1);
    while a < start + len {
        unsafe { core::arch::asm!("dc civac, {}", in(reg) a) };
        a += line;
    }
    unsafe { core::arch::asm!("dsb sy") };
}

// ---------------------------------------------------------------- the guest's device tree
struct Fdt {
    s: [u8; 4096],
    sn: usize,
    t: [u8; 1024],
    tn: usize,
}

impl Fdt {
    fn put32(&mut self, v: u32) {
        self.s[self.sn..self.sn + 4].copy_from_slice(&v.to_be_bytes());
        self.sn += 4;
    }
    fn put_padded(&mut self, b: &[u8]) {
        self.s[self.sn..self.sn + b.len()].copy_from_slice(b);
        self.sn += b.len();
        while self.sn % 4 != 0 {
            self.s[self.sn] = 0;
            self.sn += 1;
        }
    }
    fn begin(&mut self, name: &str) {
        self.put32(1);
        let n = name.as_bytes();
        self.s[self.sn..self.sn + n.len()].copy_from_slice(n);
        self.s[self.sn + n.len()] = 0;
        self.sn += n.len() + 1;
        while self.sn % 4 != 0 {
            self.s[self.sn] = 0;
            self.sn += 1;
        }
    }
    fn end(&mut self) {
        self.put32(2);
    }
    fn name_off(&mut self, name: &str) -> u32 {
        let n = name.as_bytes();
        let mut i = 0;
        while i < self.tn {
            let mut j = i;
            while j < self.tn && self.t[j] != 0 {
                j += 1;
            }
            if &self.t[i..j] == n {
                return i as u32;
            }
            i = j + 1;
        }
        let off = self.tn;
        self.t[off..off + n.len()].copy_from_slice(n);
        self.t[off + n.len()] = 0;
        self.tn += n.len() + 1;
        off as u32
    }
    fn prop(&mut self, name: &str, val: &[u8]) {
        let off = self.name_off(name);
        self.put32(3);
        self.put32(val.len() as u32);
        self.put32(off);
        self.put_padded(val);
    }
    fn prop_cells(&mut self, name: &str, cells: &[u32]) {
        let mut b = [0u8; 64];
        for (i, c) in cells.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&c.to_be_bytes());
        }
        self.prop(name, &b[..cells.len() * 4]);
    }
    fn prop_str(&mut self, name: &str, v: &str) {
        let mut b = [0u8; 256];
        let n = v.len().min(255);
        b[..n].copy_from_slice(&v.as_bytes()[..n]);
        self.prop(name, &b[..n + 1]);
    }
    /// header, empty reservation map, structure, strings -> `out`
    fn finish(&mut self, out: &mut [u8]) -> usize {
        self.put32(9);
        let off_struct = 40 + 16;
        let off_strings = off_struct + self.sn;
        let total = off_strings + self.tn;
        let hdr: [u32; 10] = [0xD00D_FEED, total as u32, off_struct as u32, off_strings as u32, 40, 17, 16, 0, self.tn as u32, self.sn as u32];
        for (i, h) in hdr.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&h.to_be_bytes());
        }
        for b in out[40..56].iter_mut() {
            *b = 0;
        }
        out[off_struct..off_struct + self.sn].copy_from_slice(&self.s[..self.sn]);
        out[off_strings..off_strings + self.tn].copy_from_slice(&self.t[..self.tn]);
        total
    }
}

/// The guest's machine, described for its kernel.
pub fn build_dtb(out: &mut [u8], initrd: (u64, u64)) -> usize {
    let mut d = Fdt { s: [0; 4096], sn: 0, t: [0; 1024], tn: 0 };
    d.begin("");
    d.prop_cells("#address-cells", &[2]);
    d.prop_cells("#size-cells", &[2]);
    d.prop_str("compatible", "hom3,guest");
    d.prop_str("model", "HOM3 Linux inside HOM3OS");
    d.prop_cells("interrupt-parent", &[1]);
    d.begin("chosen");
    // the framebuffer below sits in chosen, as a boot loader leaves one: its
    // reg must translate to a CPU address, which takes the cells and an empty
    // ranges here (the simple-framebuffer binding's own example). Without them
    // Linux named the device "chosen:framebuffer@5fc00000", gave it no memory,
    // and simpledrm refused it with -22.
    d.prop_cells("#address-cells", &[2]);
    d.prop_cells("#size-cells", &[2]);
    d.prop("ranges", &[]);
    d.prop_str("bootargs", cmdline());
    d.prop_str("stdout-path", "serial0:1500000n8");
    d.prop_cells("linux,initrd-start", &[(initrd.0 >> 32) as u32, initrd.0 as u32]);
    d.prop_cells("linux,initrd-end", &[(initrd.1 >> 32) as u32, initrd.1 as u32]);
    // the guest's screen: a simple-framebuffer in chosen, as a boot loader
    // leaves one (the kernel's simplefb/simpledrm drive it; fbcon and a
    // desktop draw into it), the panel's own geometry
    let (_, pw, ph, pstride) = crate::screen::panel();
    let (fw, fh, fs) = if pw == 0 { (800, 1280, 3200) } else { (pw as u32, ph as u32, (pstride * 4) as u32) };
    d.begin("framebuffer@5fc00000");
    d.prop_str("compatible", "simple-framebuffer");
    d.prop_cells("reg", &[(GUEST_FB_IPA >> 32) as u32, GUEST_FB_IPA as u32, 0, GUEST_FB_SIZE as u32]);
    d.prop_cells("width", &[fw]);
    d.prop_cells("height", &[fh]);
    d.prop_cells("stride", &[fs]);
    d.prop_str("format", "x8r8g8b8");
    d.prop_str("status", "okay");
    d.end();
    d.end();
    // the framebuffer kept out of the guest's page allocator
    d.begin("reserved-memory");
    d.prop_cells("#address-cells", &[2]);
    d.prop_cells("#size-cells", &[2]);
    d.prop("ranges", &[]);
    d.begin("framebuffer@5fc00000");
    d.prop_cells("reg", &[(GUEST_FB_IPA >> 32) as u32, GUEST_FB_IPA as u32, 0, GUEST_FB_SIZE as u32]);
    d.prop("no-map", &[]);
    d.end();
    d.end();
    d.begin("aliases");
    d.prop_str("serial0", "/uart@9000000");
    d.end();
    let ram = guest_ram();
    d.begin("memory@40000000");
    d.prop_str("device_type", "memory");
    d.prop_cells("reg", &[0, GUEST_IPA as u32, 0, ram as u32]);
    d.end();
    d.begin("cpus");
    d.prop_cells("#address-cells", &[1]);
    d.prop_cells("#size-cells", &[0]);
    // one node per CPU of this guest; the others are started through PSCI
    let n = ncpus();
    for (k, name) in ["cpu@0", "cpu@1", "cpu@2", "cpu@3"].iter().enumerate().take(n) {
        d.begin(name);
        d.prop_str("device_type", "cpu");
        d.prop_str("compatible", "arm,armv8");
        d.prop_cells("reg", &[k as u32]);
        d.prop_str("enable-method", "psci");
        d.end();
    }
    d.end();
    d.begin("psci");
    d.prop("compatible", b"arm,psci-1.0\0arm,psci-0.2\0");
    d.prop_str("method", "hvc");
    d.end();
    d.begin("timer");
    d.prop_str("compatible", "arm,armv8-timer");
    d.prop_cells("interrupts", &[1, 13, 4, 1, 14, 4, 1, 11, 4, 1, 10, 4]);
    d.prop("always-on", &[]);
    d.end();
    d.begin("intc@8000000");
    d.prop_str("compatible", "arm,gic-v3");
    d.prop_cells("#interrupt-cells", &[3]);
    d.prop_cells("#address-cells", &[2]);
    d.prop_cells("#size-cells", &[2]);
    d.prop("interrupt-controller", &[]);
    // one redistributor frame pair per CPU, in a row
    d.prop_cells("reg", &[0, GICD_IPA as u32, 0, GICD_SIZE as u32, 0, GICR_IPA as u32, 0, (GICR_SIZE as u32) * n as u32]);
    d.prop_cells("phandle", &[1]);
    d.end();
    d.begin("uart@9000000");
    d.prop("compatible", b"snps,dw-apb-uart\0ns16550a\0"); // the DesignWare driver first; the plain 8250 one binds if it declines
    d.prop_cells("reg", &[0, UART_IPA as u32, 0, UART_SIZE as u32]);
    d.prop_cells("interrupts", &[0, UART_INTID - 32, 4]);
    d.prop_cells("reg-shift", &[2]);
    d.prop_cells("reg-io-width", &[4]);
    d.prop_cells("clock-frequency", &[24_000_000]);
    d.end();
    d.begin("virtio_mmio@a000000");
    d.prop_str("compatible", "virtio,mmio");
    d.prop_cells("reg", &[0, crate::vblk::IPA as u32, 0, crate::vblk::SIZE as u32]);
    d.prop_cells("interrupts", &[0, crate::vblk::INTID - 32, 1]); // edge
    d.prop("dma-coherent", &[]);
    d.end();
    // the guest's keyboard, mouse and touch (vinput.rs)
    d.begin("virtio_mmio@a000200");
    d.prop_str("compatible", "virtio,mmio");
    d.prop_cells("reg", &[0, crate::vinput::IPA_KBD as u32, 0, crate::vinput::SIZE as u32]);
    d.prop_cells("interrupts", &[0, crate::vinput::INTID_KBD - 32, 1]); // edge
    d.prop("dma-coherent", &[]);
    d.end();
    d.begin("virtio_mmio@a000400");
    d.prop_str("compatible", "virtio,mmio");
    d.prop_cells("reg", &[0, crate::vinput::IPA_MOUSE as u32, 0, crate::vinput::SIZE as u32]);
    d.prop_cells("interrupts", &[0, crate::vinput::INTID_MOUSE - 32, 1]); // edge
    d.prop("dma-coherent", &[]);
    d.end();
    d.begin("virtio_mmio@a000600");
    d.prop_str("compatible", "virtio,mmio");
    d.prop_cells("reg", &[0, crate::vinput::IPA_TOUCH as u32, 0, crate::vinput::SIZE as u32]);
    d.prop_cells("interrupts", &[0, crate::vinput::INTID_TOUCH - 32, 1]); // edge
    d.prop("dma-coherent", &[]);
    d.end();
    // its USB link (vcon.rs): a virtio console with one named port
    d.begin("virtio_mmio@a000800");
    d.prop_str("compatible", "virtio,mmio");
    d.prop_cells("reg", &[0, crate::vcon::IPA as u32, 0, crate::vcon::SIZE as u32]);
    d.prop_cells("interrupts", &[0, crate::vcon::INTID - 32, 1]); // edge
    d.prop("dma-coherent", &[]);
    d.end();
    d.end();
    d.finish(out)
}

// ---------------------------------------------------------------- start
fn current_el() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mrs {}, CurrentEL", out(reg) v) };
    (v >> 2) & 3
}

/// `vm`: load the card's HOM3 Linux into the guest's memory and start it on
/// core 7, attached to the console. Takes a few seconds (the card reads at
/// about 10 MiB/s).
// ---------------------------------------------------------------- the start, off the main loop
// Loading the guest reads ~68 MB from the card (seconds): done on a little
// core so the main loop (the band, touch, keys) keeps answering meanwhile.
static mut LOAD_CARD: Option<crate::sd::Card> = None;
static LOAD_SHELL: AtomicBool = AtomicBool::new(false);
static LOADING: AtomicBool = AtomicBool::new(false);
// set by the loader thread around its start(): that thread runs the guest itself
static BECOME: AtomicBool = AtomicBool::new(false);

/// `vm` / `vm shell` from the main loop: attaches if a guest runs, else starts
/// the load in the background.
/// True while the guest's kernel is being read from the card (before it runs).
pub fn loading() -> bool {
    LOADING.load(Ordering::Acquire)
}

pub fn start_async(c: &crate::sd::Card, shell: bool) {
    if running() {
        attach();
        return;
    }
    if LOADING.swap(true, Ordering::AcqRel) {
        puts("vm: HOM3 Linux is already loading\n");
        return;
    }
    if shell {
        WINDOWED.store(false, Ordering::Release); // `vm shell` is a terminal start
    }
    ASKED_MS.store(crate::time::uptime_ms_raw(), Ordering::Relaxed);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(LOAD_CARD), Some(*c)) };
    LOAD_SHELL.store(shell, Ordering::Release);
    match sched::spawn("vmload", PRIO, vm_loader) {
        Some(slot) => sched::set_affinity(slot, 0b1110), // cores 1-3: core 0's loop stays free
        None => {
            LOADING.store(false, Ordering::Release);
            puts("vm: no kernel thread free to load HOM3 Linux\n");
        }
    }
}

extern "C" fn vm_loader() {
    let card = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(LOAD_CARD)) };
    BECOME.store(true, Ordering::Release);
    let r = match card {
        Some(c) => start(&c, LOAD_SHELL.load(Ordering::Acquire)),
        None => Err("no card"),
    };
    BECOME.store(false, Ordering::Release);
    LOADING.store(false, Ordering::Release);
    match r {
        // this thread is now the guest's: it moves to core 7 and runs it
        Ok(()) if running() && VSLOT[0].load(Ordering::Acquire) == sched::current() => vcpu_entry(),
        Ok(()) => {}
        Err(e) => {
            puts("vm: ");
            puts(e);
            puts("\n");
        }
    }
}

pub fn start(c: &crate::sd::Card, shell: bool) -> Result<(), &'static str> {
    if running() {
        attach();
        return Ok(());
    }
    if current_el() != 2 {
        return Err("a guest needs HOM3OS at EL2");
    }
    if gic::working_timer() == VTIMER_INTID {
        return Err("HOM3OS ticks on the virtual timer on this board: none left for a guest");
    }
    // its CPUs: as many as asked for (`vm cpus N`), as far as their cores run
    let mut n = WANT_CPUS.load(Ordering::Acquire).clamp(1, MAX_VCPU);
    for k in 0..n {
        if cpu::online() & (1 << VCPU_CORE[k]) == 0 {
            n = k;
            break;
        }
    }
    if n == 0 {
        return Err("core 7 is not running");
    }
    NCPUS.store(n, Ordering::Release); // before its device tree is built: the tree names them
    let found = crate::linux::probe(c)?;
    build_cmdline(c, &found, shell)?;
    crate::vblk::reset(c.blocks);
    crate::vinput::reset();
    crate::vcon::reset();
    crate::vblk::start_worker(); // the guest's disk on its own thread, not the main loop
    // the guest's disk: its own partition only (vblk.rs); otherwise no guest
    crate::vblk::confine(c, cmdline())?;
    // the guest's screen starts near-black (FB_UNTOUCHED), written to memory
    // and out of HOM3OS's caches before the guest can draw
    {
        let p = GUEST_FB_PA as *mut u32;
        for i in 0..GUEST_FB_SIZE / 4 {
            unsafe { core::ptr::write_volatile(p.add(i), FB_UNTOUCHED) };
        }
        clean_inval(GUEST_FB_PA, GUEST_FB_SIZE);
    }
    let fs = crate::fat::Fat::open(c, found.boot)?;
    let base = GUEST_PA + KERNEL_OFF;
    // the kernel's header first: where it runs from and how much it needs
    // the HOM3 build of the kernel for the guest when the setup installed one
    // (vmimage: a framebuffer driver, virtio input and disk built in), else
    // the stock Image; the stock initrd and command line either way, so the
    // root is still found by its UUID
    let kimg = found.vmimage.unwrap_or(found.image);
    puts(if found.vmimage.is_some() { "vm: kernel: vmimage (the HOM3 build)\n" } else { "vm: kernel: the stock Image (no vmimage installed: its screen stays blank)\n" });
    fs.read_to(c, kimg.0, kimg.1.min(4096), base, 4096)?;
    let h = unsafe { core::slice::from_raw_parts(base as *const u8, 64) };
    if h[56] != b'A' || h[57] != b'R' || h[58] != b'M' || h[59] != 0x64 {
        return Err("/hom3li/Image is not an arm64 Linux kernel");
    }
    let rd = |o: usize| u64::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3], h[o + 4], h[o + 5], h[o + 6], h[o + 7]]);
    let text_off = rd(8) as usize;
    let image_size = rd(16) as usize;
    if text_off >= 0x20_0000 || KERNEL_OFF + text_off + image_size.max(kimg.1 as usize) > INITRD_OFF {
        return Err("the kernel does not fit below the initrd in the guest's memory");
    }
    if found.initrd.1 as usize > INITRD_CAP {
        return Err("the initrd is larger than 96 MiB");
    }
    puts(if shell { "vm: HOM3 Linux's initrd shell as a guest: " } else { "vm: HOM3 Linux as a guest, its system from the card as a virtio disk: " });
    say_ram();
    puts(", ");
    say_cpus(n);
    puts("; loading kernel ");
    put_u64((kimg.1 / 1024) as u64);
    puts(" KiB, initrd ");
    put_u64((found.initrd.1 / 1024) as u64);
    puts(" KiB ...\n");
    let kbase = base + text_off;
    let kn = fs.read_to(c, kimg.0, kimg.1, kbase, INITRD_OFF - KERNEL_OFF - text_off)?;
    // Does this kernel carry the USB link (its virtio console and the USB/IP
    // client)? HOM3's own build has both, a stock kernel may not. Said once per
    // start, so a card that reads `no USB link` has its reason in the log.
    let img = unsafe { core::slice::from_raw_parts(kbase as *const u8, kn) };
    let usb = image_has(img, b"vhci_hcd") && image_has(img, b"virtio_console");
    USB_KERNEL.store(usb, Ordering::Release);
    if !shell {
        puts(if !usb {
            "vm: this kernel was built without USB in the window: no device can be handed to HOM3 Linux\n"
        } else if !crate::xhci::raw_possible() {
            "vm: this kernel carries the USB link, but this board's USB 3.0 controller is not up: no USB device can be handed to HOM3 Linux here (the keyboard and the mouse reach it through HOM3OS)\n"
        } else {
            "vm: this kernel carries the USB link: devices can be handed to HOM3 Linux once its helper is up (BOOT, or `vm usb`)\n"
        });
    }
    let ibase = GUEST_PA + INITRD_OFF;
    let inn = fs.read_to(c, found.initrd.0, found.initrd.1, ibase, INITRD_CAP)?;
    let initrd = (GUEST_IPA + INITRD_OFF as u64, GUEST_IPA + (INITRD_OFF + inn) as u64);
    let dt = unsafe { core::slice::from_raw_parts_mut((GUEST_PA + DTB_OFF) as *mut u8, DTB_CAP) };
    let dn = build_dtb(dt, initrd);
    clean(kbase, kn);
    clean(ibase, inn);
    clean(GUEST_PA + DTB_OFF, dn);
    unsafe { core::arch::asm!("ic ialluis", "dsb ish", "isb") };
    s2_build();
    vgic_reset();
    VENTRY[0].store(GUEST_IPA + (KERNEL_OFF + text_off) as u64, Ordering::Release);
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(UART), UART0);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(DTB_IPA), GUEST_IPA + DTB_OFF as u64);
    }
    rx_flush();
    TXT.store(TXH.load(Ordering::Acquire), Ordering::Release);
    EXITS.store(0, Ordering::Relaxed);
    MMIO.store(0, Ordering::Relaxed);
    UNMAPPED_SAID.store(false, Ordering::Relaxed);
    STOP.store(false, Ordering::Release);
    STOP_SAID.store(false, Ordering::Release);
    SAFE.store(0, Ordering::Release);
    READY.store(false, Ordering::Release); // its window shows HOM3's mark until it draws its login
    READY_NEXT_MS.store(0, Ordering::Relaxed);
    STARTED_MS.store(crate::time::uptime_ms_raw(), Ordering::Relaxed);
    puts("vm: loaded; the guest's first CPU starts on core 7\n");
    // started from the loader (start_async): the loader's own thread becomes the
    // guest's, so the two never need two slots (with the app's threads up the
    // table can be full). Otherwise a new one.
    let as_loader = BECOME.load(Ordering::Acquire);
    let slot = if as_loader {
        sched::current()
    } else {
        sched::spawn("vcpu", PRIO, vcpu_entry).ok_or("no kernel thread free for the guest")?
    };
    sched::set_affinity(slot, 1 << VCPU_CORE[0]);
    // the guest is marked running before core 7 is woken for it: from its
    // first instruction every trap on core 7 is the guest's (guest_here)
    VSLOT[0].store(slot, Ordering::Release);
    VSTATE[0].store(V_PENDING, Ordering::Release);
    ALIVE.store(1, Ordering::Release);
    // a window start: the mark is up and this prompt stays HOM3OS's; a
    // terminal start: its console here and in TERM
    let windowed = WINDOWED.load(Ordering::Acquire);
    ATTACHED.store(!windowed, Ordering::Release);
    // the disk's thread again: the one made before the load ends itself when
    // no guest runs for two seconds, and the load takes longer than that (the
    // main loop then served the guest's disk and stalled behind the card)
    crate::vblk::start_worker();
    crate::vusb::start_worker(); // its USB link's thread (it ends itself when no guest runs)
    RUNNING.store(true, Ordering::Release);
    sched::hold_core(VCPU_CORE[0], slot); // core 7 is the guest's alone until its CPU leaves; this wakes it
    if windowed {
        puts("vm: started behind HOM3's mark; this prompt stays HOM3OS's (`vm` attaches its console)\n");
        show_window();
    } else {
        puts("vm: started, attached: its console is here now; Ctrl-] returns to HOM3OS, `vm` comes back, `vm stop` ends it\n");
        crate::screen::show_console_for_guest();
        crate::ui::WANT_TAB.store(3, Ordering::Release);
    }
    Ok(())
}
