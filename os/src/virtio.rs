//! Virtio devices of a virtual machine (virt.rs): its disk, its mouse and its
//! keyboard, its source of random numbers.
//!
//! Such a device has a page of registers and one or more queues in memory. A
//! queue is three tables: descriptors (where a piece of memory lies, how long
//! it is, who writes it), the ring in which HOM3OS offers them, and the ring in
//! which the device gives them back. HOM3OS asks for one thing at a time and
//! looks for the answer; no interrupt is used.
//!
//! The registers come in two forms. A device says which it has: version 2 is
//! the standard's, version 1 the one from before it, which QEMU still starts
//! with unless told otherwise. Both work here.
//!
//! Source: the OASIS standard "Virtual I/O Device (VIRTIO)", its parts on the
//! queues, on devices over memory-mapped registers, and on the block, entropy
//! and input devices.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::mmio::{rd, wr};
use crate::virt::{place, VIRTIO, VIRTIO_SLOTS, VIRTIO_STEP};
use crate::{put_dec, put_u64, puts, time};

const MAGIC: usize = 0x000;
const VERSION: usize = 0x004;
const DEVICE: usize = 0x008;
const HAS: usize = 0x010;
const HAS_SEL: usize = 0x014;
const WANTS: usize = 0x020;
const WANTS_SEL: usize = 0x024;
const PAGE: usize = 0x028; // version 1
const Q_SEL: usize = 0x030;
const Q_MAX: usize = 0x034;
const Q_LEN: usize = 0x038;
const Q_ALIGN: usize = 0x03C; // version 1
const Q_PAGE: usize = 0x040; // version 1
const Q_READY: usize = 0x044;
const Q_NOTIFY: usize = 0x050;
const IRQ_ACK: usize = 0x064;
const STATUS: usize = 0x070;
const Q_DESC: usize = 0x080;
const Q_OFFER: usize = 0x090;
const Q_USED: usize = 0x0A0;
const CONFIG: usize = 0x100;

const SEEN: u32 = 1;
const DRIVER: u32 = 2;
const RUNNING: u32 = 4;
const AGREED: u32 = 8;

const NEXT: u16 = 1;
const DEVICE_WRITES: u16 = 2;

const DISK: u32 = 2;
const CHANCE: u32 = 4;
const INPUT: u32 = 18;

/// A queue's length here at the most (a device may have less), and the room
/// each queue gets: its three tables in one place, the ring of the device's on
/// a page of its own (what version 1 asks for), then a page for what is sent.
const LEN: usize = 64;
const ROOM: usize = 3 * 4096;

#[derive(Clone, Copy)]
struct Queue {
    regs: usize,
    at: usize,
    len: usize,
    seen: u16,
}

impl Queue {
    const fn none() -> Queue {
        Queue { regs: 0, at: 0, len: 1, seen: 0 }
    }
    fn offer(&self) -> usize {
        self.at + 16 * self.len
    }
    fn used(&self) -> usize {
        self.at + 4096
    }
    /// The page behind the tables.
    fn page(&self) -> usize {
        self.at + 8192
    }
    fn describe(&self, k: usize, at: usize, len: usize, flags: u16, next: u16) {
        let d = self.at + 16 * k;
        unsafe {
            core::ptr::write_volatile(d as *mut u64, place(at as u64));
            core::ptr::write_volatile((d + 8) as *mut u32, len as u32);
            core::ptr::write_volatile((d + 12) as *mut u16, flags);
            core::ptr::write_volatile((d + 14) as *mut u16, next);
        }
    }
    /// Descriptor `head` (and those behind it) offered to the device.
    fn give(&self, head: u16) {
        let p = self.offer();
        unsafe {
            let n = core::ptr::read_volatile((p + 2) as *const u16);
            core::ptr::write_volatile((p + 4 + 2 * (n as usize % self.len)) as *mut u16, head);
            core::arch::asm!("dmb ish");
            core::ptr::write_volatile((p + 2) as *mut u16, n.wrapping_add(1));
            core::arch::asm!("dsb sy");
        }
    }
    fn ring(&self) {
        wr(self.regs + Q_NOTIFY, 0);
    }
    /// The next descriptor the device is done with, and how much it wrote.
    fn back(&mut self) -> Option<(usize, usize)> {
        let p = self.used();
        unsafe {
            if core::ptr::read_volatile((p + 2) as *const u16) == self.seen {
                return None;
            }
            core::arch::asm!("dmb ish");
            let e = p + 4 + 8 * (self.seen as usize % self.len);
            self.seen = self.seen.wrapping_add(1);
            Some((core::ptr::read_volatile(e as *const u32) as usize % self.len, core::ptr::read_volatile((e + 4) as *const u32) as usize))
        }
    }
}

/// The room for the queues: the memory a board keeps for its controllers
/// (link.ld), handed out from its beginning.
static ROOM_AT: AtomicU64 = AtomicU64::new(0);
static ROOM_END: AtomicU64 = AtomicU64::new(0);

/// Before the first device is asked: the memory for all queues.
pub fn room(from: usize, to: usize) {
    ROOM_AT.store(((from + 4095) & !4095) as u64, Ordering::Relaxed);
    ROOM_END.store(to as u64, Ordering::Relaxed);
}

/// The first queue of the device at `regs`, set up; `None` when it is not one
/// this can speak to.
fn start(regs: usize) -> Option<Queue> {
    let old = match rd(regs + VERSION) {
        1 => true,
        2 => false,
        _ => return None,
    };
    wr(regs + STATUS, 0);
    wr(regs + STATUS, SEEN);
    wr(regs + STATUS, SEEN | DRIVER);
    // nothing special is wanted of any of them; the standard's form itself is
    // bit 32 (a disk whose driver does not ask for a write cache has none)
    for half in 0..2 {
        wr(regs + HAS_SEL, half);
        let _ = rd(regs + HAS);
        wr(regs + WANTS_SEL, half);
        wr(regs + WANTS, if half == 1 && !old { 1 } else { 0 });
    }
    if !old {
        wr(regs + STATUS, SEEN | DRIVER | AGREED);
        if rd(regs + STATUS) & AGREED == 0 {
            return None;
        }
    }
    let at = ROOM_AT.load(Ordering::Relaxed) as usize;
    if at == 0 || at + ROOM > ROOM_END.load(Ordering::Relaxed) as usize {
        return None;
    }
    wr(regs + Q_SEL, 0);
    // (a request to the disk is three descriptors; a length is a power of two)
    let len = (rd(regs + Q_MAX) as usize).min(LEN);
    if len < 4 || !len.is_power_of_two() {
        return None;
    }
    ROOM_AT.store((at + ROOM) as u64, Ordering::Relaxed);
    for i in 0..ROOM / 8 {
        unsafe { core::ptr::write_volatile((at as *mut u64).add(i), 0) };
    }
    let q = Queue { regs, at, len, seen: 0 };
    wr(regs + Q_LEN, len as u32);
    if old {
        wr(regs + PAGE, 4096);
        wr(regs + Q_ALIGN, 4096);
        wr(regs + Q_PAGE, (place(at as u64) >> 12) as u32);
    } else {
        for (r, a) in [(Q_DESC, q.at), (Q_OFFER, q.offer()), (Q_USED, q.used())] {
            wr(regs + r, place(a as u64) as u32);
            wr(regs + r + 4, (place(a as u64) >> 32) as u32);
        }
        wr(regs + Q_READY, 1);
    }
    wr(regs + STATUS, SEEN | DRIVER | RUNNING | if old { 0 } else { AGREED });
    Some(q)
}

fn devices(kind: u32) -> impl Iterator<Item = usize> {
    (0..VIRTIO_SLOTS).map(|i| VIRTIO + i * VIRTIO_STEP).filter(move |&r| rd(r + MAGIC) == 0x7472_6976 && rd(r + DEVICE) == kind)
}

// ---------------------------------------------------------------- the disk
static mut DISK_Q: Queue = Queue::none();

/// The disk found and set up: how many sectors it has.
pub fn open_disk() -> Result<u64, &'static str> {
    let regs = devices(DISK).next().ok_or("the machine has no disk")?;
    let q = start(regs).ok_or("the machine's disk speaks no form of virtio HOM3OS knows")?;
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(DISK_Q), q) };
    Ok(rd(regs + CONFIG) as u64 | (rd(regs + CONFIG + 4) as u64) << 32)
}

/// Sectors read from the disk into `at`, or written to it from there. The
/// caller has the disk to itself (sd.rs).
fn transfer(lba: u64, at: usize, len: usize, write: bool) -> Result<(), &'static str> {
    let mut q = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DISK_Q)) };
    if q.at == 0 {
        return Err("no disk");
    }
    // what is asked for: read or write, a word kept, the first sector; then the
    // sectors; then a byte for the answer
    let ask = q.page();
    unsafe {
        core::ptr::write_volatile(ask as *mut u32, write as u32);
        core::ptr::write_volatile((ask + 4) as *mut u32, 0);
        core::ptr::write_volatile((ask + 8) as *mut u64, lba);
        core::ptr::write_volatile((ask + 16) as *mut u8, 0xFF);
    }
    q.describe(0, ask, 16, NEXT, 1);
    q.describe(1, at, len, if write { NEXT } else { NEXT | DEVICE_WRITES }, 2);
    q.describe(2, ask + 16, 1, DEVICE_WRITES, 0);
    q.give(0);
    q.ring();
    let end = time::Deadline::after_us(30_000_000);
    let r = loop {
        if q.back().is_some() {
            break match unsafe { core::ptr::read_volatile((ask + 16) as *const u8) } {
                0 => Ok(()),
                1 => Err("the machine's disk could not do it"),
                _ => Err("the machine's disk does not know the request"),
            };
        }
        if end.expired() {
            break Err("the machine's disk gave no answer in 30 s");
        }
        core::hint::spin_loop();
    };
    wr(q.regs + IRQ_ACK, 3);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(DISK_Q), q) };
    r
}

pub fn read_sectors(lba: u64, buf: &mut [u32]) -> Result<(), &'static str> {
    transfer(lba, buf.as_mut_ptr() as usize, buf.len() * 4, false)
}

pub fn write_sectors(lba: u64, buf: &[u32]) -> Result<(), &'static str> {
    transfer(lba, buf.as_ptr() as usize, buf.len() * 4, true)
}

// ---------------------------------------------------------------- chance
/// Bytes nobody can know in advance, from the computer the machine runs on:
/// how many it gave (0: the machine has no such device, or it has not answered
/// yet; what it was asked for then counts at a later call).
pub fn chance(out: &mut [u8]) -> usize {
    static mut Q: Queue = Queue::none();
    static ASKED: AtomicBool = AtomicBool::new(false);
    static OWED: AtomicUsize = AtomicUsize::new(0); // asked for, and not here yet
    if !ASKED.swap(true, Ordering::AcqRel) {
        if let Some(q) = devices(CHANCE).next().and_then(start) {
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(Q), q) };
        }
    }
    let mut q = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(Q)) };
    if q.at == 0 {
        return 0;
    }
    let late = OWED.load(Ordering::Relaxed);
    if late == 0 {
        let want = out.len().min(1024);
        q.describe(0, q.page(), want, DEVICE_WRITES, 0);
        q.give(0);
        q.ring();
        OWED.store(want, Ordering::Relaxed);
    }
    let end = time::Deadline::after_us(if late == 0 { 2_000_000 } else { 5_000 });
    let got = loop {
        if let Some((_, n)) = q.back() {
            break n.min(OWED.swap(0, Ordering::Relaxed)).min(out.len());
        }
        if end.expired() {
            // it may still write there, so nothing else is asked for meanwhile
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(Q), q) };
            return 0;
        }
        core::hint::spin_loop();
    };
    for (i, b) in out[..got].iter_mut().enumerate() {
        *b = unsafe { core::ptr::read_volatile((q.page() + i) as *const u8) };
        unsafe { core::ptr::write_volatile((q.page() + i) as *mut u8, 0) };
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(Q), q) };
    got
}

// ---------------------------------------------------------------- mouse and keyboard
// Each sends events of 8 bytes: a kind, a code and a value, the ones Linux
// gives its own input devices, ended by one of kind 0.
const INPUTS: usize = 4;
static mut IN: [Queue; INPUTS] = [Queue::none(); INPUTS];
/// What the mouse said last: its place, 0 to 32767 each way, and its buttons.
static mut PLACE: (u32, u32) = (16384, 16384);
static mut BUTTONS: u32 = 0;
static mut WHEEL: i32 = 0;
static mut NEWS: bool = false;

/// The mice and keyboards found and set up; how many.
pub fn open_inputs() -> usize {
    let mut n = 0;
    for r in devices(INPUT) {
        if n == INPUTS {
            break;
        }
        if let Some(q) = start(r) {
            for k in 0..q.len {
                q.describe(k, q.page() + 8 * k, 8, DEVICE_WRITES, 0);
                q.give(k as u16);
            }
            q.ring();
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(IN[n]), q) };
            n += 1;
        }
    }
    n
}

/// From the main loop: what the mouse and the keyboard sent since the last
/// time. True when there was anything.
pub fn poll_inputs() -> bool {
    let mut any = false;
    for i in 0..INPUTS {
        let mut q = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(IN[i])) };
        if q.at == 0 {
            break;
        }
        let mut n = 0;
        while let Some((k, _)) = q.back() {
            let e = q.page() + 8 * k;
            let (kind, code, value) = unsafe { (core::ptr::read_volatile(e as *const u16), core::ptr::read_volatile((e + 2) as *const u16), core::ptr::read_volatile((e + 4) as *const u32)) };
            q.give(k as u16);
            n += 1;
            event(kind, code, value);
            if n == 4 * q.len {
                break; // the rest at the next pass
            }
        }
        if n > 0 {
            any = true;
            q.ring();
            wr(q.regs + IRQ_ACK, 3);
        }
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(IN[i]), q) };
    }
    any
}

fn event(kind: u16, code: u16, value: u32) {
    unsafe {
        match (kind, code) {
            (0, _) => {
                if NEWS {
                    NEWS = false;
                    let (x, y) = crate::virt::pointer(PLACE.0, PLACE.1);
                    let wheel = WHEEL;
                    WHEEL = 0;
                    crate::usb::pointer_at(x, y, BUTTONS, wheel);
                }
            }
            (3, 0) => {
                PLACE.0 = value;
                NEWS = true;
            }
            (3, 1) => {
                PLACE.1 = value;
                NEWS = true;
            }
            (2, 8) => {
                WHEEL += value as i32;
                NEWS = true;
            }
            (1, 0x110..=0x112) => {
                let bit = 1 << (code - 0x110);
                BUTTONS = if value != 0 { BUTTONS | bit } else { BUTTONS & !bit };
                NEWS = true;
            }
            (1, 1..=0xFF) => crate::usb::key(code, value != 0),
            _ => {}
        }
    }
}

/// For the log: what the machine has.
pub fn say() {
    puts("    machine: virtio devices:");
    let mut n = 0;
    for i in 0..VIRTIO_SLOTS {
        let r = VIRTIO + i * VIRTIO_STEP;
        let kind = rd(r + DEVICE);
        if rd(r + MAGIC) != 0x7472_6976 || kind == 0 {
            continue;
        }
        puts(if n == 0 { " " } else { ", " });
        n += 1;
        match kind {
            DISK => {
                puts("a disk of ");
                put_u64((rd(r + CONFIG) as u64 | (rd(r + CONFIG + 4) as u64) << 32) / 2048);
                puts(" MiB");
            }
            CHANCE => puts("random numbers"),
            INPUT => puts("a mouse or a keyboard"),
            1 => puts("a network card (not used)"),
            k => {
                puts("one of kind ");
                put_dec(k);
                puts(" (not used)");
            }
        }
    }
    puts(if n == 0 { " none\n" } else { "\n" });
}
