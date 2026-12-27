//! HOM3OS: from the boot loader to the HOM3 app, with no Linux underneath.
//!
//! The way in: U-Boot reads extlinux.conf and starts this file with booti (it
//! carries an arm64 Image header, so U-Boot treats it like a Linux kernel and
//! passes the device tree in x0) -> _start -> kmain:
//!   1. exception vectors first: a fault reports over the serial line instead
//!      of hanging
//!   2. the console's UART from the device tree (/chosen stdout-path, /aliases)
//!   3. the start's command line from /chosen (extlinux.conf's `append`)
//!   4. MMU and caches on, the framebuffers Normal non-cacheable
//!   5. the display: a framebuffer a boot loader left, else HOM3OS's own way on
//!      the RK3588 (VOP2 -> DSI -> DC-PHY -> panel; HDMI in its own stages),
//!      each stage saying PASS, WARN or FAIL with what its registers read
//!   6. card, vault, threads and cores, USB, the program image and the app;
//!      then the loop that serves the serial prompt, touch and the screens
//!
//! Boot options (words on the command line):
//!   hom3os.display=off   no display (the serial prompt only)
//!   hom3os.mmu=off       MMU and caches stay off
//! Others stand with the code that asks for them (`has_opt`).

#![no_std]
#![no_main]

mod audio;
mod bcache;
mod board;
mod bootsel;
mod calc;
mod desk;
mod display;
mod draw;
mod dsi;
mod emmc;
mod exc;
mod fan;
mod fat;
mod fatw;
mod fdt;
mod fdt_edit;
mod font;
mod gic;
mod glass;
mod h3fs;
mod hdmi;
mod ehci;
mod mesh;
mod serial;
mod hdmiout;
mod hv;
mod vblk;
mod vinput;
mod vcon;
mod vusb;
mod warm;
mod syms;
mod pointer;
mod hdptx;
mod i2c;
mod install;
mod laststart;
mod linux;
mod stages;
mod mmio;
mod mmu;
mod net;
mod overlay;
mod panel;
mod proc;
mod random;
mod ramfs;
mod repl;
mod rtc;
mod cpu;
mod cpufreq;
mod rkspi;
mod media;
mod memmap;
mod isolation;
mod rga;
mod usb;
mod virt;
mod virtio;
mod xhci;
mod screen;
mod smp;
mod rk3588;
mod sched;
mod stars;
mod words;
mod sd;
mod thermal;
mod sha256;
mod store;
mod syscall;
mod time;
mod touch;
mod typing;
mod ui;
mod vault;
mod vop2;
mod wallpaper;
mod update;

use core::panic::PanicInfo;
use draw::Canvas;

// ---- fallback board config (used only if the DTB lacks the info) -----------
const UART_FALLBACK: usize = if board::VM { virt::UART } else { 0xFEB5_0000 }; // RK3588 UART2 debug console
const UART_LSR: usize = 0x14;             // ns16550 with reg-shift 2
const LSR_THRE: u32 = 1 << 5;
const LSR_DR: u32 = 1 << 0;
/// The console's bytes the main loop takes in one pass.
const CONSOLE_PASS: u32 = 4096;
// PL011 (a virtual machine's): DR@0x00, FR@0x18, FR.TXFF = bit 5, FR.RXFE = bit 4
const PL011_FR: usize = 0x18;
const PL011_TXFF: u32 = 1 << 5;
const PL011_RXFE: u32 = 1 << 4;
// -----------------------------------------------------------------------------

static mut UART_BASE: usize = UART_FALLBACK;
static mut UART_PL011: bool = board::VM;

// Framebuffer carve-out from the linker script: 2 MB aligned, right after the
// image (inside __image_size, so booti keeps U-Boot's hands off it).
extern "C" {
    static __fb_start: u8;
    static __fb_end: u8;
    static __fb2_start: u8;
    static __fb2_end: u8;
    static __dma_start: u8;
    static __dma_end: u8;
    static __hdmi_start: u8;
    static __hdmi_end: u8;
}

// arm64 Linux "Image" header (64 bytes) + self-relocation + bss + stack.
//   flags = 0xA: little-endian, 4K page size, physical placement anywhere.
//   booti relocates the image to ALIGN_UP(load_addr, 2M) + text_offset; if
//   that differs from our link address we copy ourselves there and continue.
core::arch::global_asm!(
    r#"
    .section .text.boot
    .globl _start
_start:
    .if {vm}
    b       _vm_entry               // a virtual machine: what comes first is in virt.rs
    .else
    b       _entry
    .endif
    .long   0
    .quad   0
    .quad   __image_size
    .quad   0xa
    .quad   0
    .quad   0
    .quad   0
    .ascii  "ARM\x64"
    .long   0

    .globl _entry
_entry:
    mov     x19, x0                 // DTB pointer from the bootloader
    adr     x1, _start              // where we actually are
    ldr     x2, =_start             // where we were linked
    cmp     x1, x2
    b.eq    _reloc_done
    ldr     x3, =__bss_start
    sub     x3, x3, x2              // bytes of file content to move
    cmp     x2, x1
    b.lo    _copy_fwd
    add     x1, x1, x3              // dst above src: copy backwards
    add     x2, x2, x3
_copy_bwd:
    cbz     x3, _flush
    ldr     x4, [x1, #-8]!
    str     x4, [x2, #-8]!
    sub     x3, x3, #8
    b       _copy_bwd
_copy_fwd:
    cbz     x3, _flush
    ldr     x4, [x1], #8
    str     x4, [x2], #8
    sub     x3, x3, #8
    b       _copy_fwd
_flush:
    dsb     sy
    ic      iallu
    dsb     sy
    isb
    ldr     x4, =_reloc_done
    br      x4
_reloc_done:
    ldr     x30, =__stack_top
    mov     sp, x30
    ldr     x0, =__bss_start
    ldr     x1, =__bss_end
_bss_loop:
    cmp     x0, x1
    b.hs    _bss_done
    str     xzr, [x0], #8
    b       _bss_loop
_bss_done:
    mov     x0, x19
    bl      kmain
_park:
    wfe
    b       _park
    .ltorg
"#,
    vm = const board::VM as u32
);

#[inline(always)]
fn mmio_r(a: usize) -> u32 { mmio::rd(a) }
#[inline(always)]
fn mmio_w(a: usize, v: u32) { mmio::raw_wr(a, v) }

// Boot detail: bring-up probing (the PMIC's bus search, pin reports) stays off
// the console unless the boot line asks for it (hom3os.verbose). Per core, so
// nothing another core prints meanwhile is lost.
static VERBOSE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static QUIET: [core::sync::atomic::AtomicBool; 8] = [
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
    core::sync::atomic::AtomicBool::new(false),
];

/// This core's detail on (false) or off (true) for the console.
pub(crate) fn quiet(on: bool) {
    QUIET[cpu::id() & 7].store(on, core::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn verbose() -> bool {
    VERBOSE.load(core::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn putb(b: u8) {
    if !verbose() && QUIET[cpu::id() & 7].load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    ui::log_byte(b);
    let base = unsafe { UART_BASE };
    if unsafe { UART_PL011 } {
        while mmio_r(base + PL011_FR) & PL011_TXFF != 0 {}
        mmio_w(base, b as u32);
    } else {
        while mmio_r(base + UART_LSR) & LSR_THRE == 0 {}
        mmio_w(base, b as u32);
    }
}

// ---------------------------------------------------------------- the main loop's heartbeat
// The band, touch, USB and the console all live in the main loop (core 0,
// thread 0): if it stops coming round, nothing reaches HOM3OS. It stamps each
// pass; core 0's interrupt entry checks the stamp and, past 5 s, says once
// where the loop is (the interrupted address, named). The kernel lock's own
// report (cpu.rs) covers a loop that waits for the lock.
pub(crate) static MAIN_BEAT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Set while the main loop does something long on purpose (the handoff to
/// Linux, which leaves HOM3OS): the heartbeat check stays quiet.
pub(crate) static MAIN_AWAY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static MAIN_SAID: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// exc.rs, on core 0's interrupts, with the interrupted frame.
pub(crate) fn watch_main(frame: *const exc::Frame) {
    use core::sync::atomic::Ordering;
    if sched::current() != 0 || !sched::enabled() || MAIN_AWAY.load(Ordering::Relaxed) {
        return; // not the main loop that was interrupted, or away on purpose
    }
    let beat = MAIN_BEAT.load(Ordering::Relaxed);
    if beat == 0 {
        return;
    }
    let stale = time::uptime_ms_raw().saturating_sub(beat);
    if stale < 5_000 {
        MAIN_SAID.store(false, Ordering::Relaxed);
        return;
    }
    if MAIN_SAID.swap(true, Ordering::Relaxed) {
        return; // said once for this stall
    }
    let elr = unsafe { (*frame).elr };
    puts("\n!! HOM3OS's main loop has not come round for ");
    put_u64(stale / 1000);
    puts(" s (the band, touch and keys wait for it); it is at ");
    put_hex(elr);
    syms::put(elr);
    puts("\n");
}

/// Bytes straight to the UART without the kernel lock (puts takes it): the
/// kernel lock's own waiter reports through this (cpu.rs). No TERM log.
pub(crate) fn uart_raw_write(bytes: &[u8]) {
    let base = unsafe { UART_BASE };
    for &b in bytes {
        if b == b'\n' {
            uart_raw_byte(base, b'\r');
        }
        uart_raw_byte(base, b);
    }
}

fn uart_raw_byte(base: usize, b: u8) {
    if unsafe { UART_PL011 } {
        while mmio_r(base + PL011_FR) & PL011_TXFF != 0 {}
        mmio_w(base, b as u32);
    } else {
        while mmio_r(base + UART_LSR) & LSR_THRE == 0 {}
        mmio_w(base, b as u32);
    }
}

/// The system band: touches that start in the panel's top SYSTEM_BAND px are
/// HOM3OS's, never a program's (docs/OS-ABI.md); dragged SYSTEM_SWIPE px down
/// they bring HOM3OS back while the program keeps its screen.
const SYSTEM_BAND: u32 = screen::BAND_H as u32;
const SYSTEM_SWIPE: u32 = screen::BAND_SWIPE;

pub(crate) fn puts(s: &str) {
    let emit = || {
        for b in s.bytes() {
            if b == b'\n' { putb(b'\r'); }
            putb(b);
        }
    };
    // with several cores, one line at a time (the console and the TERM log)
    if cpu::smp() { gic::critical(emit) } else { emit() }
}

/// Bytes as they are (a name from a stick, already UTF-8).
pub(crate) fn put_bytes(b: &[u8]) {
    let emit = || {
        for x in b.iter() {
            putb(*x);
        }
    };
    if cpu::smp() { gic::critical(emit) } else { emit() }
}

pub(crate) fn put_hex(v: u64) {
    puts("0x");
    for i in (0..16).rev() {
        let n = ((v >> (i * 4)) & 0xf) as u8;
        putb(if n < 10 { b'0' + n } else { b'a' + n - 10 });
    }
}

pub(crate) fn put_dec(mut v: u32) {
    if v == 0 { putb(b'0'); return; }
    let mut buf = [0u8; 10];
    let mut i = 0;
    while v > 0 { buf[i] = b'0' + (v % 10) as u8; v /= 10; i += 1; }
    while i > 0 { i -= 1; putb(buf[i]); }
}

// ---- the console's receive side (to "end console receive")
// Console receive ring, filled by the UART interrupt: a paste of a long line
// does not overflow the 64-byte hardware FIFO while the UI paints.
//
// Nothing on the serial pins is the ordinary case, and nothing there may hold
// HOM3OS up. The chip's UARTs are DesignWare's. Beside a 16550's causes they
// have one of their own, "busy detect": the line's settings were written
// while a byte was coming in. No enable bit masks it, and only a read of
// their status register takes it back. A boot loader that sets the line up
// while its receive pin is still open leaves it behind. They can also ask
// with "character timeout" while their buffer is empty, which only a read of
// the buffer takes back. An interrupt that stays asked for is taken again the
// moment its handler returns, and the core does nothing else from then on. So
// every cause is answered here the way the chip takes it back; and one that
// still will not go is switched off, and the line read by asking.
const RX_RING: usize = 16384;
static mut RX_BUF: [u8; RX_RING] = [0; RX_RING];
static mut RX_HEAD: usize = 0; // written by the interrupt
static mut RX_TAIL: usize = 0; // read by the main loop
static mut RX_IRQ_ON: bool = false;
static mut RX_OVERRUNS: u32 = 0;
static mut RX_INTID: u32 = 0;
/// Interrupts in a row that brought no byte, or more than a line can bring,
/// and when the first of them came.
static mut RX_EMPTY: u32 = 0;
static mut RX_EMPTY_FROM: u64 = 0;
/// 0: the interrupt is as it was set up. 1: it was switched off for asking
/// without end, and nobody has been told. 2: told.
static mut RX_STORM: u8 = 0;
/// What was waiting when HOM3OS took the line over (`fs stat` says it).
/// 0: not looked yet. 1: nothing. 2: a "busy detect".
static mut RX_LEFT: u8 = 0;
/// This many of those, within this many milliseconds, are asking without end.
const RX_EMPTY_MAX: u32 = 64;
const RX_EMPTY_MS: u64 = 100;
/// The most bytes one interrupt takes. The chip's buffer holds 64, and a line
/// fills it far slower than it is read here: whoever gets this many has a
/// buffer that never says it is empty.
const RX_TAKE: u32 = 256;

const UART_IER: usize = 0x04;
const UART_IIR: usize = 0x08; // read: the cause asked with; written: the buffer's settings
const UART_MSR: usize = 0x18;
const UART_USR: usize = 0x7C; // DesignWare's own status: a read takes "busy detect" back
const IIR_CAUSE: u32 = 0xF;
const IIR_MODEM: u32 = 0x0;
const IIR_BUSY: u32 = 0x7;
const IIR_TIMEOUT: u32 = 0xC;
/// Parity, framing, break: what an open or noisy pin delivers. A byte with one
/// of them is nobody's typing.
const LSR_BAD: u32 = (1 << 2) | (1 << 3) | (1 << 4);

/// A received byte into the ring; dropped and counted when the ring is full.
fn rx_put(b: u8) {
    unsafe {
        let head = core::ptr::read_volatile(core::ptr::addr_of!(RX_HEAD));
        let tail = core::ptr::read_volatile(core::ptr::addr_of!(RX_TAIL));
        if (head + 1) % RX_RING == tail {
            let p = core::ptr::addr_of_mut!(RX_OVERRUNS);
            core::ptr::write_volatile(p, core::ptr::read_volatile(p) + 1);
            return;
        }
        core::ptr::write_volatile((core::ptr::addr_of_mut!(RX_BUF) as *mut u8).add(head), b);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_HEAD), (head + 1) % RX_RING);
    }
}

/// The next byte the UART holds: None when it holds none, Some(None) for one
/// it marks as damaged (taken off it and dropped), Some(Some(b)) for a good one.
fn uart_take(base: usize) -> Option<Option<u8>> {
    let lsr = mmio_r(base + UART_LSR);
    if lsr & LSR_DR == 0 {
        return None;
    }
    let b = (mmio_r(base) & 0xff) as u8;
    Some(if lsr & LSR_BAD == 0 { Some(b) } else { None })
}

/// Interrupt handler: the hardware FIFO into the ring, and whatever the chip
/// asked with taken back.
pub(crate) fn uart_rx_irq() {
    let base = unsafe { UART_BASE };
    if unsafe { UART_PL011 } {
        while mmio_r(base + PL011_FR) & PL011_RXFE == 0 {
            rx_put((mmio_r(base) & 0xff) as u8);
        }
        return;
    }
    // the cause first: the reads below take some of them back
    let cause = mmio_r(base + UART_IIR) & IIR_CAUSE;
    let mut taken = 0u32;
    while taken < RX_TAKE {
        match uart_take(base) {
            Some(Some(b)) => rx_put(b),
            Some(None) => {}
            None => break,
        }
        taken += 1;
    }
    match cause {
        IIR_BUSY => {
            let _ = mmio_r(base + UART_USR);
        }
        IIR_MODEM => {
            let _ = mmio_r(base + UART_MSR);
        }
        // asked with an empty buffer: a read of the buffer is what takes it back
        IIR_TIMEOUT if taken == 0 => {
            let _ = mmio_r(base);
        }
        _ => {}
    }
    if taken != 0 && taken < RX_TAKE {
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_EMPTY), 0) };
        return;
    }
    // nothing came with it, or no end of it. Once, that is a cause taken back
    // above; over and over, it is one nothing here takes back
    let now = time::uptime_ms_raw();
    unsafe {
        let n = core::ptr::read_volatile(core::ptr::addr_of!(RX_EMPTY));
        if n == 0 || now.saturating_sub(core::ptr::read_volatile(core::ptr::addr_of!(RX_EMPTY_FROM))) > RX_EMPTY_MS {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_EMPTY), 1);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_EMPTY_FROM), now);
            return;
        }
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_EMPTY), n + 1);
        if n + 1 < RX_EMPTY_MAX {
            return;
        }
        // off, at the UART and at the interrupt controller: getb asks from here on
        mmio_w(base + UART_IER, 0);
        gic::disable_spi(core::ptr::read_volatile(core::ptr::addr_of!(RX_INTID)));
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_IRQ_ON), false);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_STORM), 1);
    }
}

/// True once, after the console's interrupt was switched off for asking
/// without end: the main loop says so.
fn rx_storm_news() -> bool {
    unsafe {
        if core::ptr::read_volatile(core::ptr::addr_of!(RX_STORM)) != 1 {
            return false;
        }
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_STORM), 2);
    }
    true
}

/// The console's interrupt was switched off, and its line is read by asking.
pub(crate) fn rx_stormed() -> bool {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(RX_STORM)) != 0 }
}

/// One byte of console input from somewhere other than the UART (a USB
/// keyboard): into the same ring, so the prompt treats it as typed.
pub(crate) fn console_push(b: u8) {
    unsafe {
        let head = core::ptr::read_volatile(core::ptr::addr_of!(RX_HEAD));
        let tail = core::ptr::read_volatile(core::ptr::addr_of!(RX_TAIL));
        if (head + 1) % RX_RING == tail {
            return;
        }
        core::ptr::write_volatile((core::ptr::addr_of_mut!(RX_BUF) as *mut u8).add(head), b);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_HEAD), (head + 1) % RX_RING);
    }
}

/// Turn the UART receive interrupt on (ns16550: FIFO enabled, RX trigger at
/// 1/4, ERBFI). Call once interrupts are known to work.
pub(crate) fn uart_rx_irq_enable(intid: u32) {
    let base = unsafe { UART_BASE };
    if unsafe { UART_PL011 } {
        return; // not used on this board; polled path stays
    }
    mmio_w(base + UART_IIR, 0x01 | 0x40); // FCR: FIFO on, RX trigger 1/4 full
    // what the line's use before HOM3OS left asked for is taken back before
    // the interrupt is let through: a "busy detect" stays until this read
    let left = if mmio_r(base + UART_IIR) & IIR_CAUSE == IIR_BUSY { 2 } else { 1 };
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_LEFT), left) };
    let _ = mmio_r(base + UART_USR);
    let _ = mmio_r(base + UART_MSR);
    mmio_w(base + UART_IER, 0x01); // IER: received data available
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_INTID), intid);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_IRQ_ON), true);
    }
    gic::enable_spi(intid);
}

/// What the loader left on the line, in words; "" when nobody has looked.
pub(crate) fn rx_left() -> &'static str {
    match unsafe { core::ptr::read_volatile(core::ptr::addr_of!(RX_LEFT)) } {
        0 => "",
        1 => "; the loader left nothing on it",
        _ => "; the loader left a busy detect on it, taken back at the start",
    }
}

pub(crate) fn rx_overruns() -> u32 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(RX_OVERRUNS)) }
}

fn getb() -> Option<u8> {
    // bytes queued by the interrupt first
    unsafe {
        let head = core::ptr::read_volatile(core::ptr::addr_of!(RX_HEAD));
        let tail = core::ptr::read_volatile(core::ptr::addr_of!(RX_TAIL));
        if head != tail {
            let b = core::ptr::read_volatile((core::ptr::addr_of!(RX_BUF) as *const u8).add(tail));
            core::ptr::write_volatile(core::ptr::addr_of_mut!(RX_TAIL), (tail + 1) % RX_RING);
            return Some(b);
        }
        if core::ptr::read_volatile(core::ptr::addr_of!(RX_IRQ_ON)) {
            return None;
        }
    }
    let base = unsafe { UART_BASE };
    if unsafe { UART_PL011 } {
        if mmio_r(base + PL011_FR) & PL011_RXFE == 0 {
            return Some((mmio_r(base) & 0xff) as u8);
        }
    } else if let Some(Some(b)) = uart_take(base) {
        return Some(b);
    }
    None
}
// ---- end console receive

/// PSCI SYSTEM_RESET (0x84000009). Conduit from the DTB /psci "method":
/// TF-A on RK3588 = smc, QEMU virt at EL1 = hvc. Default smc.
fn psci_reboot(use_hvc: bool) -> ! {
    unsafe {
        if use_hvc {
            core::arch::asm!("mov x0, {:x}", "hvc #0", in(reg) 0x8400_0009u64, options(noreturn));
        } else {
            core::arch::asm!("mov x0, {:x}", "smc #0", in(reg) 0x8400_0009u64, options(noreturn));
        }
    }
}

// ---- app supervisor: an app that exits on its own (crash, error) is started
// again after a pause; `kill`, `start` or `run` mean the user chose otherwise.
static mut APP_WANTED: bool = false;
static mut APP_STARTED_MS: u64 = 0;
static mut APP_RESTARTS: u32 = 0;
static mut APP_RESTART_AT: u64 = 0;
static mut APP_WAS_RUNNING: bool = false;
const APP_BACKOFF_S: [u64; 5] = [3, 10, 30, 60, 120];

fn app_started(now_ms: u64) {
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_WANTED), true);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_STARTED_MS), now_ms);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_WAS_RUNNING), true);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_RESTART_AT), 0);
    }
}

pub(crate) fn app_unwanted() {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_WANTED), false) };
}

/// The main loop calls this: notice the app ending, schedule and do restarts.
fn app_supervise(card: Option<&sd::Card>, now_ms: u64) {
    let (wanted, was, at, restarts, started) = unsafe {
        (
            core::ptr::read_volatile(core::ptr::addr_of!(APP_WANTED)),
            core::ptr::read_volatile(core::ptr::addr_of!(APP_WAS_RUNNING)),
            core::ptr::read_volatile(core::ptr::addr_of!(APP_RESTART_AT)),
            core::ptr::read_volatile(core::ptr::addr_of!(APP_RESTARTS)),
            core::ptr::read_volatile(core::ptr::addr_of!(APP_STARTED_MS)),
        )
    };
    if !wanted {
        return;
    }
    if proc::busy() {
        // loading or running: a restart still pending is moot
        if at != 0 {
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_RESTART_AT), 0) };
        }
        return;
    }
    if was {
        // it just ended on its own
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_WAS_RUNNING), false) };
        let ran_s = now_ms.saturating_sub(started) / 1000;
        let r = if ran_s >= 600 { 0 } else { restarts }; // a long run resets the count
        if r as usize >= APP_BACKOFF_S.len() {
            puts("[supervisor] the app keeps exiting; not restarting it again (`app` starts it)\n> ");
            app_unwanted();
            return;
        }
        let d = APP_BACKOFF_S[r as usize];
        let code = proc::last_exit();
        if code == proc::EXIT_NOT_STARTED {
            puts("[supervisor] the app could not start; restarting in ");
        } else {
            puts("[supervisor] app exited (code ");
            put_i64(code);
            puts(") after ");
            put_u64(ran_s);
            puts(" s; restarting in ");
        }
        put_u64(d);
        puts(" s (");
        put_dec(r + 1);
        puts(" of 5)\n> ");
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_RESTARTS), r + 1);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_RESTART_AT), now_ms + d * 1000);
        }
        return;
    }
    if at != 0 && now_ms >= at {
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_RESTART_AT), 0) };
        if let Some(c) = card {
            if let Some((line, n)) = app_command(c) {
                let cmd = core::str::from_utf8(&line[..n]).unwrap_or("");
                match proc::start_background(cmd) {
                    Ok(_) => {
                        puts("[supervisor] app restarted\n> ");
                        unsafe {
                            core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_STARTED_MS), now_ms);
                            core::ptr::write_volatile(core::ptr::addr_of_mut!(APP_WAS_RUNNING), true);
                        }
                    }
                    Err(e) => {
                        puts("[supervisor] restart failed: ");
                        puts(e);
                        puts("\n> ");
                        app_unwanted();
                    }
                }
            }
        }
    }
}

fn put_i64(v: i64) {
    if v < 0 {
        puts("-");
        put_u64(v.unsigned_abs());
    } else {
        put_u64(v as u64);
    }
}

/// PSCI SYSTEM_OFF (0x84000008). If the firmware returns, the caller halts.
fn psci_off(use_hvc: bool) {
    // SMCCC: the firmware may change x0-x17; declare them clobbered.
    unsafe {
        if use_hvc {
            core::arch::asm!("hvc #0", inout("x0") 0x8400_0008u64 => _, clobber_abi("C"));
        } else {
            core::arch::asm!("smc #0", inout("x0") 0x8400_0008u64 => _, clobber_abi("C"));
        }
    }
}

/// Restart or power off :
/// save the overlay first, say so on the screen, then reset or power off.
/// `boot`: which system starts next; `boot hom3os` makes HOM3OS the next start
/// again (repairs a card whose menu still says hom3li). `boot linux` is off:
/// U-Boot keeps no state of its own, so a Linux default that fails to start
/// would leave the board unable to reach HOM3OS.
fn boot_cmd(k: u8, card: Option<&sd::Card>) {
    let c = match card {
        Some(c) => c,
        None => {
            puts("boot: no card\n");
            return;
        }
    };
    match k {
        1 => puts("boot linux: off. A Linux default that fails to start would leave the board unable to reach HOM3OS\n"),
        2 => match bootsel::set_next(c, false) {
            Ok(()) => puts("next start: HOM3OS\n"),
            Err(e) => {
                puts("boot: ");
                puts(e);
                puts("\n");
            }
        },
        _ => match bootsel::next_is_linux(c) {
            Ok(true) => puts("next start: HOM3 Linux\n"),
            Ok(false) => puts("next start: HOM3OS\n"),
            Err(e) => {
                puts("boot: ");
                puts(e);
                puts("\n");
            }
        },
    }
}

fn power_down(cv: Option<&Canvas>, uis: &ui::Ui, card: Option<&sd::Card>, vault_lba: u64, hvc: bool, restart: bool) -> ! {
    // long on purpose from here on (a guest's stop, the save) and never back
    // to the loop: its heartbeat check stays quiet
    MAIN_AWAY.store(true, core::sync::atomic::Ordering::Relaxed);
    if let Some(c) = cv {
        ui::final_screen(c, uis, "Saving...", "do not unplug");
    }
    // HOM3 Linux inside HOM3OS ends first, its disk left clean (its own sync,
    // read-only, power off; ended at once if it takes more than a few seconds)
    if hv::running() {
        puts("power: HOM3 Linux inside HOM3OS ends first\n");
        let _ = hv::stop_and_wait(8_000);
    }
    match card {
        Some(_) if overlay::dropped() => puts("save: skipped (snapshot dropped; the next boot starts fresh)\n"),
        // a running autosave finishes first, then what is still unsaved
        Some(c) if vault_lba != 0 => match overlay::final_save(c, vault_lba, 30_000) {
            Ok(Some((n, b))) => { puts("saved: "); put_dec(n as u32); puts(" nodes, "); put_u64((b / 1024) as u64); puts(" KiB\n"); }
            Ok(None) => puts("saved: already up to date\n"),
            Err(e) => { puts("save: "); puts(e); puts("\n"); }
        },
        _ => puts("save: no card (nothing kept)\n"),
    }
    // the eMMC's bring-up ended if it still runs (it ends at its next
    // command), and the card clock off (emmc.rs; nothing on a board without one)
    emmc::stop();
    let te = time::uptime_ms_raw();
    while emmc::alive() && time::uptime_ms_raw().saturating_sub(te) < 2000 {
        sched::sleep_ms(5);
    }
    emmc::quiesce();
    if restart {
        if let Some(c) = cv {
            ui::final_screen(c, uis, "Restarting", "");
        }
        puts("rebooting...\n");
        psci_reboot(hvc);
    }
    if let Some(c) = cv {
        ui::final_screen(c, uis, "HOM3OS is off", "safe to unplug");
    }
    puts("HOM3OS is off: safe to unplug\n");
    time::delay_ms(1500);
    if cv.is_some() {
        // the panel's backlight off (a board with no panel wired has none)
        if let Some(pw) = board::panel() {
            let _ = rk3588::pwm_on(pw.pwm, 24_000_000, pw.pwm_period_ns, 0, 255);
        }
    }
    psci_off(hvc);
    // the firmware kept the board on: stay halted, interrupts masked
    unsafe { core::arch::asm!("msr daifset, #0xf") };
    loop {
        unsafe { core::arch::asm!("wfi") };
    }
}

/// BOOT > HOM3OS and the stick, or `update` / `update check` / `backup`
/// (update.rs): `what` 0 check, 1 update, 2 backup. Long on purpose (the
/// main loop's heartbeat check stays quiet); each step is said on the
/// screen as it starts.
fn stick_run(cv: Option<&Canvas>, uis: &ui::Ui, card: Option<&sd::Card>, vault_lba: u64, what: u8) {
    MAIN_AWAY.store(true, core::sync::atomic::Ordering::Relaxed);
    let head = match what {
        0 => "Checking the stick",
        1 => "Updating HOM3OS",
        _ => "Backing up your files",
    };
    let mut show = |step: &str| {
        if let Some(c) = cv {
            screen::cursor_lift();
            ui::final_screen(c, uis, head, step);
            screen::cursor_redraw();
        }
    };
    match what {
        0 | 1 => {
            update::update(card, what == 0, &mut show);
        }
        _ => {
            update::backup(card, vault_lba, &mut show);
        }
    }
    MAIN_AWAY.store(false, core::sync::atomic::Ordering::Relaxed);
}

/// `emmc check`, `emmc copy`, `emmc install`, `emmc loader`, `emmc restore`
/// (install.rs).
/// Long on purpose, minutes of it (the main loop's heartbeat check stays
/// quiet); each step is on the screen as it goes, and once a second the heat
/// is looked after as the main loop does (the fan; a board too hot ends the
/// run at its next step, and the loop then powers off as ever).
fn emmc_run(cv: Option<&Canvas>, uis: &ui::Ui, card: Option<&sd::Card>, vault_lba: u64, what: u8) {
    MAIN_AWAY.store(true, core::sync::atomic::Ordering::Relaxed);
    let head = match what {
        install::CHECK => "Looking at the module's eMMC",
        install::COPY => "Copying the module's eMMC to the stick",
        install::RESTORE => "Putting the module's eMMC back",
        install::LOADER => "HOM3's boot loader on the module",
        _ => "Putting HOM3 on the module's eMMC",
    };
    let mut next = 0u64;
    let mut cool = true;
    let mut show = |step: &str| -> bool {
        let now = time::uptime_ms_raw();
        if now >= next {
            next = now + 1000;
            if let thermal::Tick::Overheat(_) = thermal::tick() {
                cool = false;
            }
            cpufreq::tick(thermal::hottest_mc());
            if let Some(c) = cv {
                screen::cursor_lift();
                ui::final_screen(c, uis, head, step);
                screen::cursor_redraw();
            }
        }
        cool
    };
    install::run(card, vault_lba, what, &mut show);
    MAIN_AWAY.store(false, core::sync::atomic::Ordering::Relaxed);
}

/// 5e, the first full screen: the lock screen (a PIN on the card) or HOM3.
/// Its time in ms from HOM3OS's start.
fn draw_glass(cv: &Canvas, uis: &mut ui::Ui, el_n: u64, threads_on: bool, touch_ok: bool, card_blocks: u64, clock: &time::Clock, t_boot: u64, tab: usize) -> u64 {
    let info = ui::Info {
        uptime_s: clock.uptime_ms() / 1000,
        el: el_n,
        mmu_on: mmu::is_on(el_n),
        threads_on,
        ticks: if threads_on { sched::ticks() } else { 0 },
        panel: (cv.w, cv.h),
        hdmi: None,
        touch_ok,
        audio_ok: false,
        last_tap: None,
        card_blocks,
    };
    ui::render(cv, uis, &info, "starting");
    let t = time::us_since(t_boot) / 1000;
    puts("\n== glass at ");
    put_u64(t);
    puts(" ms (");
    puts(if tab == 2 { "lock screen" } else { "HOM3" });
    puts(")\n");
    t
}

/// Start the dual card's HOM3 Linux from here (SYS > Start HOM3 Linux, or `linux`).
/// linux::start only returns on failure, after the app was ended and the other
/// cores turned off: then HOM3OS restarts.
fn start_linux(cv: Option<&Canvas>, uis: &ui::Ui, card: Option<&sd::Card>, found: Option<&linux::Found>, vault_lba: u64, hvc: bool, mem: &[(u64, u64)]) {
    match (card, found) {
        (Some(c), Some(f)) => {
            let why = linux::start(cv, uis, c, f, vault_lba, mem);
            puts("linux: ");
            puts(why);
            puts(": restarting HOM3OS\n");
            // never back to the loop from here (the restart follows): its
            // heartbeat check stays quiet through the notice below
            MAIN_AWAY.store(true, core::sync::atomic::Ordering::Relaxed);
            // the reason onto the card for the start after this one (BOOT
            // shows it, HOM3 Linux's next start is told it: laststart.rs),
            // and onto the panel before the restart takes it away
            if laststart::refused(c, vault_lba, why) {
                puts("linux: that reason is kept on the card: BOOT shows it after the restart\n");
            }
            if let Some(cvs) = cv {
                ui::notice_screen(cvs, uis, "HOM3 Linux was not started", why, "HOM3OS restarts; BOOT will show this again");
                // long enough to read; not where no screen shows it (a board
                // with the monitor alone: its output went off for the handoff)
                if board::panel().is_some() {
                    time::delay_ms(8000);
                }
            }
            power_down(cv, uis, card, vault_lba, hvc, true);
        }
        _ => puts("linux: no HOM3 Linux on this card (the dual image puts it at /hom3li on the boot partition)\n"),
    }
}

/// Framebuffer self-test: write markers, read back, report. Catches bad
/// address and format truncation; a stride error shows as a garbled UI.
fn fb_selftest(addr: usize, w: usize, h: usize, stride: usize) -> bool {
    let fb = addr as *mut u32;
    let probes = [
        (0usize, 0usize, 0x00DE_AD01u32),
        (w - 1, h - 1, 0x00DE_AD02),
        (w / 2, h / 2, 0x00DE_AD03),
    ];
    let mut ok = true;
    for &(x, y, marker) in &probes {
        let off = y * stride + x;
        unsafe { core::ptr::write_volatile(fb.add(off), marker) };
    }
    for &(x, y, marker) in &probes {
        let off = y * stride + x;
        let got = unsafe { core::ptr::read_volatile(fb.add(off)) };
        puts("  probe ("); put_dec(x as u32); puts(","); put_dec(y as u32);
        puts("): wrote "); put_hex(marker as u64);
        puts(" read "); put_hex(got as u64);
        if (got & 0x00FF_FFFF) == (marker & 0x00FF_FFFF) {
            puts(" OK\n");
        } else {
            puts(" MISMATCH\n");
            ok = false;
        }
    }
    ok
}

pub(crate) fn put_hex8(v: u8) {
    const H: &[u8; 16] = b"0123456789abcdef";
    putb(H[(v >> 4) as usize]);
    putb(H[(v & 15) as usize]);
}

pub(crate) fn put_hex32(v: u32) {
    puts("0x");
    for i in (0..8).rev() {
        let n = ((v >> (i * 4)) & 0xf) as u8;
        putb(if n < 10 { b'0' + n } else { b'a' + n - 10 });
    }
}

pub(crate) fn put_u64(mut v: u64) {
    if v == 0 {
        putb(b'0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = 0;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        i += 1;
    }
    while i > 0 {
        i -= 1;
        putb(buf[i]);
    }
}

/// Substring test on the bootargs bytes.

/// The app server's command line from /etc/hom3os/app on the image (one line).
fn app_command(c: &sd::Card) -> Option<([u8; repl::LINE], usize)> {
    let e = h3fs::resolve("/etc/hom3os/app", false)?;
    if e.kind != h3fs::Kind::File {
        return None;
    }
    let mut buf = [0u8; repl::LINE];
    let k = h3fs::read_range(c, &e, 0, &mut buf).ok()?;
    let mut n = 0;
    while n < k && buf[n] != b'\n' && buf[n] != b'\r' && buf[n] != 0 {
        n += 1;
    }
    while n > 0 && buf[n - 1] == b' ' {
        n -= 1;
    }
    if n == 0 {
        return None;
    }
    Some((buf, n))
}

// The boot's stages in numbers: when each was done, in ms from power-on, said
// in one line after the boot (the first screen and "live" alone do not say
// which stage to cut).
// The device DMA window (2 MiB, link.ld): USB's part ends where xhci.rs says,
// and its last 512 KiB is where the eMMC's reads land (emmc.rs).
const _: () = assert!(emmc::BOUNCE_OFF >= xhci::RAW_NEED && emmc::BOUNCE_OFF + emmc::BOUNCE_LEN == 0x20_0000);
const MARKS_MAX: usize = 12;
static mut MARKS: [(&str, u64); MARKS_MAX] = [("", 0); MARKS_MAX];
static mut MARK_N: usize = 0;

/// The stage named is done now.
fn mark(name: &'static str) {
    unsafe {
        let n = core::ptr::read_volatile(core::ptr::addr_of!(MARK_N));
        if n < MARKS_MAX {
            (core::ptr::addr_of_mut!(MARKS) as *mut (&'static str, u64)).add(n).write((name, time::uptime_ms_raw()));
            core::ptr::write_volatile(core::ptr::addr_of_mut!(MARK_N), n + 1);
        }
    }
}

fn say_marks() {
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(MARK_N)) };
    if n == 0 {
        return;
    }
    puts("boot, each stage done at (ms from power-on):");
    for i in 0..n {
        let (name, t) = unsafe { (core::ptr::addr_of!(MARKS) as *const (&'static str, u64)).add(i).read() };
        puts(if i == 0 { " " } else { ", " });
        puts(name);
        puts(" ");
        put_u64(t);
    }
    puts("\n");
}

/// Who set the pace of the boot's long reads from the card (sd.rs counts each
/// look at the host's buffer): the fact the choice of a faster way to read
/// the card rests on.
fn say_pace() {
    if emmc::is_disk() {
        puts("boot, read from the module's eMMC so far: ");
        put_dec((emmc::carried().0 / 2048) as u32);
        puts(" MiB\n");
        return;
    }
    let (looks, empty, full, most, mib) = sd::pace();
    if looks == 0 || mib == 0 {
        return;
    }
    puts("boot, the card's long reads so far: ");
    put_dec(mib);
    puts(" MiB; of ");
    put_dec(looks);
    puts(" looks at the host's buffer ");
    put_dec((empty as u64 * 100 / looks as u64) as u32);
    puts("% found it empty and ");
    put_dec((full as u64 * 100 / looks as u64) as u32);
    puts("% nearly full (");
    put_dec(most);
    puts(" words at the most): ");
    puts(if full as u64 * 2 > looks as u64 {
        "the host's own reading sets the pace\n"
    } else if empty as u64 * 2 > looks as u64 {
        "the card sets the pace\n"
    } else {
        "neither side alone sets the pace\n"
    });
}

/// The image's board against the device tree's (board::fit). Returns when the
/// image belongs here or the tree names no board HOM3OS knows; never returns
/// when the tree names another board HOM3OS has an image for.
fn board_check(tree: Option<&fdt::Fdt>) {
    puts("board: ");
    puts(board::ID);
    puts(" (this image: ");
    puts(board::IMAGE);
    puts(")");
    let f = match tree {
        Some(f) => f,
        None => {
            puts("; no device tree to compare with\n");
            return;
        }
    };
    let mut model = [0u8; 96];
    let n = f.root_text("model", &mut model);
    // a maker's name ("forlinx,") also counts when the tree's model says it:
    // a vendor's tree can carry its chip maker's board names in compatible
    let mut lower = [0u8; 96];
    for (i, &b) in model[..n].iter().enumerate() {
        lower[i] = b.to_ascii_lowercase();
    }
    let said = |t: &str| -> bool {
        let w = t.trim_end_matches(',').as_bytes();
        t.ends_with(',') && !w.is_empty() && lower[..n].windows(w.len()).any(|x| x == w)
    };
    match board::fit(|name| f.root_compatible(name) || said(name)) {
        board::Fit::Ours => puts("; the device tree names this board"),
        board::Fit::Family => puts("; the device tree names this board's module, not the board itself"),
        board::Fit::Unknown => puts("; the device tree names no board HOM3OS knows"),
        board::Fit::Other(file) => {
            puts("\nboard: STOP. The device tree names another board");
            if n > 0 {
                puts(" (");
                puts(core::str::from_utf8(&model[..n]).unwrap_or("?"));
                puts(")");
            }
            puts(": this image would drive that board's pins as if they were those of its own board, ");
            puts(board::ID);
            puts(". Nothing was touched. The image for the board named is ");
            puts(file);
            puts(": start that file instead.\n");
            loop {
                unsafe { core::arch::asm!("wfi") };
            }
        }
    }
    if n > 0 {
        puts(" (");
        puts(core::str::from_utf8(&model[..n]).unwrap_or("?"));
        puts(")");
    }
    puts("\n");
    // the tree's own names for the board, for the record of a first start
    let mut names = [0u8; 160];
    let k = f.root_text("compatible", &mut names);
    if k > 0 {
        puts("board: the device tree's names: ");
        puts(core::str::from_utf8(&names[..k]).unwrap_or("?"));
        puts("\n");
    }
}

/// Does this board's image hand the whole machine to HOM3 Linux? Says so
/// when it does not (nothing was changed: the app, HDMI and the cores are as
/// they were).
fn whole_linux_here() -> bool {
    if board::WHOLE_LINUX {
        return true;
    }
    puts("linux: the image for this board (");
    puts(board::ID);
    puts(") does not hand the whole machine to HOM3 Linux: there is no HOM3 Linux kernel for this board's tree yet. HOM3 Linux in its window (BOOT, or `vm`) does not depend on the board\n");
    false
}

/// Is the boot option `hom3os.<name>` on the start's command line?
fn has_opt(args: &[u8], name: &[u8]) -> bool {
    let n = name.len();
    if n == 0 || args.len() < n {
        return false;
    }
    for i in 0..=args.len() - n {
        if &args[i..i + n] == name {
            if i >= 7 && &args[i - 7..i] == b"hom3os." {
                return true;
            }
        }
    }
    false
}

#[no_mangle]
pub extern "C" fn kmain(dtb: *const u8) -> ! {
    // 1. Exception vectors before anything touches memory we did not map.
    let t_boot = time::cntpct();
    let mut t_light = t_boot;
    let mut t_glass: u64 = 0; // ms from HOM3OS's start to the first full screen
    let el: u64;
    unsafe { core::arch::asm!("mrs {}, CurrentEL", out(reg) el) };
    let el_n = (el >> 2) & 3;
    exc::install(el_n);

    // 2. Console UART from the DTB (falls back to the compiled-in base).
    let dtb = if board::VM { virt::tree_aside(dtb) } else { dtb };
    let tree = unsafe { fdt::Fdt::from_ptr(dtb) };
    // the memory map U-Boot gave HOM3OS: what HOM3 Linux gets when HOM3OS starts it
    let mut boot_mem = [(0u64, 0u64); 8];
    let boot_mem_n = tree.as_ref().map_or(0, |t| t.memory_ranges(&mut boot_mem));
    if let Some(f) = tree.as_ref() {
        if let Some((base, pl011)) = f.uart() {
            unsafe { UART_BASE = if board::VM { virt::reg(base) } else { base as usize }; UART_PL011 = pl011; }
        }
    }

    puts("\n\nHOM3OS — native boot, no Linux\n");
    puts("dtb: "); put_hex(dtb as u64);
    puts("  EL"); put_dec(el_n as u32);
    puts("  uart: "); put_hex(unsafe { UART_BASE } as u64);
    puts(if unsafe { UART_PL011 } { " pl011" } else { " ns16550" });
    puts("\nexception vectors installed\n");

    // 2b. The board. One image is built for one board (board.rs); the tree
    // the boot loader handed over says which board this is. An image started
    // on another board HOM3OS is built for would drive that board's pins as
    // if they were its own: it stops here instead, before any pin is touched,
    // and says which file is this board's.
    board_check(tree.as_ref());

    // 3. bootargs (a vendor boot loader's own line is long: room for all of it)
    let mut argbuf = [0u8; 1024];
    let alen = tree.as_ref().map(|f| f.bootargs(&mut argbuf)).unwrap_or(0);
    let args = &argbuf[..alen];
    mmio::set_verbose(has_opt(args, b"verbose=on"));
    bootsel::init(args);
    let want_display = !has_opt(args, b"display=off");
    let want_mmu = !has_opt(args, b"mmu=off");
    let want_sched = !has_opt(args, b"sched=off");
    // the disk this start runs from is the module's eMMC (its own startup
    // menu says so), else the card
    let on_emmc = board::EMMC && has_opt(args, b"disk=emmc");
    // DVI signalling whatever this start follows (hdmi.rs): its own word, and
    // the recovery entries of the start menu, which every card has already
    hdmi::keep_dvi(has_opt(args, b"hdmi=dvi") || has_opt(args, b"cpufreq=off"));
    puts("bootargs: ");
    if alen == 0 {
        puts("(none)");
    } else {
        puts(unsafe { core::str::from_utf8_unchecked(args) });
    }
    puts("\n");

    // 4. MMU + caches, framebuffer window non-cacheable.
    let fb_start = core::ptr::addr_of!(__fb_start) as usize;
    let fb_end = core::ptr::addr_of!(__fb_end) as usize;
    let fb2_start = core::ptr::addr_of!(__fb2_start) as usize;
    let fb2_end = core::ptr::addr_of!(__fb2_end) as usize;
    let dma_start = core::ptr::addr_of!(__dma_start) as usize;
    let dma_end = core::ptr::addr_of!(__dma_end) as usize;
    let hdmi_start = core::ptr::addr_of!(__hdmi_start) as usize;
    let hdmi_end = core::ptr::addr_of!(__hdmi_end) as usize;
    // On a board started by Rockchip's own loader the HDMI program surface
    // lies outside the image (link-fet3588c.ld), where booti reserved nothing:
    // the device tree must not be inside it, or a program's frames would
    // overwrite the tree HOM3OS keeps reading. Then the surface is not offered.
    if let Some(f) = tree.as_ref() {
        let (t0, t1) = (dtb as usize, dtb as usize + f.total_size());
        if t1 > hdmi_start && t0 < hdmi_end {
            puts("hdmi: the device tree lies inside the HDMI program surface: the surface is not offered (programs see no monitor of their own)\n");
            hdmiout::withhold();
        }
    }
    let mut ranges = [(0u64, 0u64); 8];
    let mut nranges = tree.as_ref().map(|f| f.memory_ranges(&mut ranges)).unwrap_or(0);
    if board::VM {
        nranges = virt::memory(&mut ranges, nranges);
        let top = ranges[..nranges].iter().map(|r| r.0 + r.1).max().unwrap_or(0);
        if top < virt::NEEDS {
            puts("\nHOM3OS needs more memory than this virtual machine has: start it with `-m ");
            put_u64((virt::NEEDS >> 20).div_ceil(256) * 256);
            puts("` or more.\n");
            loop {
                unsafe { core::arch::asm!("wfi") };
            }
        }
        if !gic::there() {
            puts("\nHOM3OS needs the interrupt controller GICv3, and this virtual machine has an older one: start it with `-machine virt,gic-version=3`.\n");
            loop {
                unsafe { core::arch::asm!("wfi") };
            }
        }
    }
    if !want_mmu {
        puts("mmu: off (hom3os.mmu=off)\n");
    } else if nranges == 0 {
        puts("mmu: no /memory ranges in DTB, staying off\n");
    } else if mmu::is_on(el_n) && !board::VM {
        puts("mmu: already on\n");
    } else {
        // (a virtual machine's devices see what the cores see: nothing there
        // has to stay out of the caches)
        let nc: &[(u64, u64)] = if board::VM { &[] } else { &[(fb_start as u64, dma_end as u64), (hdmi_start as u64, hdmi_end as u64)] };
        match mmu::enable(&ranges[..nranges], nc, el_n) {
            Ok(()) => {
                puts("mmu: ON at boot, caches live; fb ");
                put_hex(fb_start as u64);
                puts("..");
                put_hex(fb_end as u64);
                puts(" + HDMI fb to ");
                put_hex(fb2_end as u64);
                puts(" + device DMA to ");
                put_hex(dma_end as u64);
                puts(", program HDMI surface ");
                put_hex(hdmi_start as u64);
                puts("..");
                put_hex(hdmi_end as u64);
                puts(if board::VM { "\n" } else { " non-cacheable\n" });
            }
            Err(e) => {
                puts("mmu: refused: ");
                puts(e);
                puts("\n");
            }
        }
    }

    let rk3588 = tree.as_ref().map(|f| f.root_compatible("rockchip,rk3588")).unwrap_or(false);
    // 4c. A panel of the board's own that may be plugged in or not (glass.rs)
    if rk3588 && want_display && board::PANEL_ASKED {
        let word = if has_opt(args, b"panel=on") { Some(true) } else if has_opt(args, b"panel=off") { Some(false) } else { None };
        glass::look(tree.as_ref().and_then(|t| t.initrd()), word);
    }
    let stage_opts = stages::Opts {
        touch: !has_opt(args, b"touch=off"),
        audio: !has_opt(args, b"audio=off"),
        hdmi: !has_opt(args, b"hdmi=off"),
        hdmi_port: if has_opt(args, b"hdmi=1") { Some(1) } else if has_opt(args, b"hdmi=0") { Some(0) } else { None },
        touch_irq: if has_opt(args, b"touchirq=off") { None } else { match board::touch() { Some(w) => tree.as_ref().and_then(|f| f.irq_of_at(b"rockchip,gpio-bank", Some(w.int.0 as u64))), None => None } },
    };

    // 5. Display.
    // which reset this start came out of, as far as the chip's reset record
    // tells (rk3588.rs): a mark there names a restart with the power on
    // throughout; none does not prove a power-on. Said for the log; nothing
    // goes by it
    if rk3588 {
        let st = rk3588::reset_status();
        puts("start: after ");
        puts(rk3588::reset_cause(st));
        if st != 0 {
            puts(" (the chip's reset status ");
            put_hex32(st);
            puts(")");
        }
        puts("\n");
    }
    let mut canvas: Option<Canvas> = None;
    match tree.as_ref().and_then(|f| f.framebuffer()) {
        Some(spec) => {
            puts("panel (from DTB simple-framebuffer): ");
            put_dec(spec.width); puts("x"); put_dec(spec.height);
            puts(" @ "); put_hex(spec.addr);
            puts(" stride "); put_dec(spec.stride); puts("B\n");
            let bytespp = (spec.bpp / 8).max(4);
            let (addr, w, h, stride) = (spec.addr as usize, spec.width as usize, spec.height as usize,
                                        (spec.stride / bytespp) as usize);
            puts("fb self-test:\n");
            if fb_selftest(addr, w, h, stride) {
                puts("fb self-test: PASS\n");
            } else {
                puts("fb self-test: FAIL — check addr/stride/format above\n");
            }
            canvas = Some(Canvas { fb: addr as *mut u32, w, h, stride });
            // programs can take this panel (screen.rs): present, vsync, touch
            screen::set_panel(addr, w, h, stride);
            screen::set_back_buffer(fb2_start, fb2_end - fb2_start);
        }
        None => {
            if !want_display {
                puts("display: off (hom3os.display=off) — UART terminal only\n");
            } else if board::VM {
                // HOM3OS's own screen in memory, and the monitor that shows it
                let cv = Canvas { fb: fb_start as *mut u32, w: panel::HACTIVE as usize, h: panel::VACTIVE as usize, stride: panel::HACTIVE as usize };
                draw::boot_screen(&cv);
                screen::set_panel(cv.fb as usize, cv.w, cv.h, cv.stride);
                screen::set_back_buffer(fb2_start, fb2_end - fb2_start);
                if virt::monitor(args, (cv.fb as usize, cv.w, cv.h, cv.stride)) {
                    canvas = Some(cv);
                }
                t_light = time::cntpct();
            } else if !rk3588 {
                puts("display: no simple-framebuffer and not an RK3588 — UART terminal only\n");
            } else {
                canvas = display::bring_up(fb_start, fb_end - fb_start);
                if let Some(cv) = canvas.as_ref() {
                    screen::set_panel(cv.fb as usize, cv.w, cv.h, cv.stride);
                    // the second framebuffer: the panel's back buffer (present v2)
                    screen::set_back_buffer(fb2_start, fb2_end - fb2_start);
                }
                t_light = time::cntpct();
            }
        }
    }

    // 5b. Touch, sound, HDMI (after the panel UI is up; never blocks): stages
    // 1-2 (bus, touch) come first, so the lock screen works.
    let mut staged: Option<stages::Stages> = if rk3588 && want_display {
        let mut m = stages::begin();
        stages::stage_input(&stage_opts, &mut m);
        Some(m)
    } else {
        None
    };
    let _ = fb2_start;
    // A board whose only screen is the monitor (no panel: the Forlinx) brings
    // HDMI up here, while the canvas still shows HOM3's mark, so the monitor's
    // first picture is the mark. Behind the lock screen, as on a board with a
    // panel, it would come up after the mark is gone. The mark then holds 2.5 s from HDMI's first frame: a monitor takes a
    // moment to show a new signal.
    let mut t_monitor: Option<u64> = None;
    if board::panel().is_none() && canvas.is_some() {
        if let Some(m) = staged.as_mut() {
            stages::stage_rest(&stage_opts, m, true, fb2_start, fb2_end - fb2_start);
            stages::finish(m);
            t_monitor = Some(time::cntpct());
        }
    }

    // Vsync for programs: the display controller's interrupt, from the device
    // tree; enabled only when a program first opens /dev/hom3/vsync.
    if rk3588 {
        let id = if has_opt(args, b"vsync=off") { None } else { tree.as_ref().and_then(|f| f.irq_of(b"rockchip,rk3588-vop")) };
        screen::set_vsync_irq(id);
        match id {
            Some(n) => { puts("    screen: programs can take the panel (/dev/hom3/screen); vsync from display interrupt "); put_dec(n); puts("\n"); }
            None => puts("    screen: programs can take the panel (/dev/hom3/screen); vsync from a timer\n"),
        }
    }

    if board::VM {
        virtio::room(dma_start, dma_end);
        let now = virt::wall_clock();
        rtc::known(now);
        let mut b = [0u8; 19];
        let n = rtc::format(now, &mut b);
        puts("    clock: ");
        puts(core::str::from_utf8(&b[..n]).unwrap_or("?"));
        puts(" UTC, the computer's own\n");
    }

    // Real-time clock: the board's battery-backed clock chip,
    // found through the device tree. Without it wall time starts at the build date.
    if rk3588 {
        if let Some(f) = tree.as_ref() {
            match rtc::init(f) {
                Ok(t) => {
                    let mut b = [0u8; 19];
                    let n = rtc::format(t, &mut b);
                    puts("    clock: ");
                    puts(core::str::from_utf8(&b[..n]).unwrap_or("?"));
                    puts(" UTC from the board's clock chip (i2c");
                    put_dec(rtc::bus_index().unwrap_or(0) as u32);
                    puts(")\n");
                }
                Err(e) => {
                    puts("    clock: ");
                    puts(e);
                    puts("\n    clock: wall time starts at the build date until it is set\n");
                }
            }
        }
    }

    let mut uis = ui::Ui::new();

    // 5d. SD card + vault region (raw sectors beyond every partition).
    // The disk HOM3OS runs from is the card, or, where this start's command
    // line says so (the startup menu on the module's eMMC does), the eMMC:
    // everything below is the same on either
    let mut card: Option<sd::Card> = None;
    let mut vault_lba: u64 = 0;
    let mut vault_rec: Option<vault::Record> = None;
    // a board with no card slot, and this start not from the eMMC: another
    // boot loader started HOM3OS there (install.rs, HOM3 new from the stick).
    // The card's lines are not touched: on such a board they lead nowhere
    let no_slot = false;
    if (rk3588 || board::VM) && !no_slot && !has_opt(args, b"sd=off") {
        puts(if on_emmc { "\n== the module's eMMC and vault\n" } else { "\n== card and vault\n" });
        puts("    sha256 self-test: ");
        puts(if sha256::self_test() { "ok\n" } else { "FAILED\n" });
        let (r, f) = exc::guarded(|| if board::VM { sd::open_virtual() } else if on_emmc { sd::open_emmc((dma_start, dma_end)) } else { sd::init() });
        if let Some(f) = f { exc::report(&f); }
        match r {
            Err(e) => {
                puts("  => FAIL (");
                puts(e.as_str());
                puts(")\n");
            }
            Ok(c) => {
                if c.emmc {
                    // its two lines are said (emmc.rs). HOM3's own partitions
                    // there, by their names: the program store's place, and
                    // the only sectors anything may write from here on
                    match vault::own_spans(&c) {
                        Ok(own) => {
                            emmc::open_for_writing(&own);
                            store::set_base(own[1].0);
                            puts("    HOM3's partitions on it: ");
                            for (k, (a, b)) in own.iter().enumerate() {
                                puts(if k == 0 { "" } else { ", " });
                                puts(core::str::from_utf8(vault::ON_EMMC[k]).unwrap_or("?"));
                                puts(" ");
                                put_u64(*a);
                                puts("-");
                                put_u64(*b - 1);
                            }
                            puts("; nothing else on it is written\n");
                        }
                        Err(e) => {
                            puts("    HOM3's partitions on it: ");
                            puts(e);
                            puts(": nothing is written at this start\n");
                        }
                    }
                } else {
                    puts("    card: ");
                    put_u64(c.blocks * 512 / (1024 * 1024));
                    puts(" MiB, ");
                    puts(if c.high_capacity { "SDHC/SDXC" } else { "SDSC" });
                    puts(", rca ");
                    put_hex32(c.rca);
                    puts("\n    CID 0x");
                    for w in [c.cid[3], c.cid[2], c.cid[1], c.cid[0]] {
                        for k in (0..4).rev() {
                            put_hex8((w >> (k * 8)) as u8);
                        }
                    }
                    puts("\n");
                }
                let mut s0 = [0u32; 128];
                match sd::read_block(&c, 0, &mut s0) {
                    Err(e) => {
                        puts("  => FAIL (sector 0: ");
                        puts(e.as_str());
                        if c.emmc {
                            puts(")\n");
                        } else {
                            puts(", RINTSTS ");
                            put_hex32(sd::last_status());
                            puts(" [b31 = no data-over, b30 = fifo stalled])\n");
                        }
                    }
                    Ok(()) => {
                        for (i, (t, start, len)) in sd::mbr_partitions(&s0).iter().enumerate() {
                            if *t != 0 {
                                puts("    partition "); put_dec(i as u32 + 1);
                                puts(": type "); put_hex32(*t as u32);
                                puts(" start "); put_u64(*start as u64);
                                puts(" sectors "); put_u64(*len as u64);
                                puts(if *t == 0xEE { " (GPT protective)\n" } else { "\n" });
                            }
                        }
                        match vault::region_lba(&c, &s0) {
                            Err(e) => {
                                puts("  => WARN (partition table: ");
                                puts(e.as_str());
                                puts(")\n");
                            }
                            Ok(lba) => {
                                vault_lba = lba;
                                puts("    HOM3OS region at sector "); put_u64(lba);
                                puts(" ("); put_u64(lba / 2048); puts(" MiB in)\n");
                                match vault::load(&c, lba) {
                                    Ok(Some(rec)) => {
                                        puts("    vault record: present (PIN set, theme ");
                                        put_dec(rec.theme as u32);
                                        puts(")\n");
                                        uis.pin_state = ui::PinState::Locked;
                                        uis.persistent = true;
                                        // the theme now follows the app (Settings > Appearance)
                                        vault_rec = Some(rec);
                                        puts(if c.emmc { "  => PASS (eMMC read, vault record loaded)\n" } else { "  => PASS (card read, vault record loaded)\n" });
                                    }
                                    Ok(None) => {
                                        uis.persistent = true;
                                        puts("    vault record: none (set a PIN on the VAULT tab)\n");
                                        puts(if c.emmc { "  => PASS (eMMC read; region empty)\n" } else { "  => PASS (card read; region empty)\n" });
                                    }
                                    Err(e) => {
                                        puts("  => WARN (region read: ");
                                        puts(e.as_str());
                                        puts(")\n");
                                    }
                                }
                                // a start of HOM3 Linux refused before this start (laststart.rs)
                                laststart::load(&c, lba);
                                if let Some((n, why)) = laststart::note() {
                                    puts("    linux: the last start of HOM3 Linux was refused");
                                    if n > 1 {
                                        puts(" (");
                                        put_dec(n);
                                        puts(" in a row)");
                                    }
                                    puts(": ");
                                    puts(why);
                                    puts(" (BOOT shows it until a start goes over)\n");
                                }
                            }
                        }
                    }
                }
                syscall::set_card(c);
                card = Some(c);
            }
        }
    }
    // a HOM3 Linux to start from here? (the dual image's /hom3li on the boot partition)
    let linux_found: Option<linux::Found> = match card.as_ref() {
        Some(c) => match linux::probe(c) {
            Ok(f) => {
                puts(if on_emmc { "    linux: HOM3 Linux on it too: `linux` here, or SYS > Start HOM3 Linux\n" } else { "    linux: HOM3 Linux on this card: `linux` here, or SYS > Start HOM3 Linux\n" });
                linux::set_available(true);
                Some(f)
            }
            Err(e) => {
                puts("    linux: ");
                puts(e);
                puts(" (not a dual card)\n");
                linux::set_why(e);
                None
            }
        },
        None => {
            linux::set_why("no card was read at this start");
            None
        }
    };

    let clock = time::Clock::start();
    // The mark stays on the glass for at least 1.5 s from first light: the
    // stages below are fast enough that it would only flash otherwise. On a
    // board with the monitor alone, 2.5 s from HDMI's first frame (above),
    // and there the slower stages run while the mark stands (none of them
    // draws): its hold and the first screen come after them, before the
    // boot's summary.
    let (hold_from, hold_us) = match t_monitor {
        Some(t) => (t, 2_500_000),
        None => (t_light, 1_500_000),
    };
    let glass_late = t_monitor.is_some();
    while !glass_late && canvas.is_some() && time::us_since(hold_from) < hold_us {
        time::delay_us(2_000);
    }

    // 5e. Glass: the lock screen (PIN on card) or HOME, before the slower stages.
    // the PIN gate from the first start: no PIN yet opens the welcome (set one,
    // the app loading behind it); a PIN set opens the lock screen
    let mut tab: usize = if matches!(uis.pin_state, ui::PinState::Locked | ui::PinState::Unset) { 2 } else { 0 };
    let mut welcome = uis.pin_state == ui::PinState::Unset;
    uis.tab = tab;
    let touch_ok = staged.as_ref().map(|s| s.touch.is_some()).unwrap_or(false);
    if let (false, Some(cv)) = (glass_late, canvas.as_ref()) {
        t_glass = draw_glass(cv, &mut uis, el_n, false, touch_ok, card.as_ref().map(|c| c.blocks).unwrap_or(0), &clock, t_boot, tab);
    }

    // 5b'. Stages 3-8 (audio, HDMI) run behind the glass, then the summary
    // (a board with the monitor alone ran them before the mark's hold).
    if let Some(m) = staged.as_mut() {
        if t_monitor.is_none() {
            stages::stage_rest(&stage_opts, m, canvas.is_some(), fb2_start, fb2_end - fb2_start);
            stages::finish(m);
        }
    }

    // 5c. Interrupts, timer, preemptive threads (bus faults stay guarded).
    if (rk3588 || board::VM) && want_sched {
        mark("sound and HDMI");
        puts("\n== interrupts, timer, threads\n");
        gic::init(el_n);
        sched::start(el_n);
        let audio_thread = if board::VM { None } else { sched::spawn("audio", 2, audio::thread_entry) };
        time::delay_ms(30);
        let ticks = sched::ticks();
        puts("    ticks after 30 ms: ");
        put_u64(ticks);
        puts("  threads: main idle");
        if audio_thread.is_some() {
            puts(" audio");
        }
        puts("\n");
        if ticks >= 3 {
            puts("  => PASS (timer interrupts firing, scheduler live, sound is now non-blocking)\n");
            // the tree's word for the console's interrupt, else the chip's own
            // for its debug UART (a loader's tree may name no console at all)
            let tree_irq = tree.as_ref().and_then(|f| f.uart_irq());
            let chip_irq = if unsafe { UART_PL011 } { None } else { rk3588::uart_intid(unsafe { UART_BASE }) };
            match tree_irq.or(chip_irq) {
                Some(_) if unsafe { UART_PL011 } => puts("    console: a PL011, read by asking\n"),
                Some(intid) => {
                    gic::set_uart_intid(intid);
                    uart_rx_irq_enable(intid);
                    puts("    console: receive interrupt on intid ");
                    put_dec(intid);
                    if tree_irq.is_none() {
                        puts(", the chip's own for UART2 (the device tree names none)");
                    }
                    puts(" (a long paste keeps every byte)");
                    puts(rx_left());
                    puts("\n");
                }
                None => puts("    console: no interrupt in the DTB for the UART; polled receive\n"),
            }
            if desk::start() {
                puts("    desk: native screens thread up (DESK tab; the app's /ui/ screens)\n");
            }
            // the HOM3 launch sound, once, through the audio thread
            if audio_thread.is_some() && staged.as_ref().map(|st| st.audio).unwrap_or(false) {
                audio::launch_async();
            }
            // the other cores join the scheduler (before any program starts);
            // `hom3os.smp=off` keeps everything on core 0
            if (rk3588 || board::VM) && !has_opt(args, b"smp=off") && mmu::is_on(el_n) {
                if let Some(f) = tree.as_ref() {
                    let (mask, big, little) = smp::start_secondaries(f, f.psci_hvc());
                    let n = mask.count_ones();
                    puts("    cores: ");
                    put_dec(n);
                    if board::VM {
                        puts(" running threads, as many as the machine was given (`-smp`; eight at the most)\n");
                    } else {
                    puts(" running threads (");
                    put_dec(big);
                    puts(" Cortex-A76, ");
                    put_dec(little);
                    puts(" Cortex-A55); kernel work and device interrupts on core 0\n");
                    if n < 8 {
                        puts("    cores: not all eight came online; the missing ones stay off\n");
                    }
                    }
                }
            } else if rk3588 {
                puts("    cores: core 0 only (hom3os.smp=off)\n");
            }
        } else {
            let (met, pend) = gic::timer_state();
            puts("    timer condition met: ");
            puts(if met { "yes" } else { "NO (timer not counting / not enabled)" });
            puts("  pending at redistributor: ");
            puts(if pend { "yes" } else { "no" });
            puts("\n    cpu interface highest pending grp1 (ICC_HPPIR1): ");
            put_dec(gic::hppir1());
            let (sgi_pend, sgi_took) = gic::sgi_test();
            puts("\n    SGI self-test: pending ");
            puts(if sgi_pend { "yes" } else { "no" });
            puts(", exception entries +");
            put_dec(sgi_took);
            let mut polled_ok = 0u32;
            for _ in 0..4 {
                if gic::poll_once().is_some() {
                    polled_ok += 1;
                }
            }
            puts("\n    polled acknowledge: ");
            put_dec(polled_ok);
            puts(" interrupts handled by reading IAR directly\n");
            gic::dump();
            if polled_ok > 0 {
                gic::set_polled(true);
                sched::disable();
                puts("  => WARN (the GIC delivers when polled, so the core is not taking IRQ exceptions: routing; running in polled mode, threads off)\n");
            } else {
                puts("  => FAIL (nothing reaches the CPU interface: threads off)\n");
            }
        }
    }

    // 6. Live loop.
    let hvc = tree.as_ref().map(|f| f.psci_hvc()).unwrap_or(false);
    let mut r = repl::Repl::new();
    let mut status_buf = [0u8; 48];
    let mut last_s: u64 = u64::MAX;
    if rk3588 {
        mark("threads and cores");
        thermal::start();
        puts("    ");
        thermal::report();
        // CPU frequency: the clusters the firmware and their regulators allow, raised
        // to the top of their own tables (src/cpufreq.rs); `hom3os.cpufreq=off` skips it
        VERBOSE.store(has_opt(args, b"verbose"), core::sync::atomic::Ordering::Relaxed);
        cpufreq::init(dtb, has_opt(args, b"cpufreq=off"));
        // the 2D block for programs (/dev/hom3/rga), proven on scratch pixels first
        mark("heat and clocks");
        rga::init(has_opt(args, b"rga=off"));
        // USB keyboards and mice on the two USB 2.0 ports (usb.rs)
        mark("rga");
        usb::init(dtb, (dma_start, dma_end), has_opt(args, b"usb=off"), has_opt(args, b"ehci=off"));
        mark("usb");
        // process isolation, phase 1: the EL0 road opened and proven (isolation.rs)
        isolation::init(has_opt(args, b"isolation=off"));
    }
    if board::VM {
        VERBOSE.store(has_opt(args, b"verbose"), core::sync::atomic::Ordering::Relaxed);
        virtio::say();
        if virtio::open_inputs() == 0 {
            puts("    machine: no mouse and no keyboard (`-device virtio-tablet-device -device virtio-keyboard-device`)\n");
        }
    }
    // random numbers, before the first program asks for any (random.rs). The
    // chip's own generator is left alone by hom3os.rng=off, and by the recovery
    // entries' hom3os.cpufreq=off (its clock is asked for the same way)
    let chip_rng = !has_opt(args, b"rng=off") && !has_opt(args, b"cpufreq=off");
    random::start(dtb, card.as_ref().filter(|_| vault_lba != 0).map(|c| (c, vault_lba)), chip_rng);
    let mut full = true;
    let mut next_touch_ms: u64 = 0;
    let mut next_usb_ms: u64 = 0;
    let mut next_chance_ms: u64 = 60_000;
    let mut next_desk_check: u64 = 0;
    let mut desk_tab: usize = 0;
    let mut desk_live = false;
    let mut finger = false;
    // the system band (top SYSTEM_BAND px): a touch starting there is HOM3OS's
    let mut edge: Option<u32> = None;
    let mut fingers_prev = 0usize;
    let mut swallow = false;
    // the same band on the guest's screen (vm), and on HOM3OS's own screens
    // the swipe back: its start, held as a tap until the finger shows which
    let mut vm_edge: Option<u32> = None;
    let mut vm_finger = false; // a finger on the guest's part of the panel, given to the guest
    let mut back_edge: Option<(u32, touch::Point)> = None;
    let mut replay_down: Option<touch::Point> = None; // a held band tap, given to the UI after all
    let mut replay_up = false;
    // the screensaver (stars.rs): on HOM3OS's own screens after a while idle
    let mut saver_on = false;
    let mut saver_next: u64 = 0;
    let mut idle_from_ms: u64 = 0; // the last touch, key or mouse (the screensaver's own clock)
    let mut app_swallow = false; // after a swipe back into the program: that finger is not its
    let mut last_touch: Option<touch::Point> = None;
    let mut last_log: usize = ui::log_count();
    let mut next_hpd_ms: u64 = 0;
    let mut next_thermal_ms: u64 = 0;
    // a program that owns the screen but stops presenting: its threads to the log
    let mut stuck_reported_ms: u64 = 0;
    let mut busy = true;
    let mut last_input_ms: u64 = 0;
    let mut next_term_paint: u64 = 0;
    // command bytes injected by the on-screen keyboard, read before the UART
    let mut inj: [u8; repl::LINE + 2] = [0; repl::LINE + 2];
    let mut inj_len: usize = 0;
    let mut inj_pos: usize = 0;

    // 5f. The filesystem image, behind the glass: fastest safe card
    // clock, then the sorted table into RAM, then the app server if the
    // image carries /etc/hom3os/app (hom3os.app=off in bootargs skips it).
    if card.is_none() {
        desk::alone();
    }
    if let Some(c) = card.as_ref() {
        mark("isolation");
        puts("\n== system image\n");
        // the card's speed (sd.rs): its high-speed mode; the host's input
        // clock from the firmware at what that mode allows (the boot loader
        // hands the card over at half of it); the fastest divider that reads
        // back the same as a slow reference read; the facts into the log.
        // hom3os.cardclock=off, and the recovery entries' hom3os.cpufreq=off,
        // leave the clock as the boot loader set it
        // (the module's eMMC as the disk runs at its own mode's rate already,
        // and a virtual machine's disk has none)
        if !c.emmc && !board::VM {
            let keep_card_clock = has_opt(args, b"cardclock=off") || has_opt(args, b"cpufreq=off");
            if !keep_card_clock {
                cpufreq::card_clocks_init(dtb, sd::BASE as u64);
            }
            sd::speed_stage(c, store::STORE_LBA, keep_card_clock);
        }
        let t0 = time::cntpct();
        mark(if c.emmc { "disk" } else { "card speed" });
        match h3fs::mount(c) {
            Ok(n) => {
                puts("    h3fs: ");
                put_dec(n as u32);
                puts(" entries (stdlib, packages, app) in ");
                put_u64(time::us_since(t0) / 1000);
                puts(" ms\n");
            }
            Err(e) => {
                puts("    h3fs: ");
                puts(e);
                puts("\n");
                if e == h3fs::NONE {
                    desk::alone();
                }
            }
        }
        mark("image");
        if vault_lba != 0 {
            if let Some((n, b)) = overlay::present(c, vault_lba) {
                match overlay::load(c, vault_lba) {
                    Ok(_) => { puts("    overlay: "); put_dec(n as u32); puts(" nodes, "); put_u64((b / 1024) as u64); puts(" KiB restored from the card\n"); }
                    Err(e) => { puts("    overlay: "); puts(e); puts("\n"); }
                }
            }
            if sched::enabled() {
                if overlay::start_autosave(*c, vault_lba) {
                    puts("    overlay: saved to the ");
                    puts(if c.emmc { "eMMC" } else { "card" });
                    puts(" automatically (5 s after changes stop, at least every 5 min while they continue)\n");
                } else {
                    puts("    overlay: automatic saving not started (no free kernel thread); `fs save` still works\n");
                }
            }
        }
        mark("overlay");
        if has_opt(args, b"trace=on") {
            syscall::set_trace(true);
            puts("    trace: failing system calls will be printed\n");
        }
        // not when the startup menu asked for HOM3 Linux (start=linux): the
        // machine goes over at once, the app would only be ended again
        if h3fs::mounted() && !has_opt(args, b"app=off") && !has_opt(args, b"start=linux") {
            match app_command(c) {
                Some((line, n)) => {
                    let cmd = core::str::from_utf8(&line[..n]).unwrap_or("");
                    puts("    app: ");
                    puts(cmd);
                    puts("\n");
                    // the read-ahead (warm.rs): what the last start asked of the
                    // card is read into the cache while this one's Python works,
                    // and this start is learned for the next
                    if !has_opt(args, b"warm=off") {
                        warm::start(*c, vault_lba);
                    }
                    match proc::start_background(cmd) {
                        Ok(_) => {
                            app_started(time::uptime_ms_raw());
                            puts("  => app server starting in the background (`http /`, `ps`, `kill`; restarted automatically if it crashes)\n");
                        }
                        Err(e) => { puts("  => app not started: "); puts(e); puts("\n"); }
                    }
                }
                None => puts("    app: no /etc/hom3os/app in the program image\n"),
            }
        }
    }
    // the module's eMMC (board::EMMC; emmc.rs), brought up at its full speed
    // in a thread of its own beside the app, read only: the boot waits for
    // none of it. Left alone by hom3os.emmc=off and by the startup menu's
    // recovery entries (they carry cpufreq=off); held back when this start
    // goes straight to HOM3 Linux (the machine is handed over at once); as
    // the disk of this start it is up since the card stage: nothing here
    emmc::start((dma_start, dma_end), has_opt(args, b"emmc=off") || has_opt(args, b"cpufreq=off"), has_opt(args, b"start=linux"));

    // a board with the monitor alone: the mark's hold, then the first screen,
    // the stages above having run while the mark stood
    if glass_late {
        while canvas.is_some() && time::us_since(hold_from) < hold_us {
            sched::sleep_ms(2);
        }
        if let Some(cv) = canvas.as_ref() {
            t_glass = draw_glass(cv, &mut uis, el_n, sched::enabled(), touch_ok, card.as_ref().map(|c| c.blocks).unwrap_or(0), &clock, t_boot, tab);
        }
    }

    // the boot in numbers, from power-on (the counter runs from the chip's reset)
    puts("boot, from power-on: HOM3OS started at ");
    put_u64(time::ms_between(0, t_boot));
    puts(" ms (the boot loader and its menu before that), the HOM3 mark lit at ");
    put_u64(time::ms_between(0, t_light));
    if let Some(t) = t_monitor {
        puts(" ms, on the monitor at ");
        put_u64(time::ms_between(0, t));
    }
    puts(" ms, the first screen at ");
    put_u64(time::ms_between(0, t_boot) + t_glass);
    puts(" ms, live at ");
    put_u64(time::uptime_ms_raw());
    puts(" ms\n");
    say_marks();
    say_pace();
    if rk3588::refused() > 0 {
        puts("pins: ");
        put_dec(rk3588::refused());
        puts(" requests to drive a pin that is never driven here were refused\n");
    }
    puts("HOM3OS live. type 'help' here.\n> ");
    // the startup menu's "HOM3 Linux" comes through HOM3OS (hom3os.start=linux
    // on its entry): HOM3OS sets the panel up, as only it can on this board,
    // and hands the whole machine over on the loop's first pass
    let mut start_linux_first = has_opt(args, b"start=linux");
    if start_linux_first && !whole_linux_here() {
        start_linux_first = false;
    }
    if start_linux_first && linux_found.is_none() {
        puts("start=linux: no HOM3 Linux on this card: HOM3OS stays\n");
        start_linux_first = false;
    }
    loop {
        if start_linux_first {
            start_linux_first = false;
            puts("\nlinux: asked for at the startup menu: the panel is set up, the machine goes over to HOM3 Linux\n");
            linux::want(linux::MODE_PANEL);
            if let Some(st) = staged.as_mut() {
                stages::hdmi_off(st);
            }
            start_linux(canvas.as_ref(), &uis, card.as_ref(), linux_found.as_ref(), vault_lba, hvc, &boot_mem[..boot_mem_n]);
        }
        if rx_storm_news() {
            puts("\nconsole: the serial line asked for attention without end: its interrupt is off, and the line is read by asking from here on (a long paste can lose bytes)\n");
        }
        // so many of the console's bytes a pass and no more: a line that never
        // stops talking does not keep the screens waiting
        let mut console_bytes = 0u32;
        while let Some(b) = if inj_pos < inj_len {
            let b = inj[inj_pos];
            inj_pos += 1;
            Some(b)
        } else if console_bytes < CONSOLE_PASS {
            console_bytes += 1;
            getb()
        } else {
            None
        } {
            busy = true;
            last_input_ms = clock.uptime_ms();
            // attached to the guest (hv.rs): every byte is its, but Ctrl-]
            if hv::attached() {
                if b == 0x1D {
                    hv::detach();
                } else {
                    hv::console_in(b);
                }
                continue;
            }
            if let Some(act) = typing::byte(&mut r, b) {
                match act {
                    repl::Action::Help => {
                        puts("commands:\n");
                        puts("  about  mesh  security  verse  chime  jesus   the HOM3 words\n");
                        puts("  help info uptime redraw mmu reboot   tab <name>   disp   snd\n");
                        puts("  hdmi          run the HDMI stages again (after gpio/wr/cable changes)\n");
                        puts("  emmc          the module's eMMC: its mode and rate, size, wear, partitions\n");
                        puts("  emmc check | copy | install | restore   HOM3 on the module's eMMC: what an install would do; what is there, copied to the stick HOM3; HOM3 put on it from this card; the copy put back\n");
                        puts("  emmc loader   HOM3's boot loader from the stick into both its places on a module that has HOM3 already\n");
                        puts("  update [check]   HOM3OS from the stick labeled HOM3 (check: what it would do)   backup   your files to it\n");
                        puts("  hdmi dump     HDMI + PHY registers       hpd   hot-plug status\n");
                        puts("  rd <addr>     read a 32-bit register     wr <addr> <val>   write one (hex: 0x...)\n");
                        puts("  gpio <bank> <pin> <0|1|in>   drive or read a pin (e.g. gpio 4 9 1)\n");
                        puts("  i2c <addr> <reg>   read a byte on the touch controller's bus    i2cw <addr> <reg> <val>   write one\n");
                        puts("  panel on      a panel lit although its touch side is silent\n");
                        puts("  led <0|1>     the board's LED            touch   controller + last tap\n");
                        puts("  ps            threads                    irq     interrupt + audio counters\n");
                        puts("  gic           interrupt controller + timer state     snd a | snd b   launch sound, blocking, two frame formats\n");
                        puts("  theme [name]  show or preview a theme (Cyber Corporate Nautical Gamer Celestial); HOM3 Settings > Appearance sets it\n");
                        puts("  sd | sd rd <lba>   card info / dump a sector     vault | vault reset   PIN record status / erase\n");
                        puts("  hdmi force [0|1]   bring the link up without hot-plug   gic ack | gic sgi   poll one interrupt / SGI self-test\n");
                        puts("  store         files on the card             run <path> [args]   run a program from the image\n");
                        puts("  fs ls <dir> | fs cat <file> | fs stat   image + overlay     py <args>   run /usr/bin/python3 from the image\n");
                        puts("  start <path> [args]   run a program in the background     kill   end it     app   start the HOM3 app server\n");
                        puts("  http <path>   GET from the app server (127.0.0.1:8000)     net   sockets\n");
                        puts("  recv <path> <bytes>   then paste the file as one line of base64: into the overlay\n");
                        puts("  trace on|off   print every failing system call (number -> -errno)\n");
                        puts("  desk [path]   open a native screen of the app (default /ui/) on the DESK tab\n");
                        puts("  date [set YYYY-MM-DD HH:MM:SS]   show or set wall time (UTC); set also writes the clock chip\n");
                        puts("  reboot | shutdown   save the overlay to the card, then restart / power off\n");
                        puts("  linux               save, then HOM3 Linux takes the whole machine; the panel stays set up for it (power cycle for HOM3OS)\n");
                        puts("  linux monitor       the same on the monitor alone (the panel left off); linux running: the panel left streaming\n");
                        puts("  panel hold N        stop the panel's link N seconds, then stream again without setting the panel up (what `linux` relies on)\n");
                        puts("  vm usb              USB devices on the blue port and its hub: whose each is; vm usb give N hands one to HOM3 Linux, vm usb take N brings it back\n");
                        puts("  vm                  HOM3 Linux inside HOM3OS (a guest on the big cores; its console here, Ctrl-] back); vm info, vm stop\n");
                        puts("  vm window           HOM3 Linux in its own screen on the panel (it switches there at its first frame); vm screen shows it again\n");
                        puts("  vm cpus N           how many CPUs HOM3 Linux gets at its next start (1 to 4, the big cores; 2 unless set); vm stop asks it to power off cleanly\n");
                        puts("  vm show             HOM3 Linux's own screen now (its window shows HOM3's mark until its login is drawn)\n");
                        puts("  monitor panel|app   what the monitor shows while the app holds it: the panel's view (HOM3 Linux's window) or the app's page\n");
                        puts("  cpu                 each core cluster's clock and voltage now\n");
                        puts("  boot [hom3os]       next start: show it / make it HOM3OS again\n");
                        puts("  temp                temperatures, fan, over-temperature limits\n");
                        puts("  random              where the random numbers come from, and whether they can be relied on\n");
                        puts("  fan <0-100> | auto  hold the fan at a speed / hand it back to the temperature\n");
                        puts("  cores         start each other core once: type, EL, start time, speed (then off again)\n");
                        puts("  fs save | fs load | fs drop   keep the overlay on the card / restore it / erase the snapshot\n");
                        puts("bad addresses report a bus fault instead of halting\n");
                    }
                    repl::Action::Mmu => {
                        puts("mmu: "); put_dec(nranges as u32); puts(" RAM range(s) from DTB\n");
                        let mut i = 0;
                        while i < nranges {
                            puts("  "); put_hex(ranges[i].0); puts(" + "); put_hex(ranges[i].1); puts("\n");
                            i += 1;
                        }
                        if mmu::is_on(el_n) {
                            puts("mmu: already on\n");
                        } else {
                            puts("mmu: enabling at EL"); put_dec(el_n as u32); puts(" ...\n");
                            match mmu::enable(&ranges[..nranges], &[(fb_start as u64, dma_end as u64), (hdmi_start as u64, hdmi_end as u64)], el_n) {
                                Ok(()) => puts("mmu: ON — caches live\n"),
                                Err(e) => { puts("mmu: refused: "); puts(e); puts("\n"); }
                            }
                        }
                    }
                    repl::Action::Info => {
                        match canvas.as_ref() {
                            Some(cv) => {
                                puts("panel "); put_dec(cv.w as u32); puts("x"); put_dec(cv.h as u32);
                                puts(" @ "); put_hex(cv.fb as u64);
                            }
                            None => puts("panel: none"),
                        }
                        puts("  psci:"); puts(if hvc { "hvc" } else { "smc" });
                        puts("  uart:"); put_hex(unsafe { UART_BASE } as u64);
                        puts("  mmu:"); puts(if mmu::is_on(el_n) { "on" } else { "off" });
                        puts("\n");
                    }
                    repl::Action::Theme(name, n) => {
                        if n == 0 {
                            uis.theme = (uis.theme + 1) % ui::THEMES.len();
                        } else if !uis.set_theme(&name[..n]) {
                            puts("themes: Cyber Corporate Nautical Gamer Celestial\n");
                        }
                        puts("theme: "); puts(uis.theme_name()); puts("\n");
                        full = true;
                        last_s = u64::MAX;
                    }
                    repl::Action::SdInfo => match card.as_ref() {
                        Some(c) if c.emmc => {
                            puts("sd: this start's disk is the module's eMMC (`emmc`): "); put_u64(c.blocks); puts(" sectors, vault region at "); put_u64(vault_lba);
                            puts(if vault_rec.is_some() { ", record present\n" } else { ", no record\n" });
                        }
                        Some(c) => {
                            puts("sd: "); put_u64(c.blocks); puts(" sectors, vault region at "); put_u64(vault_lba);
                            puts(if vault_rec.is_some() { ", record present" } else { ", no record" });
                            let hz = sd::card_hz(sd::data_div());
                            if hz == 0 {
                                puts("; card clock as the boot loader set it (not known here)\n");
                            } else {
                                puts("; card clock ");
                                put_u64(hz / 1000);
                                puts(if sd::halved() { " kHz (halved after a transfer failed at its full rate)\n" } else { " kHz\n" });
                            }
                        }
                        None => puts("sd: no card initialised\n"),
                    },
                    repl::Action::SdRead(lba) => match card.as_ref() {
                        Some(c) => {
                            let mut b = [0u32; 128];
                            let (r, f) = exc::guarded(|| sd::read_block(c, lba, &mut b));
                            if let Some(f) = f { exc::report(&f); }
                            match r {
                                Ok(()) => {
                                    puts("sector "); put_u64(lba); puts(":\n");
                                    for row in 0..4 {
                                        puts("  ");
                                        for w in 0..4 { put_hex32(b[row * 4 + w]); puts(" "); }
                                        puts("\n");
                                    }
                                }
                                Err(e) => { puts("sd: "); puts(e.as_str()); puts("\n"); }
                            }
                        }
                        None => puts("sd: no card initialised\n"),
                    },
                    repl::Action::Vault => {
                        puts("vault: ");
                        puts(match uis.pin_state {
                            ui::PinState::Unset => "no PIN set",
                            ui::PinState::Confirm => "confirming a new PIN",
                            ui::PinState::Locked => "locked",
                            ui::PinState::Unlocked => "unlocked",
                            ui::PinState::Wrong => "locked (last try wrong)",
                        });
                        puts(if vault_rec.is_some() { ", record on card\n" } else { ", nothing on card\n" });
                    }
                    repl::Action::VaultReset => {
                        match (card.as_ref(), vault_lba) {
                            (Some(c), lba) if lba != 0 => match vault::erase(c, lba) {
                                Ok(()) => { vault_rec = None; uis.pin_state = ui::PinState::Unset; puts("vault: record erased\n"); }
                                Err(e) => { puts("vault: "); puts(e.as_str()); puts("\n"); }
                            },
                            _ => { uis.pin_state = ui::PinState::Unset; puts("vault: session PIN cleared\n"); }
                        }
                        full = true;
                        last_s = u64::MAX;
                    }
                    repl::Action::Run(line, n) => {
                        let text = core::str::from_utf8(&line[..n]).unwrap_or("");
                        let mut parts: [&str; 15] = [""; 15];
                        let np = proc::split_args(text, &mut parts);
                        let nm = if np > 0 { parts[0] } else { "" };
                        let args = &parts[1..np.max(1)];
                        puts("run "); puts(nm);
                        for a in args.iter() { puts(" "); puts(a); }
                        puts(":\n");
                        let t0 = time::cntpct();
                        let (r, f) = exc::guarded(|| proc::run(nm, args, card.as_ref()));
                        if let Some(f) = f { exc::report(&f); }
                        match r {
                            Ok(code) => { puts("exit code "); put_dec(code as u32); puts(" after "); put_u64(time::us_since(t0) / 1000); puts(" ms\n"); }
                            Err(e) => { puts("run: "); puts(e); puts("\n"); }
                        }
                    }
                    repl::Action::FsLs(path, n) => {
                        let p = core::str::from_utf8(&path[..n]).unwrap_or("/");
                        // `fs ls /media` and below: the sticks (media.rs)
                        let pb = p.as_bytes();
                        let media_path = if pb == b"/media" || pb == b"media" {
                            Some(&b""[..])
                        } else if pb.len() > 7 && &pb[..7] == b"/media/" {
                            Some(&pb[7..])
                        } else if pb.len() > 6 && &pb[..6] == b"media/" {
                            Some(&pb[6..])
                        } else {
                            None
                        };
                        if let Some(mp) = media_path {
                            if mp.is_empty() {
                                let mut any = false;
                                for i in 0..media::MAX_MEDIA {
                                    if let Some(v) = media::volume(i) {
                                        puts("  d usb");
                                        put_dec(i as u32 + 1);
                                        puts("  ");
                                        put_u64(v.bytes);
                                        puts("\n");
                                        any = true;
                                    }
                                }
                                if !any {
                                    puts("  (no media: a stick in a USB 2.0 port appears as usb1)\n");
                                }
                            } else {
                                match media::lookup(mp) {
                                    Some(d) if d.dir => {
                                        let mut k = 0u32;
                                        while let Some(e) = media::entry_at(&d, k) {
                                            puts(if e.node.dir { "  d " } else { "    " });
                                            put_bytes(&e.name[..e.len]);
                                            if !e.node.dir {
                                                puts("  ");
                                                put_u64(e.node.size);
                                            }
                                            puts("\n");
                                            k += 1;
                                        }
                                        if k == 0 {
                                            puts("  (empty)\n");
                                        }
                                    }
                                    Some(f) => {
                                        puts("  a file, ");
                                        put_u64(f.size);
                                        puts(" bytes\n");
                                    }
                                    None => puts("  not found\n"),
                                }
                            }
                        } else if !h3fs::mounted() {
                            puts("fs: image not mounted\n");
                        } else {
                            let mut i = 0usize;
                            let mut shown = 0;
                            while let Some(k) = h3fs::next_child(p, i) {
                                if let Some(e) = h3fs::entry(k) {
                                    puts("  ");
                                    puts(match e.kind { h3fs::Kind::Dir => "d ", h3fs::Kind::Symlink => "l ", _ => "  " });
                                    puts(h3fs::name_of(&e));
                                    if e.kind == h3fs::Kind::File { puts("  "); put_u64(e.size); }
                                    puts("\n");
                                }
                                i = k + 1;
                                shown += 1;
                                if shown >= 60 { puts("  ...\n"); break; }
                            }
                            // the overlay's own entries under this directory
                            let mut npb = [0u8; ramfs::PATH_MAX + 1];
                            let nl = ramfs::normalize(p, &mut npb);
                            let mut j = 0usize;
                            while let Some(k) = ramfs::next_child(&npb[..nl], j) {
                                if let Some(nd) = ramfs::node(k) {
                                    puts("  ");
                                    puts(if nd.kind == ramfs::Kind::Dir { "d " } else { "  " });
                                    puts(ramfs::name_of(k));
                                    if nd.kind == ramfs::Kind::File { puts("  "); put_u64(nd.size as u64); }
                                    puts("  (overlay)\n");
                                    shown += 1;
                                }
                                j = k + 1;
                            }
                            if shown == 0 { puts("  (empty or no such directory)\n"); }
                        }
                    }
                    repl::Action::FsCat(path, n) => {
                        let p = core::str::from_utf8(&path[..n]).unwrap_or("/");
                        // what was written since lies over the image
                        let mut npb = [0u8; ramfs::PATH_MAX + 1];
                        let nl = ramfs::normalize(p, &mut npb);
                        let over = ramfs::find(&npb[..nl]).and_then(|k| ramfs::node(k).map(|d| (k, d)));
                        match (card.as_ref(), h3fs::resolve(p, false)) {
                            _ if over.is_some() => match over {
                                Some((k, d)) if d.kind == ramfs::Kind::File => {
                                    let mut buf = [0u8; 2048];
                                    let got = ramfs::read(k, 0, &mut buf);
                                    puts(core::str::from_utf8(&buf[..got]).unwrap_or("(binary)"));
                                    puts(if ramfs::size(k) > 2048 { "\n...\n" } else { "\n" });
                                }
                                Some((_, d)) if d.kind == ramfs::Kind::Dir => puts("fs: a folder\n"),
                                _ => puts("fs: no such file\n"),
                            },
                            (Some(c), Some(e)) if e.kind == h3fs::Kind::File => {
                                let mut buf = [0u8; 2048];
                                match h3fs::read_range(c, &e, 0, &mut buf) {
                                    Ok(k) => { puts(core::str::from_utf8(&buf[..k]).unwrap_or("(binary)")); if e.size > 2048 { puts("\n..."); } puts("\n"); }
                                    Err(e) => { puts("fs: "); puts(e); puts("\n"); }
                                }
                            }
                            (None, _) => puts("fs: no card\n"),
                            _ => puts("fs: no such file on the image\n"),
                        }
                    }
                    repl::Action::FsSave => match card.as_ref() {
                        Some(c) if vault_lba != 0 => match overlay::save(c, vault_lba) {
                            Ok((n, b)) => { puts("overlay saved to the card: "); put_dec(n as u32); puts(" nodes, "); put_u64((b / 1024) as u64); puts(" KiB\n"); }
                            Err(e) => { puts("fs save: "); puts(e); puts("\n"); }
                        },
                        _ => puts("fs save: no card / no HOM3OS region\n"),
                    },
                    repl::Action::FsLoad => match card.as_ref() {
                        Some(c) if vault_lba != 0 => match overlay::load(c, vault_lba) {
                            Ok((n, b)) => { puts("overlay restored: "); put_dec(n as u32); puts(" nodes, "); put_u64((b / 1024) as u64); puts(" KiB\n"); }
                            Err(e) => { puts("fs load: "); puts(e); puts("\n"); }
                        },
                        _ => puts("fs load: no card / no HOM3OS region\n"),
                    },
                    repl::Action::FsDrop => match card.as_ref() {
                        Some(c) if vault_lba != 0 => match overlay::drop(c, vault_lba) {
                            Ok(()) => puts("overlay snapshot erased; nothing is saved until the next boot, which starts fresh from the image (`reboot`)\n"),
                            Err(e) => { puts("fs drop: "); puts(e); puts("\n"); }
                        },
                        _ => puts("fs drop: no card / no HOM3OS region\n"),
                    },
                    repl::Action::Recv(path, n, bytes) => {
                        let p = core::str::from_utf8(&path[..n]).unwrap_or("");
                        puts("recv: ready for "); put_u64(bytes); puts(" bytes -> "); puts(p); puts(" (paste now)\n");
                        let mut next = || getb();
                        match overlay::recv(p, bytes as usize, &mut next) {
                            Ok((got, h)) => {
                                puts("\nrecv: "); put_u64(got as u64); puts(" bytes stored in the overlay, sha256 ");
                                for x in h.iter() { put_hex8(*x); }
                                puts("\n(`fs save` keeps it across reboots)\n");
                            }
                            Err(e) => { puts("\n"); puts(e); puts("\n"); }
                        }
                    }
                    repl::Action::Cores => match tree.as_ref() {
                        Some(f) => smp::cores_test(f, hvc, el_n),
                        None => puts("cores: no device tree\n"),
                    },
                    repl::Action::Date => {
                        let f = time::cntfrq().max(1);
                        let w = rtc::wall_offset();
                        if w == 0 {
                            puts("date: not known (build date in use); `date set YYYY-MM-DD HH:MM:SS` sets it (UTC)\n");
                        } else {
                            let mut b = [0u8; 19];
                            let n = rtc::format(w + time::cntpct() / f, &mut b);
                            puts(core::str::from_utf8(&b[..n]).unwrap_or("?"));
                            puts(" UTC (");
                            puts(match rtc::source() {
                                rtc::SRC_CHIP => "from the clock chip",
                                rtc::SRC_SET => "set by hand; no clock chip to keep it",
                                _ => "build date",
                            });
                            puts(")\n");
                        }
                    }
                    repl::Action::DateSet(line, n) => match rtc::parse(&line[..n]) {
                        None => puts("date set: use YYYY-MM-DD HH:MM:SS (UTC)\n"),
                        Some(t) => match rtc::set(t) {
                            Ok(()) => puts("date: set, and written to the clock chip\n"),
                            Err(e) => {
                                puts("date: ");
                                puts(e);
                                puts("\n");
                            }
                        },
                    },
                    repl::Action::Desk(line, n) => {
                        desk::show(0, b"/ui/");
                        if desk::open(&line[..n]) {
                            puts("desk: opening ");
                            puts(core::str::from_utf8(&line[..n]).unwrap_or("?"));
                            puts(" on the DESK tab\n");
                        } else {
                            puts("desk: busy (a screen is loading) or bad path\n");
                        }
                        tab = 0;
                        full = true;
                        last_s = u64::MAX;
                    }
                    repl::Action::Trace(on) => {
                        syscall::set_trace(on);
                        puts(if on { "trace: failing system calls are printed ([sys] nr N -> -errno)\n" } else { "trace: off\n" });
                    }
                    repl::Action::FsStat => {
                        let (h, m) = bcache::stats();
                        puts("image: "); put_dec(h3fs::count() as u32); puts(" entries   card cache: "); put_u64(h); puts(" hits "); put_u64(m); puts(" misses\n");
                        puts("overlay: "); put_dec(ramfs::node_count() as u32); puts(" nodes, "); put_u64((ramfs::bytes_used() / 1024) as u64); puts(" KiB of "); put_u64((ramfs::arena_bytes() / 1024 / 1024) as u64); puts(" MB\n");
                        let (saves, last_ms, took, err) = overlay::save_stats();
                        puts("saving: "); put_dec(saves); puts(" saves this boot");
                        if saves > 0 { puts(", last "); put_u64((time::uptime_ms_raw().saturating_sub(last_ms)) / 1000); puts(" s ago, took "); put_u64(took); puts(" ms"); }
                        puts(if overlay::unsaved() { "; unsaved changes" } else { "; everything saved" });
                        let (fast, slow) = overlay::write_stats();
                        if fast + slow > 0 { puts("; card writes: "); put_u64(fast); puts(" multi-sector chunks verified, "); put_u64(slow); puts(" fell back to single-sector"); }
                        if !err.is_empty() { puts("; last error: "); puts(err); }
                        puts("\n");
                        puts("console: "); put_dec(rx_overruns()); puts(if rx_stormed() { " receive overruns; its interrupt is off (it asked without end), the line is read by asking" } else { " receive overruns" });
                        puts(rx_left());
                        puts("\n");
                        let (pool_mb, brk_mb, refusals) = syscall::pool_stats();
                        puts("program memory: heap "); put_u64(brk_mb as u64); puts(" MB, mappings "); put_u64(pool_mb as u64); puts(" MB, refused "); put_dec(refusals as u32); puts("\n");
                        let (ns, nl, nc) = net::stats();
                        puts("sockets: "); put_dec(ns as u32); puts(" ("); put_dec(nl as u32); puts(" listening), channels "); put_dec(nc as u32); puts("\n");
                    }
                    repl::Action::Start(line, n) => {
                        app_unwanted();
                        let text = core::str::from_utf8(&line[..n]).unwrap_or("");
                        match proc::start_background(text) {
                            Ok(slot) => { puts("started in the background (thread "); put_dec(slot as u32); puts(")\n"); }
                            Err(e) => { puts("start: "); puts(e); puts("\n"); }
                        }
                    }
                    repl::Action::App => {
                        match card.as_ref().and_then(|c| app_command(c)) {
                            Some((line, n)) => {
                                let cmd = core::str::from_utf8(&line[..n]).unwrap_or("");
                                puts("app: "); puts(cmd); puts("\n");
                                match proc::start_background(cmd) {
                                    Ok(_) => {
                                        app_started(time::uptime_ms_raw());
                                        puts("app server starting (`http /` once it is up, `kill` to stop)\n");
                                    }
                                    Err(e) => { puts("app: "); puts(e); puts("\n"); }
                                }
                            }
                            None => puts("app: no /etc/hom3os/app in the program image\n"),
                        }
                    }
                    repl::Action::Kill => {
                        app_unwanted();
                        if proc::running() {
                            proc::request_exit(137);
                            puts("kill: exit requested (the program ends at its next system call)\n");
                        } else {
                            puts("kill: nothing running\n");
                        }
                    }
                    repl::Action::Http(line, n) => {
                        let p = core::str::from_utf8(&line[..n]).unwrap_or("/");
                        let mut buf = [0u8; 4096];
                        let t0 = time::cntpct();
                        match net::http_get(8000, p, &mut buf, 5000) {
                            Ok(k) => {
                                puts(core::str::from_utf8(&buf[..k]).unwrap_or("(non-text response)"));
                                puts("\n[");
                                put_dec(k as u32);
                                puts(" bytes in ");
                                put_u64(time::us_since(t0) / 1000);
                                puts(" ms]\n");
                            }
                            Err(e) => { puts("http: "); puts(e); puts("\n"); }
                        }
                    }
                    repl::Action::Net => {
                        net::list();
                        if proc::running() { puts("program running for "); put_u64(proc::uptime_s()); puts(" s\n"); }
                    }
                    repl::Action::Py(line, n) => {
                        let text = core::str::from_utf8(&line[..n]).unwrap_or("");
                        let mut args: [&str; 15] = [""; 15];
                        let na = proc::split_args(text, &mut args);
                        let t0 = time::cntpct();
                        let (r, f) = exc::guarded(|| proc::run("/usr/bin/python3", &args[..na], card.as_ref()));
                        if let Some(f) = f { exc::report(&f); }
                        match r {
                            Ok(code) => { puts("exit code "); put_dec(code as u32); puts(" after "); put_u64(time::us_since(t0) / 1000); puts(" ms\n"); }
                            Err(e) => { puts("py: "); puts(e); puts("\n"); }
                        }
                    }
                    repl::Action::Store => match card.as_ref() {
                        Some(c) => {
                            let mut all = [store::Entry { name: [0; 64], name_len: 0, lba: 0, size: 0, sha: [0; 32] }; store::SLOTS];
                            match store::list(c, &mut all) {
                                Ok(n) => {
                                    puts("program store at sector "); put_u64(store::base()); puts(": "); put_dec(n as u32); puts(" file(s)\n");
                                    for e in all.iter().take(n) {
                                        puts("  "); puts(core::str::from_utf8(&e.name[..e.name_len]).unwrap_or("?"));
                                        puts("  "); put_u64(e.size); puts(" bytes at sector "); put_u64(e.lba); puts("\n");
                                    }
                                }
                                Err(e) => { puts("store: "); puts(e.as_str()); puts("\n"); }
                            }
                        }
                        None => puts("store: no card\n"),
                    },
                    repl::Action::Fan(_) | repl::Action::FanAuto if !fan::wired() => {
                        puts("fan: this board has no fan header wired to HOM3OS (`temp` shows the sensors and the limits)\n");
                    }
                    repl::Action::Fan(p) => {
                        thermal::manual(Some(p));
                        fan::set(p);
                        puts("fan: "); put_dec(fan::level() as u32); puts(if p == 0 { "% (off, pin low)\n" } else { "%\n" });
                    }
                    repl::Action::FanAuto => {
                        thermal::manual(None);
                        puts("fan: automatic, now ");
                        put_dec(fan::level() as u32);
                        puts("%\n");
                    }
                    repl::Action::Temp => thermal::report(),
                    repl::Action::Random => random::again(),
                    repl::Action::About => puts(words::ABOUT),
                    repl::Action::Emmc => {
                        let (_, f) = exc::guarded(|| emmc::command());
                        if f.is_some() {
                            puts("emmc: the controller faulted when read\n");
                        }
                    }
                    repl::Action::EmmcRun(what) => {
                        emmc_run(canvas.as_ref(), &uis, card.as_ref(), vault_lba, what);
                        full = true;
                        last_s = u64::MAX;
                        saver_on = false; // its last step off the screen, the screensaver's sky with it
                        idle_from_ms = clock.uptime_ms();
                    }
                    repl::Action::Update(check) => {
                        stick_run(canvas.as_ref(), &uis, card.as_ref(), vault_lba, if check { 0 } else { 1 });
                        full = true;
                        last_s = u64::MAX;
                        saver_on = false; // its last step off the screen, the screensaver's sky with it
                        idle_from_ms = clock.uptime_ms();
                    }
                    repl::Action::Backup => {
                        stick_run(canvas.as_ref(), &uis, card.as_ref(), vault_lba, 2);
                        full = true;
                        last_s = u64::MAX;
                        saver_on = false; // its last step off the screen, the screensaver's sky with it
                        idle_from_ms = clock.uptime_ms();
                    }
                    repl::Action::Mesh => mesh::report(),
                    repl::Action::MeshSend(text, n) => mesh::send_text(&text[..n]),
                    repl::Action::Gospel => puts(words::GOSPEL),
                    repl::Action::Verse => {
                        let day = (rtc::wall_offset() + time::uptime_ms_raw() / 1000) / 86_400;
                        puts(words::VERSES[(day as usize) % words::VERSES.len()]);
                    }
                    repl::Action::Chime => {
                        // the HOM3 sound, shaped like the mark (. - .): a tone, a higher tone, back
                        for &(hz, ms) in [(523u32, 150u32), (784, 400), (523, 150)].iter() {
                            if audio::tone(hz, ms, 6000).is_err() {
                                puts("chime: the sound output is not running\n");
                                break;
                            }
                        }
                    }
                    repl::Action::Security => {
                        puts("security, as HOM3OS stands now:\n");
                        puts(match uis.pin_state {
                            ui::PinState::Unset => "  PIN gate at start: no PIN set (the VAULT tab sets one)\n",
                            ui::PinState::Locked | ui::PinState::Wrong => "  PIN gate at start: set; now locked (the app is hidden until the PIN)\n",
                            _ => "  PIN gate at start: set; now unlocked\n",
                        });
                        puts("  serial console: open to anyone with the cable; it can read and write any\n    register (rd, wr): development access, gated later\n");
                        puts("  network: none in HOM3OS (no Ethernet or Wi-Fi driver); programs reach\n    the app over loopback only\n");
                        let mut ls = [(0u16, 0u16); 16];
                        let n = net::listening(&mut ls);
                        puts("  listening, loopback only: ");
                        if n == 0 {
                            puts("nothing");
                        }
                        for &(fam, port) in ls[..n].iter() {
                            put_dec(port as u32);
                            puts(if fam == 10 { "/v6 " } else { " " });
                        }
                        puts("\n");
                        puts(if hv::running() { "  HOM3 Linux inside HOM3OS: running; its own memory, its own partition of the\n    card (the rest reads as zeros, refuses writes) and a console: no network,\n    no panel, no USB\n" } else { "  HOM3 Linux inside HOM3OS: not running (when it runs: its own memory and\n    its own partition of the card only)\n" });
                        if hv::running() {
                            let (zeros, refused) = vblk::confined_counts();
                            puts("    its disk so far: ");
                            put_dec(zeros);
                            puts(" sectors outside its partition read as zeros, ");
                            put_dec(refused);
                            puts(" writes there refused\n");
                        }
                        puts("  the app: it can hand HOM3OS only its own memory (checked on every call)\n");
                        puts("  updates: written from HOM3 Linux, not signed yet (signing is built and set aside)\n");
                    }
                    repl::Action::Cpu => cpufreq::report(),
                    repl::Action::Ps => sched::ps(),
                    repl::Action::Irq => {
                        let c = gic::counts();
                        puts("irqs: timer "); put_dec(c[0]);
                        puts("  sgi "); put_dec(c[1]);
                        puts("  i2s0 "); put_dec(c[2]);
                        puts("  other "); put_dec(c[3]);
                        let (ai, au, queued, running) = audio::stats();
                        puts("\naudio: fifo irqs "); put_dec(ai);
                        puts("  underruns "); put_dec(au);
                        puts("  ring frames "); put_dec(queued);
                        puts(if running { "  running\n" } else { "  stopped\n" });
                    }
                    repl::Action::Gic => gic::dump(),
                    repl::Action::Snd(mode) => {
                        let have_audio = staged.as_ref().map(|s| s.audio).unwrap_or(false);
                        if !have_audio {
                            puts("snd: audio not up\n");
                        } else if mode == 0 && sched::enabled() {
                            audio::launch_async();
                            puts("launch sound queued (UI keeps running); `snd a` / `snd b` play it blocking\n");
                        } else {
                            audio::stop_async();
                            audio::start();
                            match audio::launch_fmt(mode != 2) {
                                Ok(us) => { puts("launch sound "); put_dec((us / 1000) as u32); puts(" ms, format "); puts(if mode == 2 { "one word per channel\n" } else { "packed L|R\n" }); }
                                Err(e) => { puts("snd: "); puts(e); puts("\n"); }
                            }
                            audio::stop();
                        }
                    }
                    repl::Action::GicAck => match gic::poll_once() {
                        Some(id) => { puts("acknowledged INTID "); put_dec(id); puts("\n"); }
                        None => puts("nothing pending at the CPU interface (IAR = 1023)\n"),
                    },
                    repl::Action::GicSgi => {
                        let (pend, took) = gic::sgi_test();
                        puts("SGI 0 to self: pending "); puts(if pend { "yes" } else { "no" });
                        puts(", exception entries +"); put_dec(took); puts("\n");
                    }
                    repl::Action::HdmiForce(port) => {
                        if let Some(st) = staged.as_mut() {
                            stages::hdmi_again(st, fb2_start, fb2_end - fb2_start, Some(port));
                            full = true;
                            last_s = u64::MAX;
                        } else {
                            puts("hdmi: its stages did not run (safe mode?)\n");
                        }
                    }
                    repl::Action::Hdmi => {
                        if let Some(st) = staged.as_mut() {
                            stages::hdmi_again(st, fb2_start, fb2_end - fb2_start, None);
                            full = true;
                            last_s = u64::MAX;
                        } else {
                            puts("hdmi: its stages did not run (safe mode?)\n");
                        }
                    }
                    repl::Action::HdmiDump => {
                        if rk3588 {
                            let (_, f) = exc::guarded(|| {
                                for p in hdmi::ports().iter() {
                                    puts("  -- hdmi"); put_dec(p.id as u32); puts("\n");
                                    hdmi::dump(p);
                                    hdptx::dump(p.phy);
                                    if hdptx::status(p.phy) & (1 << 3) != 0 {
                                        hdmi::dump_link(p);
                                    } else {
                                        puts("    (PHY not locked: link registers not read)\n");
                                    }
                                }
                            });
                            if let Some(f) = f { exc::report(&f); }
                        } else {
                            puts("hdmi: not an RK3588\n");
                        }
                    }
                    repl::Action::Hpd => {
                        let v = hdmi::hpd_raw();
                        puts("SYS_GRF SOC_STATUS1 = "); put_hex32(v);
                        puts("  hdmi0 hot-plug "); puts(if v & (1 << 16) != 0 { "HIGH" } else { "low" });
                        puts("  hdmi1 "); puts(if v & (1 << 24) != 0 { "HIGH" } else { "low" }); puts("\n");
                        puts("hot-plug pins as plain inputs (1 = a sink pulls the line up):\n");
                        stages::hpd_matrix();
                    }
                    repl::Action::Rd(a) => {
                        let (v, f) = exc::guarded(|| mmio::rd(a as usize));
                        puts("["); put_hex(a); puts("] = "); put_hex32(v); puts("\n");
                        if let Some(f) = f { exc::report(&f); }
                    }
                    // a pin nothing may drive (board::HELD): not by its registers
                    // either
                    repl::Action::Wr(a, v) if rk3588::raw_breaks(a as usize, v).is_some() => {
                        puts("wr: not written: ");
                        puts(rk3588::raw_breaks(a as usize, v).unwrap_or(""));
                        puts("\n");
                    }
                    repl::Action::Wr(a, v) => {
                        let (rb, f) = exc::guarded(|| { mmio::wr(a as usize, v); mmio::rd(a as usize) });
                        puts("["); put_hex(a); puts("] <- "); put_hex32(v); puts("  readback "); put_hex32(rb); puts("\n");
                        if let Some(f) = f { exc::report(&f); }
                    }
                    repl::Action::Gpio(b, p, 0 | 1) if rk3588::held(b, p).is_some() => {
                        puts("gpio: not driven: ");
                        puts(rk3588::held(b, p).map_or("", |h| h.why));
                        puts("\n");
                    }
                    repl::Action::Gpio(b, p, st) => {
                        let base = rk3588::gpio_base(b);
                        let (lvl, f) = exc::guarded(|| {
                            rk3588::iomux(b, p, 0);
                            match st {
                                0 | 1 => { rk3588::gpio_set(base, p, st == 1); rk3588::gpio_output(base, p); }
                                _ => rk3588::gpio_input(base, p),
                            }
                            rk3588::gpio_level(base, p)
                        });
                        puts("gpio"); put_dec(b); puts(" pin "); put_dec(p);
                        puts(if st == 2 { " input, level " } else { " output, level " }); put_dec(lvl); puts("\n");
                        if let Some(f) = f { exc::report(&f); }
                    }
                    repl::Action::I2cRd(a, reg) => {
                        match staged.as_ref().and_then(|st| st.bus.as_ref()) {
                            Some(bus) => {
                                let mut b = [0u8; 1];
                                match bus.write_read(a, &[reg], &mut b) {
                                    Ok(()) => { puts("i2c "); put_hex32(a as u32); puts(" reg "); put_hex32(reg as u32); puts(" = "); put_hex32(b[0] as u32); puts("\n"); }
                                    Err(e) => { puts("i2c: "); puts(e.as_str()); puts("\n"); }
                                }
                            }
                            None => puts("i2c: bus not up\n"),
                        }
                    }
                    repl::Action::I2cWr(a, reg, v) => {
                        match staged.as_ref().and_then(|st| st.bus.as_ref()) {
                            Some(bus) => match bus.write(a, &[reg, v]) {
                                Ok(()) => puts("ok\n"),
                                Err(e) => { puts("i2c: "); puts(e.as_str()); puts("\n"); }
                            },
                            None => puts("i2c: bus not up\n"),
                        }
                    }
                    repl::Action::Led(on) => {
                        // the board's status light (board.rs), active high
                        match board::LED {
                            Some(led) => {
                                let (base, pin) = led.line;
                                rk3588::iomux(led.bank, pin, 0);
                                rk3588::gpio_set(base, pin, on);
                                rk3588::gpio_output(base, pin);
                                puts(led.name);
                                puts(if on { " on\n" } else { " off\n" });
                            }
                            None => puts("led: this board has no status light wired to HOM3OS\n"),
                        }
                    }
                    repl::Action::Touch => {
                        match staged.as_ref().and_then(|st| st.touch.as_ref()) {
                            Some(tc) => {
                                puts("GT9271 fw "); put_dec(tc.version as u32);
                                puts(" raw "); put_dec(tc.x_max as u32); puts("x"); put_dec(tc.y_max as u32);
                                puts(" touches "); put_dec(tc.max_touch as u32);
                                match last_touch {
                                    Some(p) => { puts("  last tap "); put_dec(p.x); puts(","); put_dec(p.y); }
                                    None => puts("  no tap yet"),
                                }
                                puts("\n");
                            }
                            None => puts("touch: controller not up\n"),
                        }
                    }
                    repl::Action::Disp => {
                        if rk3588 { display::status(); } else { puts("disp: not an RK3588\n"); }
                    }
                    repl::Action::Uptime => {
                        put_dec((clock.uptime_ms() / 1000) as u32); puts("s\n");
                    }
                    repl::Action::Tab(i) => { tab = i; full = true; last_s = u64::MAX; }
                    repl::Action::Redraw => { full = true; last_s = u64::MAX; }
                    repl::Action::Reboot => power_down(canvas.as_ref(), &uis, card.as_ref(), vault_lba, hvc, true),
                    repl::Action::Linux | repl::Action::LinuxPanel | repl::Action::LinuxMonitor => {
                        if whole_linux_here() {
                            linux::want(match act {
                                repl::Action::LinuxPanel => linux::MODE_RUNNING,
                                repl::Action::LinuxMonitor => linux::MODE_MONITOR,
                                _ => linux::MODE_PANEL,
                            });
                            if let Some(st) = staged.as_mut() {
                                stages::hdmi_off(st);
                            }
                            start_linux(canvas.as_ref(), &uis, card.as_ref(), linux_found.as_ref(), vault_lba, hvc, &boot_mem[..boot_mem_n])
                        }
                    }
                    repl::Action::LinuxDesktop(want) => {
                        if let Some(k) = want {
                            linux::set_kde(k);
                        }
                        puts("linux desktop: ");
                        puts(if linux::kde() { "KDE Plasma" } else { "GNOME" });
                        puts(if linux::has_kde() { " for HOM3 Linux's next start (`linux desktop kde` / `gnome`, or BOOT)\n" } else { " (KDE Plasma is not installed in HOM3 Linux)\n" });
                        full = true;
                        last_s = u64::MAX;
                    }
                    // a panel that is asked for, its touch side silent: the
                    // glass lit all the same
                    repl::Action::PanelOn => {
                        if canvas.is_none() || !panel_by_hand() {
                            puts(if board::panel().is_some() { "panel on: it is on already\n" } else { "panel on: for a board whose panel is asked for, when a start found none plugged in\n" });
                        } else {
                            MAIN_AWAY.store(true, core::sync::atomic::Ordering::Relaxed);
                            let _ = display::bring_up(fb_start, fb_end - fb_start);
                            puts("panel on: lit = the panel works and its touch side does not; dark = `reboot` takes HOM3OS back to the monitor alone\n");
                            MAIN_AWAY.store(false, core::sync::atomic::Ordering::Relaxed);
                            full = true;
                            last_s = u64::MAX;
                        }
                    }
                    repl::Action::PanelHold(n) => {
                        let hom3os_shows = (!screen::owned() || screen::suspended()) && !screen::vm_shown();
                        if !rk3588 || canvas.is_none() {
                            puts("panel hold: no panel here\n");
                        } else if !hom3os_shows {
                            puts("panel hold: with HOM3OS's own screens showing (swipe down from the top band first)\n");
                        } else {
                            MAIN_AWAY.store(true, core::sync::atomic::Ordering::Relaxed);
                            display::hold_test(fb_start, fb_end - fb_start, n);
                            MAIN_AWAY.store(false, core::sync::atomic::Ordering::Relaxed);
                            full = true;
                            last_s = u64::MAX;
                        }
                    }
                    repl::Action::Vm => match card.as_ref() {
                        // the load runs on a little core: the band keeps answering meanwhile
                        Some(c) => hv::start_terminal(c),
                        None => puts("vm: no card: the guest's kernel lives on it\n"),
                    },
                    repl::Action::VmShell => match card.as_ref() {
                        Some(c) => hv::start_async(c, true),
                        None => puts("vm: no card: the guest's kernel lives on it\n"),
                    },
                    repl::Action::VmStop => hv::request_stop(),
                    repl::Action::VmInfo => {
                        hv::info();
                        if hv::running() {
                            vusb::info();
                        }
                    }
                    repl::Action::VmCpus(n) => hv::set_cpus(n as usize),
                    repl::Action::VmUsb(n, how) => {
                        if n == 0 {
                            vusb::say();
                        } else {
                            puts("vm usb: ");
                            puts(vusb::toggle(n as usize, how));
                            puts("\n");
                            full = true;
                            last_s = u64::MAX;
                        }
                    }
                    repl::Action::VmShow => hv::show_now(),
                    // `vm screen`: its screen when it runs; with no guest yet it starts one
                    // in window mode (the panel switches at its first frame); `vm window` too
                    repl::Action::VmScreen if hv::running() => hv::show_screen(),
                    repl::Action::VmScreen | repl::Action::VmWindow => match card.as_ref() {
                        Some(c) => hv::start_window(c),
                        None => puts("vm: no card: the guest's kernel lives on it\n"),
                    },
                    repl::Action::VmBack => hv::hide_screen(),
                    repl::Action::Monitor(w) => monitor_choice(w.unwrap_or(!hdmiout::following())),
                    repl::Action::Shutdown => power_down(canvas.as_ref(), &uis, card.as_ref(), vault_lba, hvc, false),
                    repl::Action::Boot(k) => boot_cmd(k, card.as_ref()),
                    repl::Action::Unknown => puts("? (help)\n"),
                    repl::Action::None => {}
                }
                puts("> ");
            }
        }

        if gic::polled() {
            gic::poll_service();
        }
        // idle: with threads live, sleep a tick when nothing happened in the
        // last iteration (the idle thread executes wfi; one core at full
        // clock 100 % of the time is most of the board's heat)
        if sched::enabled() && !busy && clock.uptime_ms().saturating_sub(last_input_ms) > 20 {
            sched::sleep_ms(1);
        }
        busy = false;
        // an on-screen command finished executing: show its output
        if inj_len > 0 && inj_pos >= inj_len {
            inj_len = 0;
            inj_pos = 0;
            full = true;
            last_s = u64::MAX;
        }
        // touch: poll the controller every 20 ms; act on finger-down edges
        let now_ms = clock.uptime_ms();
        MAIN_BEAT.store(time::uptime_ms_raw(), core::sync::atomic::Ordering::Relaxed); // the loop came round
        // the PIN gate follows the vault's lock (closed at start when a PIN is set)
        if uis.pin_state == ui::PinState::Unlocked {
            welcome = false;
        }
        let want_gate = matches!(uis.pin_state, ui::PinState::Locked | ui::PinState::Wrong)
            || (welcome && matches!(uis.pin_state, ui::PinState::Unset | ui::PinState::Confirm));
        if want_gate != screen::gated() {
            screen::set_gate(want_gate);
            if want_gate {
                tab = 2;
                uis.tab = 2;
            }
            full = true;
        }
        // HDMI: a monitor may arrive after boot; when a hot-plug line rises
        // and no output is up, bring that link up (the same stages as at boot)
        if now_ms >= next_hpd_ms {
            next_hpd_ms = now_ms + 500;
            if let Some(st) = staged.as_mut() {
                let raw = hdmi::hpd_raw();
                let plugged = raw & hdmi::hpd_mask() != 0;
                // one bring-up per plug-in (hdmi_port marks it, success or not)
                if plugged && st.hdmi_port == 0xFF && canvas.is_some() && stage_opts.hdmi {
                    puts("hot-plug: monitor detected, bringing HDMI up\n");
                    stages::hdmi_again(st, fb2_start, fb2_end - fb2_start, None);
                    full = true;
                    last_s = u64::MAX;
                    puts("> ");
                } else if !plugged && st.hdmi_port != 0xFF {
                    puts("hot-plug: monitor removed\n> ");
                    stages::hdmi_off(st);
                }
            }
        }
        // temperature: once a second; the fan follows it, and a sustained
        // critical reading saves and powers off
        if now_ms >= next_thermal_ms {
            next_thermal_ms = now_ms + 1000;
            hdmiout::check_idle(now_ms);
            // the program owns the panel and has shown nothing for 5 s: where
            // each of its threads is, once, then every 30 s while it lasts
            if screen::showing() && proc::running() {
                let last = screen::last_present_ms();
                if last != 0 && now_ms.saturating_sub(last) >= 5000 && screen::touches_since_present() >= 2 && now_ms.saturating_sub(stuck_reported_ms) >= 30_000 {
                    stuck_reported_ms = now_ms;
                    puts("screen: the program owns the panel, has presented nothing for ");
                    put_u64(now_ms.saturating_sub(last) / 1000);
                    puts(" s and was touched ");
                    put_u64(screen::touches_since_present());
                    puts(" times meanwhile; its threads:\n");
                    sched::ps_program();
                    puts("    (tap HOM3 for HOM3OS's screens; `ps` on the TERM tab repeats this)\n");
                } else if now_ms.saturating_sub(last) < 5000 {
                    stuck_reported_ms = 0;
                }
            }
            if let thermal::Tick::Overheat(mc) = thermal::tick() {
                puts("over-temperature: ");
                thermal::put_mc(mc);
                puts(" for 3 s; saving and powering off\n");
                power_down(canvas.as_ref(), &uis, card.as_ref(), vault_lba, hvc, false);
            }
            cpufreq::tick(thermal::hottest_mc());
        }
        // TERM shows the live log: repaint when it grew (rate-limited)
        let lc = ui::log_count();
        if uis.tab == 3 && lc != last_log && now_ms >= next_term_paint {
            last_log = lc;
            next_term_paint = now_ms + 150;
            full = true;
            last_s = u64::MAX;
        }
        // A program holds the panel (screen.rs): touch goes to it, the shell
        // stays off the panel; when the program ends the shell takes it back.
        screen::tick();
        if screen::owned() && !proc::running() {
            screen::release();
        }
        if hdmiout::owned() && !proc::running() {
            hdmiout::release();
        }
        app_supervise(card.as_ref(), now_ms);
        if screen::take_repaint() {
            finger = false;
            full = true;
            last_s = u64::MAX;
        }
        // a virtual machine's mouse, keyboard and monitor
        if board::VM {
            virtio::poll_inputs();
            virt::service(now_ms);
        }
        if now_ms >= next_chance_ms {
            next_chance_ms = now_ms + 60_000;
            random::minute();
        }
        // USB keyboards and mice: their reports, and the ports every half
        // second, whichever screen is up. With a program's page up its keys
        // and pointer reach it as events (usb.rs -> screen.rs); with
        // HOM3OS's own screens up the keys queue for them (take_ui_key
        // below). Polled only for HOM3OS's screens before, which kept every
        // key from the app and missed plugs while it showed.
        if now_ms >= next_usb_ms {
            next_usb_ms = now_ms + 20;
            usb::poll();
            mesh::tick(now_ms);
        }
        // the guest's disk requests (vblk.rs): the card work on this core
        if let Some(c) = card.as_ref() {
            if !vblk::has_worker() {
                vblk::tick(c); // no thread was free for the guest's disk: served here
            }
        }
        vinput::tick(); // the guest's keyboard, mouse and touch events
        hv::tick(); // a stopped guest's screen comes down
        vusb::tick(); // and its USB devices come back to HOM3OS
        if screen::splash_paint_take() {
            // HOM3 Linux's view before its login is drawn: HOM3's mark, not its boot text
            if let Some(cv) = canvas.as_ref() {
                ui::linux_splash(cv, &uis);
            }
        }
        if screen::showing() {
            if now_ms >= next_touch_ms {
                next_touch_ms = now_ms + 8;
                if let Some(st) = staged.as_ref() {
                    if let (Some(bus), Some(tc)) = (st.bus.as_ref(), st.touch.as_ref()) {
                        let mut pts = [touch::Point { x: 0, y: 0, id: 0 }; touch::MAX_CONTACTS];
                        if let Ok(Some(n)) = touch::poll_all(bus, tc, &mut pts) {
                            // The system band: a touch that starts in the top SYSTEM_BAND
                            // px is HOM3OS's, never the program's; dragged SYSTEM_SWIPE px
                            // down it brings HOM3OS back while the program keeps its
                            // screen (tapping HOM3 returns to it).
                            let mut forward = true;
                            if app_swallow {
                                // the finger that swiped back into the program: not its touch
                                forward = false;
                                if n == 0 {
                                    app_swallow = false;
                                }
                            } else if let Some(y0) = edge {
                                forward = false;
                                if n == 0 {
                                    // a tap on the band (lifted there): HOM3OS, finger already up
                                    edge = None;
                                    screen::suspend();
                                    puts("screen: HOM3OS shows; the app keeps running (swipe down from the top band, or tap HOM3, to go back)\n");
                                } else if pts[0].y >= y0 + SYSTEM_SWIPE {
                                    edge = None;
                                    swallow = true;
                                    screen::suspend();
                                    puts("screen: HOM3OS shows; the app keeps running (swipe down from the top band, or tap HOM3, to go back)\n");
                                }
                            } else if n == 1 && fingers_prev == 0 && pts[0].y < SYSTEM_BAND {
                                edge = Some(pts[0].y);
                                forward = false;
                            }
                            fingers_prev = n;
                            if forward {
                                screen::touch_report(&pts[..n]);
                            }
                        }
                    }
                }
            }
        } else if screen::vm_shown() {
            // the guest's screen is up: a tap on the band brings HOM3OS's
            // screens back; the rest of the panel is the guest's touch screen
            // (vinput.rs), and its keys and mouse go there too (screen.rs,
            // usb.rs), so nothing else reaches HOM3OS's hidden screens
            if now_ms >= next_touch_ms || touch::irq_take_flag() {
                next_touch_ms = now_ms + 20;
                while usb::take_ui_key().is_some() {}
                let _ = usb::pointer_event();
                if let Some(st) = staged.as_ref() {
                    if let (Some(bus), Some(tc)) = (st.bus.as_ref(), st.touch.as_ref()) {
                        // the band as on the program's screen: a tap on it, or a
                        // drag of SYSTEM_SWIPE px down from it, brings HOM3OS
                        let mut up = false;
                        let mut held = false;
                        match touch::poll(bus, tc) {
                            Ok(touch::Ev::Down(p)) => match vm_edge {
                                // a finger that started below the band is the guest's, wherever it goes
                                None if vm_finger || p.y >= SYSTEM_BAND => {
                                    vm_finger = true;
                                    vinput::touch(Some((p.x, p.y)));
                                }
                                None => vm_edge = Some(p.y),
                                Some(y0) if p.y >= y0 + SYSTEM_SWIPE => {
                                    up = true;
                                    held = true; // a swipe: the finger is still down
                                }
                                _ => {}
                            },
                            Ok(touch::Ev::Up) => {
                                if vm_finger {
                                    vm_finger = false;
                                    vinput::touch(None);
                                } else if vm_edge.is_some() {
                                    up = true; // a tap on the band
                                }
                                vm_edge = None;
                            }
                            _ => {}
                        }
                        if up {
                            vm_edge = None;
                            vm_finger = false;
                            screen::hide_vm();
                            full = true;
                            swallow = held; // the swiping finger's rest is not HOM3OS's tap
                            puts("screen: HOM3OS shows; the guest keeps running (swipe down from the top band, or `vm screen`, to go back)\n");
                        }
                    }
                }
            }
        } else if now_ms >= next_touch_ms || touch::irq_take_flag() {
            next_touch_ms = now_ms + 20;
            // a tab asked for elsewhere (hv.rs: TERM for HOM3 Linux's console)
            let want = ui::WANT_TAB.swap(usize::MAX, core::sync::atomic::Ordering::AcqRel);
            if want != usize::MAX && !screen::gated() {
                tab = want;
                uis.tab = want;
                full = true;
                last_s = u64::MAX;
            }
            // the screensaver: any key or mouse movement wakes it and does nothing else;
            // on HOM3OS's own screens it starts after stars::IDLE_MS without input
            let moved = usb::pointer_moved();
            if moved {
                idle_from_ms = now_ms; // the mouse is input as a touch is
            }
            if saver_on {
                let mut any = moved;
                while usb::take_ui_key().is_some() {
                    any = true;
                }
                let pe = usb::pointer_event();
                if any || pe.is_some() {
                    saver_on = false;
                    full = true;
                    last_s = u64::MAX;
                    idle_from_ms = now_ms;
                    if matches!(pe, Some(touch::Ev::Down(_))) {
                        swallow = true; // the click that woke it does nothing else, to its release
                    }
                }
            }
            if !screen::showing() && !screen::vm_shown() && !hdmiout::main_showing() {
                if idle_from_ms == 0 {
                    idle_from_ms = now_ms;
                }
                if !saver_on && now_ms.saturating_sub(idle_from_ms) >= stars::IDLE_MS {
                    if let Some(cv) = canvas.as_ref() {
                        stars::start(cv);
                        saver_on = true;
                        saver_next = now_ms;
                    }
                }
                if saver_on && now_ms >= saver_next {
                    if let Some(cv) = canvas.as_ref() {
                        stars::frame(cv, now_ms);
                    }
                    saver_next = now_ms + 66;
                }
            } else {
                saver_on = false;
            }
            // HOM3 Linux attached and its console on TERM: the USB keyboard is Linux's
            if hv::attached() && uis.tab == 3 {
                while let Some(b) = usb::take_ui_key() {
                    hv::console_in(b);
                }
            }
            // a USB keyboard's keys while HOM3OS's own screens are up: the TERM
            // line and the PIN pad (the same arms as a tap on the touch keyboard)
            while let Some(b) = usb::take_ui_key() {
                idle_from_ms = now_ms;
                match ui::usb_key(&mut uis, b) {
                    ui::Action::Command(line, n) => {
                        let n = n.min(64).min(repl::LINE);
                        inj[..n].copy_from_slice(&line[..n]);
                        inj[n] = b'\n';
                        inj_len = n + 1;
                        inj_pos = 0;
                        full = true;
                        last_s = u64::MAX;
                    }
                    ui::Action::PinSet(pin) => {
                        match (card.as_ref(), vault_lba) {
                            (Some(c), lba) if lba != 0 => {
                                let rec = vault::new_record(&pin, uis.theme as u8);
                                match vault::save(c, lba, &rec) {
                                    Ok(()) => { vault_rec = Some(rec); uis.persistent = true; puts("vault: PIN stored on the card\n> "); }
                                    Err(e) => { puts("vault: could not write ("); puts(e.as_str()); puts(")\n> "); }
                                }
                            }
                            _ => puts("vault: no card, PIN kept for this session\n> "),
                        }
                        // set and confirmed: HOM3OS's screens open on HOM3, as after an unlock
                        tab = 0;
                        uis.tab = 0;
                        full = true;
                        last_s = u64::MAX;
                    }
                    ui::Action::PinTry(pin) => {
                        let ok = match vault_rec.as_ref() {
                            Some(rec) => vault::verify(rec, &pin),
                            None => uis.session_verify(&pin),
                        };
                        uis.pin_state = if ok { ui::PinState::Unlocked } else { ui::PinState::Wrong };
                        if ok {
                            tab = 0;
                            uis.tab = 0;
                        }
                        full = true;
                        last_s = u64::MAX;
                    }
                    ui::Action::Repaint => {
                        full = true;
                        last_s = u64::MAX;
                    }
                    _ => {
                        if uis.tab != 2 && uis.tab != 3 {
                            console_push(b); // another tab: the key is the console's
                        }
                    }
                }
            }
            // the Linux start waits until this block has released `staged`
            let mut linux_now = false;
            // HOM3OS's own screens take a mouse's button as a finger on every
            // board, and a touch controller's fingers where the board has one:
            // the Forlinx OK3588-C has no touch screen, its mouse is the pointer
            let tc = staged.as_ref().and_then(|st| st.bus.as_ref().zip(st.touch.as_ref()));
            let clicks = staged.as_ref().map_or(false, |st| st.audio);
            // this pass's event, and whether it is a held band tap given back
            let (ev, replaying) = if let Some(p) = replay_down.take() {
                (Ok(touch::Ev::Down(p)), true)
            } else if replay_up {
                replay_up = false;
                (Ok(touch::Ev::Up), true)
            } else {
                // the mouse is the program's while its page is in front on the monitor
                let pe = if hdmiout::main_showing() { None } else { usb::pointer_event() };
                (pe.map(Ok).unwrap_or_else(|| match tc {
                    Some((bus, tc)) => touch::poll(bus, tc),
                    None => Ok(touch::Ev::NoData),
                }), false)
            };
            // any touch resets the idle time; the one that wakes the
            // screensaver does nothing else (nor does the rest of that finger)
            let ev = if matches!(ev, Ok(touch::Ev::Down(_)) | Ok(touch::Ev::Up)) {
                idle_from_ms = now_ms;
                if saver_on {
                    saver_on = false;
                    full = true;
                    last_s = u64::MAX;
                    if matches!(ev, Ok(touch::Ev::Down(_))) {
                        swallow = true;
                    }
                    Ok(touch::Ev::NoData)
                } else {
                    ev
                }
            } else {
                ev
            };
            match ev {
                // the system gesture's finger: nothing until it lifts
                Ok(touch::Ev::Down(_)) if swallow => {}
                // the swipe back: a drag of SYSTEM_SWIPE px down from the band
                Ok(touch::Ev::Down(p)) if back_edge.is_some() => {
                    let (y0, _) = back_edge.unwrap();
                    if p.y >= y0 + SYSTEM_SWIPE {
                        back_edge = None;
                        finger = false;
                        if screen::back() {
                            full = true;
                            // the program showing again: that finger is not its
                            // touch (its own branch drops it); nothing left here
                            app_swallow = screen::showing();
                            swallow = false;
                        } else {
                            swallow = true; // nothing to go back to: the finger's rest is no tap
                        }
                    }
                }
                Ok(touch::Ev::Down(p)) if !finger && !replaying && p.y < SYSTEM_BAND && screen::can_go_back() => {
                    // started in the band: a swipe back, or a tap there once it lifts
                    back_edge = Some((p.y, p));
                    finger = true;
                }
                Ok(touch::Ev::Down(p)) => {
                    if finger && uis.tab <= 1 {
                        if desk::drag(p.x as usize, p.y as usize) {
                            if let Some(cv) = canvas.as_ref() {
                                ui::render_desk(cv, &mut uis);
                            }
                        }
                    }
                    if !finger {
                        finger = true;
                        busy = true;
                        last_touch = Some(p);

                        if let Some(cv) = canvas.as_ref() {
                            match ui::tap(cv, &mut uis, p.x as usize, p.y as usize) {
                                ui::Action::Resume => {
                                    hdmiout::come_back(); // the monitor, when it is the program's main screen
                                    screen::resume();
                                    usb::swallow_press(); // a mouse's click on HOM3 is not the program's
                                    puts("screen: back to the app\n");
                                }
                                ui::Action::Tab(i) => {
                                    tab = i;
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::Repaint => {
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::Command(line, n) => {
                                    let n = n.min(64).min(repl::LINE);
                                    inj[..n].copy_from_slice(&line[..n]);
                                    inj[n] = b'\n';
                                    inj_len = n + 1;
                                    inj_pos = 0;
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::PinSet(pin) => {
                                    match (card.as_ref(), vault_lba) {
                                        (Some(c), lba) if lba != 0 => {
                                            let rec = vault::new_record(&pin, uis.theme as u8);
                                            match vault::save(c, lba, &rec) {
                                                Ok(()) => { vault_rec = Some(rec); uis.persistent = true; puts("vault: PIN stored on the card\n> "); }
                                                Err(e) => { puts("vault: could not write ("); puts(e.as_str()); puts(")\n> "); }
                                            }
                                        }
                                        _ => puts("vault: no card, PIN kept for this session\n> "),
                                    }
                                    // set and confirmed: HOM3OS's screens open on HOM3, as after an unlock
                                    tab = 0;
                                    uis.tab = 0;
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::PinTry(pin) => {
                                    let ok = match vault_rec.as_ref() {
                                        Some(rec) => vault::verify(rec, &pin),
                                        None => uis.session_verify(&pin),
                                    };
                                    uis.pin_state = if ok { ui::PinState::Unlocked } else { ui::PinState::Wrong };
                                    if ok {
                                        tab = 0;
                                        uis.tab = 0;
                                    }
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::DeskPress => {}
                                ui::Action::Power(restart) => power_down(Some(cv), &uis, card.as_ref(), vault_lba, hvc, restart),
                                a @ (ui::Action::Linux | ui::Action::LinuxKde) => {
                                    // BOOT > Mobile (GNOME) or Desktop (KDE Plasma): the
                                    // desktop goes on its command line (linux::desktop_arg)
                                    linux::set_kde(matches!(a, ui::Action::LinuxKde));
                                    linux::want(linux::MODE_PANEL);
                                    linux_now = true;
                                }
                                ui::Action::Usb(n) => {
                                    puts("\nvm usb: ");
                                    puts(vusb::toggle(n as usize, None));
                                    puts("\n> ");
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::Cpus => {
                                    puts("\n");
                                    hv::set_cpus(if hv::cpus() >= 4 { 2 } else { 4 });
                                    puts("> ");
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::Desktop => {
                                    linux::set_kde(!linux::kde());
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::LinuxMonitor => {
                                    linux::want(linux::MODE_MONITOR);
                                    linux_now = true;
                                }
                                ui::Action::Vm => match card.as_ref() {
                                    Some(c) => hv::start_terminal(c),
                                    None => puts("vm: no card: the guest's kernel lives on it\n"),
                                },
                                ui::Action::VmWindow => match card.as_ref() {
                                    Some(c) => hv::start_window(c),
                                    None => puts("vm: no card: the guest's kernel lives on it\n"),
                                },
                                ui::Action::VmStop => hv::request_stop(),
                                ui::Action::Monitor => monitor_choice(!hdmiout::following()),
                                ui::Action::Stick(what) => {
                                    puts("\n");
                                    stick_run(Some(cv), &uis, card.as_ref(), vault_lba, what);
                                    puts("> ");
                                    full = true;
                                    last_s = u64::MAX;
                                }
                                ui::Action::None => {}
                            }
                        }
                        if clicks {
                            if sched::enabled() {
                                audio::click_async();
                            } else {
                                audio::click();
                            }
                        }
                    }
                }
                Ok(touch::Ev::Up) if swallow => {
                    swallow = false;
                    finger = false;
                }
                // a band touch that lifted without the swipe: an ordinary tap after all
                Ok(touch::Ev::Up) if back_edge.is_some() => {
                    let (_, p) = back_edge.take().unwrap();
                    finger = false;
                    replay_down = Some(p);
                    replay_up = true;
                }
                Ok(touch::Ev::Up) => {
                    finger = false;
                    if uis.tab <= 1 && desk::release() {
                        full = true;
                        last_s = u64::MAX;
                    }
                }
                Ok(touch::Ev::NoData) => {}
                Err(_) => {}
            }
            if linux_now && whole_linux_here() {
                if let Some(st) = staged.as_mut() {
                    stages::hdmi_off(st);
                }
                start_linux(canvas.as_ref(), &uis, card.as_ref(), linux_found.as_ref(), vault_lba, hvc, &boot_mem[..boot_mem_n]);
            }
        }

        if tab != desk_tab && tab <= 1 {
            desk_tab = tab;
            if tab == 0 {
                desk::show(0, b"/ui/");
            } else {
                desk::show(1, b"/ui/mesh");
            }
            full = true;
            last_s = u64::MAX;
        }
        if desk::poll(now_ms) && uis.tab <= 1 {
            full = true;
            last_s = u64::MAX;
        }
        if now_ms >= next_desk_check {
            next_desk_check = now_ms + 1000;
            if ui::follow_app_theme(&mut uis) {
                full = true;
                last_s = u64::MAX;
            }
            if !desk_live && net::listening_on(8000) {
                desk_live = true;
                if desk::app_ready() && uis.tab <= 1 {
                    full = true;
                    last_s = u64::MAX;
                }
            }
        }
        let secs = now_ms / 1000;
        if secs != last_s {
            last_s = secs;
            let status = fmt_status(&mut status_buf, secs);
            let hdmi_cv = staged.as_ref().and_then(|s| s.hdmi.as_ref());
            let info = ui::Info {
                uptime_s: secs,
                el: el_n,
                mmu_on: mmu::is_on(el_n),
                threads_on: sched::enabled(),
                ticks: sched::ticks(),
                panel: canvas.as_ref().map(|c| (c.w, c.h)).unwrap_or((0, 0)),
                hdmi: if board::VM { virt::shows() } else { hdmi_cv.map(|c| (c.w, c.h)) },
                touch_ok: staged.as_ref().map(|s| s.touch.is_some()).unwrap_or(false),
                audio_ok: staged.as_ref().map(|s| s.audio).unwrap_or(false),
                last_tap: last_touch.map(|p| (p.x, p.y)),
                card_blocks: card.as_ref().map(|c| c.blocks).unwrap_or(0),
            };
            uis.tab = tab;
            // the panel is rendered last so its hit regions are the ones touch uses
            let panel_cv = if screen::showing() || saver_on { None } else { canvas.as_ref() };
            for cv in [hdmi_cv, panel_cv].iter().flatten() {
                if full {
                    ui::render(cv, &mut uis, &info, status);
                } else {
                    ui::render_status(cv, &uis, status);
                }
            }
            full = false;
        }
        if board::VM {
            sched::sleep_ms(4); // the computer has other things to do as well
        } else {
            core::hint::spin_loop();
        }
    }
}

/// "up NNNNNs - sovereign local node" into a fixed buffer (no alloc).
fn fmt_status(buf: &mut [u8; 48], secs: u64) -> &str {
    const PRE: &[u8] = b"up ";
    const POST: &[u8] = b"s - sovereign local node";
    let mut i = 0;
    for &b in PRE { buf[i] = b; i += 1; }
    let mut d = [0u8; 10];
    let mut n = secs.min(4_294_967_295) as u32;
    let mut di = 0;
    if n == 0 { d[0] = b'0'; di = 1; }
    while n > 0 { d[di] = b'0' + (n % 10) as u8; n /= 10; di += 1; }
    while di > 0 { di -= 1; buf[i] = d[di]; i += 1; }
    for &b in POST { buf[i] = b; i += 1; }
    unsafe { core::str::from_utf8_unchecked(&buf[..i]) }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    puts("\nPANIC — halted\n");
    loop { core::hint::spin_loop(); }
}

/// `panel on`: the panel of the board this start is on, although its touch
/// controller did not answer.
fn panel_by_hand() -> bool {
    if board::PANEL_ASKED {
        return glass::by_hand();
    }
    false
}

/// `monitor panel|app`, BOOT > Monitor: the panel's view (HOM3 Linux's window
/// when it is on the panel) or the app's own page on the monitor.
fn monitor_choice(panel: bool) {
    if board::panel().is_none() {
        let _ = hdmiout::follow_panel(true);
        puts("monitor: there is no panel here: the monitor is HOM3OS's screen and stays on HOM3OS's view\n");
    } else if !hdmiout::follow_panel(panel) {
        puts("monitor: no program holds the monitor; it shows the panel's view already\n");
    } else if panel {
        puts("monitor: the panel's view (HOM3 Linux's window while it is on the panel); `monitor app`, or BOOT > Monitor, gives it back to the app\n");
    } else {
        puts("monitor: the app's page\n");
    }
}
