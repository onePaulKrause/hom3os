//! HOM3OS in a virtual machine: QEMU's "virt" for 64-bit ARM.
//!
//! That machine has what HOM3OS needs of a processor (ARM's interrupt
//! controller GICv3, ARM's timer, PSCI) and none of the RK3588's devices.
//! What stands in for them:
//!
//!     the console     an ARM PL011
//!     the monitor     ramfb: a picture in memory that QEMU shows in its window
//!     the card        a virtio disk, laid out like a card (sd.rs reads it)
//!     mouse and keys  virtio input devices (virtio.rs, usb.rs)
//!     the clock       an ARM PL031, set by the computer QEMU runs on
//!     chance          a virtio source of random numbers (random.rs)
//!
//! There is no network card and no sound.
//!
//! Where things are. HOM3OS's own addresses are a board's (link.ld, proc.rs):
//! memory begins at 0, the first program at 0x1000_0000, the devices in the
//! last 256 MiB below 4 GiB. QEMU has its devices in the first 256 MiB and its
//! memory from 1 GiB on. The MMU puts one over the other: an address of
//! HOM3OS's lies 1 GiB further up in the machine, and one in the last 256 MiB
//! lies in its first. Only what a device or the firmware is told needs the
//! machine's own count: `place`. It holds from the third instruction on
//! (`_vm_entry`), so the rest of the kernel never sees the difference.
//!
//! Sources: QEMU's documentation of the machine, of fw_cfg and of ramfb, and
//! the device tree the machine describes itself with; ARM's manuals of the
//! PL011 and the PL031.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::mmio::{rd, wr};
use crate::{gic, time};

/// Where the machine's memory begins.
const RAM: u64 = 0x4000_0000;
/// HOM3OS's window onto the machine's devices, and its size.
const WINDOW: u64 = 0xF000_0000;
const WINDOW_LEN: u64 = 0x1000_0000;

/// A device register of the machine's, as HOM3OS reaches it.
pub const fn reg(at: u64) -> usize {
    (WINDOW + at) as usize
}

/// Where an address of HOM3OS's lies as the machine counts: what a device, the
/// firmware or a page table has to be told.
pub const fn place(a: u64) -> u64 {
    if a >= WINDOW && a < WINDOW + WINDOW_LEN {
        a - WINDOW
    } else {
        a + RAM
    }
}

/// The machine's devices.
pub const GICD: usize = reg(0x0800_0000);
pub const GICR: usize = reg(0x080A_0000);
pub const UART: usize = reg(0x0900_0000);
const RTC: usize = reg(0x0901_0000);
const FW_CFG: usize = reg(0x0902_0000);
pub const VIRTIO: usize = reg(0x0A00_0000);
pub const VIRTIO_STEP: usize = 0x200;
pub const VIRTIO_SLOTS: usize = 32;

/// Is there a device of the machine's at this address of the window? Drivers
/// of the RK3588's parts ask registers that are nowhere here: they read 0.
pub fn has(a: usize) -> bool {
    let a = a as u64;
    if a < WINDOW || a >= WINDOW + WINDOW_LEN {
        return true; // memory
    }
    let at = a - WINDOW;
    (0x0800_0000..0x0900_0000).contains(&at) || (0x0900_0000..0x0903_0000).contains(&at) || (0x0A00_0000..0x0A00_4000).contains(&at)
}

/// One load and one store of a device register, each in the plainest form the
/// instruction has. The emulator takes any form; a computer that runs the
/// machine on its own cores (a Mac, a PC with an ARM processor) works out what
/// was asked from the form, and knows only this one. The compiler, left to
/// itself, also uses forms that move the address on.
#[inline(always)]
pub fn load(a: usize) -> u32 {
    if !has(a) {
        return 0; // a register of the RK3588's: nothing is there
    }
    let v: u32;
    unsafe { core::arch::asm!("ldr {v:w}, [{a}]", a = in(reg) a, v = out(reg) v, options(nostack, preserves_flags)) };
    v
}

#[inline(always)]
pub fn store(a: usize, v: u32) {
    if has(a) {
        unsafe { core::arch::asm!("str {v:w}, [{a}]", a = in(reg) a, v = in(reg) v, options(nostack, preserves_flags)) };
    }
}

/// The device tree's memory as HOM3OS counts it. The first 2 MiB stay out of
/// it, as they do on a board, and so does what lies behind the window.
pub fn memory(ranges: &mut [(u64, u64)], n: usize) -> usize {
    let mut k = 0;
    for i in 0..n {
        let (at, len) = ranges[i];
        let from = at.saturating_sub(RAM).max(0x20_0000);
        let to = (at + len).saturating_sub(RAM).min(WINDOW);
        if at + len > RAM && to > from {
            ranges[k] = (from, to - from);
            k += 1;
        }
    }
    k
}

/// How far HOM3OS's own places reach (proc.rs): 3 GiB. The machine's memory
/// then ends at its 4 GiB line, and some computers give a machine none beyond.
pub const NEEDS: u64 = 0xC000_0000;
const _: () = assert!(MIRROR + ROOM <= crate::overlay::STAGE_BASE || !crate::board::VM);

/// QEMU leaves the device tree 128 MiB into its memory, inside the place of a
/// program's monitor buffers (link.ld). It moves out of the way first of all.
pub fn tree_aside(dtb: *const u8) -> *const u8 {
    const ASIDE: usize = 0x0C00_0000;
    let word = |k: usize| u32::from_be_bytes(core::array::from_fn(|i| unsafe { core::ptr::read_volatile(dtb.add(k + i)) }));
    if dtb.is_null() || word(0) != 0xD00D_FEED {
        return dtb;
    }
    let len = (word(4) as usize).min(4 << 20);
    for i in 0..len {
        unsafe { core::ptr::write_volatile((ASIDE + i) as *mut u8, core::ptr::read_volatile(dtb.add(i))) };
    }
    ASIDE as *const u8
}

// ---------------------------------------------------------------- the way in
// QEMU starts this file somewhere in the machine's memory, with the MMU off
// and the machine's own count of addresses. The first core puts the file where
// it belongs, lays two small tables under it and goes on there; the other
// cores (smp.rs) come in further down and use the same tables.
//
// Two tables, because the code that switches the MMU on has to be found at its
// old address right after it: the first table shows the machine's memory twice,
// at the machine's address and at HOM3OS's. The second has HOM3OS's alone.
#[cfg(feature = "vm")]
core::arch::global_asm!(
    r#"
    .section .text.vm, "ax"
    .balign 4
    .globl _vm_entry
_vm_entry:
    mov     x19, x0                 // the device tree
    movz    x23, #0x4000, lsl #16   // where the machine's memory begins
    adrp    x1, _start              // where this file is
    add     x1, x1, :lo12:_start
    ldr     x2, =_start             // where it belongs
    add     x3, x2, x23
    ldr     x4, =__bss_start
    sub     x4, x4, x2
    cmp     x1, x3
    b.eq    2f
1:  ldp     x5, x6, [x1], #16
    stp     x5, x6, [x3], #16
    subs    x4, x4, #16
    b.hi    1b
    // (written past the caches: nothing older may be in them when they are
    // switched on; the tables below lie in the same piece)
2:  add     x3, x2, x23
    ldr     x4, =__bss_start
    add     x4, x4, x23
    bl      _vm_forget
    // the tables: 1 GiB blocks, and 2 MiB ones for the gigabyte the window is in
    ldr     x7, =_vm_first
    ldr     x8, =_vm_second
    ldr     x9, =_vm_fine
    add     x7, x7, x23
    add     x8, x8, x23
    add     x9, x9, x23
    mov     x10, #{block}
    mrs     x5, CurrentEL
    cmp     x5, #8
    b.ne    0f
    orr     x10, x10, #0x40         // (a bit that has to be 1 at EL2, and at EL1 must not be)
0:  movz    x11, #0x4000, lsl #16
    orr     x12, x11, x10
    str     x12, [x7, #0]           // HOM3OS's first gigabyte
    str     x12, [x7, #8]           // the machine's first, where this runs
    str     x12, [x8, #0]
    add     x12, x12, x11
    str     x12, [x8, #8]
    add     x12, x12, x11
    str     x12, [x8, #16]
    orr     x12, x9, #3
    str     x12, [x8, #24]
    str     x12, [x7, #24]
    movz    x12, #1, lsl #32        // the fourth gigabyte's memory
    orr     x12, x12, x10
    mov     x13, #0
    mov     x14, #0x200000
3:  str     x12, [x9, x13, lsl #3]
    add     x12, x12, x14
    add     x13, x13, #1
    cmp     x13, #384
    b.lo    3b
    and     x12, x10, #0x40         // its last 256 MiB: the machine's devices
    add     x12, x12, #0x401
    movk    x12, #0x0040, lsl #48   // (nothing runs from there)
4:  str     x12, [x9, x13, lsl #3]
    add     x12, x12, x14
    add     x13, x13, #1
    cmp     x13, #512
    b.lo    4b
    mov     x3, x7
    add     x4, x9, #4096
    bl      _vm_forget
    bl      _vm_mmu
    ldr     x5, =5f
    br      x5
5:  bl      _vm_settle
    sub     x0, x19, x23            // the device tree, as HOM3OS counts
    b       _entry

    // another core: PSCI starts it here, its number in x0
    .globl _vm_sec_entry
_vm_sec_entry:
    msr     daifset, #0xf
    mov     x19, x0
    movz    x23, #0x4000, lsl #16
    bl      _vm_mmu
    ldr     x5, =6f
    br      x5
6:  bl      _vm_settle
    mov     x0, x19
    b       _sec_entry

    // what the caches may hold of x3 to x4, dropped
_vm_forget:
    mrs     x5, ctr_el0
    ubfx    x5, x5, #16, #4
    mov     x6, #4
    lsl     x5, x6, x5              // the smallest line of a data cache
    sub     x6, x5, #1
    bic     x3, x3, x6
9:  dc      ivac, x3
    add     x3, x3, x5
    cmp     x3, x4
    b.lo    9b
    dsb     sy
    ret

    // the MMU and the caches on, over the first table
_vm_mmu:
    ldr     x7, =_vm_first
    add     x7, x7, x23
    ldr     x4, ={mair}
    mrs     x5, CurrentEL
    dsb     sy
    ic      iallu
    dsb     sy
    isb
    cmp     x5, #8
    b.ne    7f
    mov     x6, #0x33ff             // floating point is not asked about
    msr     cptr_el2, x6
    ldr     x5, ={tcr2}
    msr     mair_el2, x4
    msr     tcr_el2, x5
    msr     ttbr0_el2, x7
    isb
    tlbi    alle2
    dsb     sy
    isb
    mrs     x6, sctlr_el2
    mov     x5, #0x1005             // MMU, data cache, instruction cache
    orr     x6, x6, x5
    msr     sctlr_el2, x6
    isb
    ret
7:  mov     x6, #0x300000
    msr     cpacr_el1, x6
    ldr     x5, ={tcr1}
    msr     mair_el1, x4
    msr     tcr_el1, x5
    msr     ttbr0_el1, x7
    isb
    tlbi    vmalle1
    dsb     sy
    isb
    mrs     x6, sctlr_el1
    mov     x5, #0x1005
    orr     x6, x6, x5
    msr     sctlr_el1, x6
    isb
    ret

    // at HOM3OS's address now: the second table, without the machine's
_vm_settle:
    ldr     x8, =_vm_second
    add     x8, x8, x23
    mrs     x5, CurrentEL
    cmp     x5, #8
    b.ne    8f
    msr     ttbr0_el2, x8
    isb
    tlbi    alle2
    dsb     sy
    isb
    ret
8:  msr     ttbr0_el1, x8
    isb
    tlbi    vmalle1
    dsb     sy
    isb
    ret
    .ltorg

    .section .data.vm, "aw"
    .balign 4096
_vm_first:
    .space 4096
_vm_second:
    .space 4096
_vm_fine:
    .space 4096
    .section .text
"#,
    block = const BLOCK,
    mair = const crate::mmu::MAIR,
    tcr2 = const crate::mmu::TCR_EL2,
    tcr1 = const crate::mmu::TCR_EL1,
);
/// A block of ordinary memory: the second of MAIR's kinds, shared between the
/// cores, used.
#[cfg(feature = "vm")]
const BLOCK: u64 = 0x705;

/// Where another core starts, as the firmware has to be told (smp.rs).
#[cfg(feature = "vm")]
pub fn core_entry() -> u64 {
    extern "C" {
        fn _vm_sec_entry();
    }
    place(_vm_sec_entry as *const () as usize as u64)
}
#[cfg(not(feature = "vm"))]
pub fn core_entry() -> u64 {
    0
}

// ---------------------------------------------------------------- fw_cfg
// QEMU's own way to hand a machine small files, and to take a few from it.
// Files are found in a directory; what is read or written goes by its DMA
// register: the place of a small record that says what to do.
const FW_SELECT_DIR: u16 = 0x0019;
const FW_READ: u32 = 1 << 1;
const FW_SELECT: u32 = 1 << 3;
const FW_WRITE: u32 = 1 << 4;
const FW_ERROR: u32 = 1 << 0;

#[repr(C, align(16))]
struct Order {
    control: u32,
    length: u32,
    address: u64,
}
static mut ORDER: Order = Order { control: 0, length: 0, address: 0 };

/// `len` bytes at `at` read from (or written to) what is selected; `select`
/// picks another file first. One at a time (the caller holds interrupts off).
fn fw_dma(select: Option<u16>, what: u32, at: usize, len: usize) -> bool {
    let p = core::ptr::addr_of_mut!(ORDER);
    let control = what | select.map_or(0, |s| FW_SELECT | (s as u32) << 16);
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).length), (len as u32).to_be());
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).address), place(at as u64).to_be());
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).control), control.to_be());
        core::arch::asm!("dsb sy");
    }
    let to = place(p as u64);
    wr(FW_CFG + 0x10, ((to >> 32) as u32).to_be());
    wr(FW_CFG + 0x14, (to as u32).to_be());
    let end = time::Deadline::after_us(1_000_000);
    loop {
        unsafe { core::arch::asm!("dsb sy") };
        let c = u32::from_be(unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*p).control)) });
        if c & !FW_ERROR == 0 {
            return c == 0;
        }
        if end.expired() {
            return false;
        }
    }
}

/// A file of fw_cfg's: the number to select it by.
fn fw_file(name: &[u8]) -> Option<u16> {
    static mut ENTRY: [u8; 64] = [0; 64];
    let e = core::ptr::addr_of_mut!(ENTRY) as usize;
    let b = |i: usize| unsafe { core::ptr::read_volatile((e + i) as *const u8) };
    if !fw_dma(Some(FW_SELECT_DIR), FW_READ, e, 4) {
        return None;
    }
    let n = u32::from_be_bytes([b(0), b(1), b(2), b(3)]).min(256);
    for _ in 0..n {
        // size, number, two bytes kept, 56 of name
        if !fw_dma(None, FW_READ, e, 64) {
            return None;
        }
        if name.iter().enumerate().all(|(i, &c)| b(8 + i) == c) && b(8 + name.len()) == 0 {
            return Some(u16::from_be_bytes([b(4), b(5)]));
        }
    }
    None
}

// ---------------------------------------------------------------- the monitor
// ramfb shows one picture that lies in the machine's memory, line after line:
// its place, its size and its form are written into fw_cfg's file "etc/ramfb",
// as often as wanted. A program's page has the monitor's size and is shown
// from where it lies. HOM3OS's own screen (800 x 1280, upright) is made
// smaller to fit, as the RK3588's display controller does it on a board, into
// a picture of its own: `MIRROR`.

/// The picture HOM3OS's own screen is shown in: up to 8 MiB, in a place that
/// nothing else has (proc.rs lists them).
const MIRROR: usize = 0xAF00_0000;
const ROOM: usize = 0x80_0000;
/// A monitor shows a new picture sixty times a second.
#[cfg_attr(not(feature = "vm"), allow(dead_code))]
const FRAME_US: u64 = 16_667;

static RAMFB: AtomicUsize = AtomicUsize::new(0); // its file's number, 0: none
static WIDE: AtomicUsize = AtomicUsize::new(0);
static HIGH: AtomicUsize = AtomicUsize::new(0);
static TOLD: AtomicUsize = AtomicUsize::new(0); // the picture QEMU shows now
static DIRTY: AtomicBool = AtomicBool::new(false); // HOM3OS's screen changed since it was last made smaller
static NEXT: AtomicU64 = AtomicU64::new(0);
static FLIPPED: AtomicU64 = AtomicU64::new(0); // when the last change was made

/// What the display controller's window holds: a picture and where it goes.
#[derive(Clone, Copy, PartialEq)]
struct Window {
    from: usize,
    pw: usize,
    ph: usize,
    pitch: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}
const EMPTY: Window = Window { from: 0, pw: 0, ph: 0, pitch: 0, x: 0, y: 0, w: 0, h: 0 };
static mut WANT: Window = EMPTY; // as asked for
static mut NOW: Window = EMPTY; // as shown

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

/// QEMU told to show the picture at `at`, of the monitor's size.
fn tell(at: usize) -> bool {
    static mut SAY: [u8; 28] = [0; 28];
    let (w, h) = (WIDE.load(Ordering::Relaxed) as u32, HIGH.load(Ordering::Relaxed) as u32);
    let mut b = [0u8; 28];
    b[0..8].copy_from_slice(&place(at as u64).to_be_bytes());
    b[8..12].copy_from_slice(&0x3432_5258u32.to_be_bytes()); // XR24
    b[16..20].copy_from_slice(&w.to_be_bytes());
    b[20..24].copy_from_slice(&h.to_be_bytes());
    b[24..28].copy_from_slice(&(w * 4).to_be_bytes());
    let file = RAMFB.load(Ordering::Relaxed);
    if file == 0 {
        return false;
    }
    gic::critical(|| {
        wv(core::ptr::addr_of_mut!(SAY), b);
        let ok = fw_dma(Some(file as u16), FW_WRITE, core::ptr::addr_of!(SAY) as usize, 28);
        if ok {
            TOLD.store(at, Ordering::Relaxed);
        }
        ok
    })
}

/// The size the command line asks for (`hom3os.screen=1280x720`), if it is one
/// a picture can have here; else the usual one.
fn size(args: &[u8]) -> (usize, usize) {
    let usual = (1280, 720);
    let key = b"hom3os.screen=";
    let at = match args.windows(key.len()).position(|w| w == key) {
        Some(i) => i + key.len(),
        None => return usual,
    };
    let mut v = [0usize; 2];
    let mut k = 0;
    for &c in args[at..].iter() {
        match c {
            b'0'..=b'9' if v[k] < 10_000 => v[k] = v[k] * 10 + (c - b'0') as usize,
            b'x' if k == 0 => k = 1,
            _ => break,
        }
    }
    let (w, h) = (v[0] & !7, v[1] & !1);
    if (640..=2560).contains(&w) && (480..=1600).contains(&h) && w * h * 4 <= ROOM {
        (w, h)
    } else {
        usual
    }
}

/// The monitor up, showing HOM3OS's own screen (`own`: its place, its size,
/// how many pixels its lines lie apart). False: QEMU has no window for it.
pub fn monitor(args: &[u8], own: (usize, usize, usize, usize)) -> bool {
    let (w, h) = size(args);
    let file = match gic::critical(|| fw_file(b"etc/ramfb")) {
        Some(f) => f,
        None => {
            crate::puts("monitor: none: QEMU was started without `-device ramfb` (the prompt below is all there is)\n");
            return false;
        }
    };
    RAMFB.store(file as usize, Ordering::Relaxed);
    WIDE.store(w, Ordering::Relaxed);
    HIGH.store(h, Ordering::Relaxed);
    let (fb, pw, ph, apart) = own;
    // upright, as high as the monitor, in its middle
    let (dw, dh) = if pw * h <= w * ph { (pw * h / ph & !1, h) } else { (w, ph * w / pw) };
    let (x, y) = ((w - dw) / 2, (h - dh) / 2);
    let mode = crate::calc::Mode {
        clock_khz: (w * h * 60 / 1000) as u32,
        hdisplay: w as u32,
        hsync_start: w as u32,
        hsync_end: w as u32,
        htotal: w as u32,
        vdisplay: h as u32,
        vsync_start: h as u32,
        vsync_end: h as u32,
        vtotal: h as u32,
    };
    crate::hdmiout::configure(0, &mode, pw as u32, ph as u32, (apart * 4) as u32, x as u32, y as u32, dw as u32, dh as u32);
    window(fb, pw, ph, apart * 4, x, y, dw, dh);
    commit();
    service(0);
    crate::screen::set_mirror(Some(0));
    crate::puts("monitor: QEMU's window, ");
    crate::put_dec(w as u32);
    crate::puts("x");
    crate::put_dec(h as u32);
    crate::puts("; HOM3OS's own screen in its middle at ");
    crate::put_dec(dw as u32);
    crate::puts("x");
    crate::put_dec(dh as u32);
    crate::puts("\n");
    true
}

/// The monitor's size, when QEMU has a window.
pub fn shows() -> Option<(usize, usize)> {
    let (w, h) = (WIDE.load(Ordering::Relaxed), HIGH.load(Ordering::Relaxed));
    if w == 0 { None } else { Some((w, h)) }
}

/// The window's picture, its size and where it goes on the monitor (the
/// display controller's own words for it are in vop2.rs, which asks here).
#[allow(clippy::too_many_arguments)]
pub fn window(from: usize, pw: usize, ph: usize, pitch: usize, x: usize, y: usize, w: usize, h: usize) {
    gic::critical(|| wv(core::ptr::addr_of_mut!(WANT), Window { from, pw, ph, pitch, x, y, w, h }));
}

/// The same window, another picture in it.
#[cfg_attr(not(feature = "vm"), allow(dead_code))]
pub fn picture(from: usize) {
    gic::critical(|| {
        let mut w = rv(core::ptr::addr_of!(WANT));
        w.from = from;
        wv(core::ptr::addr_of_mut!(WANT), w);
    });
}

/// What was asked for takes effect.
pub fn commit() {
    let full = (WIDE.load(Ordering::Relaxed), HIGH.load(Ordering::Relaxed));
    let new = gic::critical(|| {
        let w = rv(core::ptr::addr_of!(WANT));
        let was = rv(core::ptr::addr_of!(NOW));
        if w == was {
            return None;
        }
        wv(core::ptr::addr_of_mut!(NOW), w);
        Some((w, was))
    });
    FLIPPED.store(time::cntpct(), Ordering::Release);
    let (w, was) = match new {
        Some(x) => x,
        None => return,
    };
    if full.0 == 0 || w.from == 0 {
        return;
    }
    if (w.pw, w.ph) == full && (w.w, w.h) == full && w.pitch == full.0 * 4 {
        tell(w.from); // a program's page: shown from where it lies
        return;
    }
    if (was.x, was.y, was.w, was.h) != (w.x, w.y, w.w, w.h) {
        let m = MIRROR as *mut u32;
        for i in 0..full.0 * full.1 {
            unsafe { core::ptr::write_volatile(m.add(i), 0) };
        }
    }
    DIRTY.store(true, Ordering::Release);
}

/// The monitor has taken the last change: at the next of its sixty pictures a
/// second, as on a board. That is what paces a program that draws.
#[cfg_attr(not(feature = "vm"), allow(dead_code))]
pub fn taken() -> bool {
    let at = FLIPPED.load(Ordering::Acquire);
    time::us_since(at) >= FRAME_US
}

/// HOM3OS's own screen was drawn on (screen.rs).
pub fn touched() {
    DIRTY.store(true, Ordering::Release);
}

/// Two pixels, or four times two numbers of 8 bits, added and halved.
#[inline(always)]
fn half(a: u32, b: u32) -> u32 {
    (a & b) + (((a ^ b) & 0xFEFE_FEFE) >> 1)
}

/// From the main loop: HOM3OS's own screen onto the monitor, smaller, when it
/// was drawn on, and four times a second in any case.
pub fn service(now_ms: u64) {
    let w = gic::critical(|| rv(core::ptr::addr_of!(NOW)));
    let (mw, mh) = (WIDE.load(Ordering::Relaxed), HIGH.load(Ordering::Relaxed));
    if mw == 0 || w.from == 0 || ((w.w, w.h) == (mw, mh) && (w.pw, w.ph) == (mw, mh)) {
        return;
    }
    let due = now_ms >= NEXT.load(Ordering::Relaxed);
    if !DIRTY.swap(false, Ordering::AcqRel) && !due {
        return;
    }
    NEXT.store(now_ms + 250, Ordering::Relaxed);
    if w.w == 0 || w.h == 0 || w.x + w.w > mw || w.y + w.h > mh || w.w > 2560 {
        return;
    }
    // each of its pixels from the four that lie nearest to it
    static mut AT: [(u16, u16); 2560] = [(0, 0); 2560];
    let at = unsafe { &mut *core::ptr::addr_of_mut!(AT) };
    let pair = |k: usize, from: usize, to: usize| -> (usize, usize) {
        let a = (2 * k + 1) * from / (2 * to); // the middle of the pixel, there
        let a = if a > 0 && (2 * k + 1) * from % (2 * to) < to { a - 1 } else { a };
        (a.min(from - 1), (a + 1).min(from - 1))
    };
    for (i, c) in at[..w.w].iter_mut().enumerate() {
        let (a, b) = pair(i, w.pw, w.w);
        *c = (a as u16, b as u16);
    }
    for row in 0..w.h {
        let (a, b) = pair(row, w.ph, w.h);
        let (p, q) = ((w.from + a * w.pitch) as *const u32, (w.from + b * w.pitch) as *const u32);
        let to = (MIRROR + ((w.y + row) * mw + w.x) * 4) as *mut u32;
        for (i, &(c, d)) in at[..w.w].iter().enumerate() {
            unsafe {
                let up = half(core::ptr::read_volatile(p.add(c as usize)), core::ptr::read_volatile(p.add(d as usize)));
                let down = half(core::ptr::read_volatile(q.add(c as usize)), core::ptr::read_volatile(q.add(d as usize)));
                core::ptr::write_volatile(to.add(i), half(up, down));
            }
        }
    }
    if TOLD.load(Ordering::Relaxed) != MIRROR {
        tell(MIRROR);
    }
}

/// Where the mouse is, from its place on the monitor (0 to 32767 each way) to
/// HOM3OS's own 800 x 1280 (usb.rs keeps it in those): over a program's page
/// the whole monitor is the page, over HOM3OS's screen its picture is.
pub fn pointer(ax: u32, ay: u32) -> (i32, i32) {
    let (mw, mh) = (WIDE.load(Ordering::Relaxed).max(1) as i64, HIGH.load(Ordering::Relaxed).max(1) as i64);
    let (px, py) = (ax as i64 * mw / 32768, ay as i64 * mh / 32768);
    let (x, y) = if crate::hdmiout::main_showing() {
        (px * 800 / mw, py * 1280 / mh)
    } else {
        let w = gic::critical(|| rv(core::ptr::addr_of!(NOW)));
        ((px - w.x as i64) * 800 / (w.w as i64).max(1), (py - w.y as i64) * 1280 / (w.h as i64).max(1))
    };
    (x.clamp(0, 799) as i32, y.clamp(0, 1279) as i32)
}

/// The time of day: the computer's own, seconds since 1970, UTC.
pub fn wall_clock() -> u64 {
    rd(RTC) as u64
}
