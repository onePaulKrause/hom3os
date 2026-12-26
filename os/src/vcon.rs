//! The link HOM3 Linux's USB helper talks to HOM3OS over (vusb.rs): a virtio
//! console device (virtio 1.x, device 3) on the guest's virtio-mmio bus with
//! one port, named "hom3.usb". Linux's stock driver (virtio_console) shows it
//! as /dev/virtio-ports/hom3.usb, a plain byte stream both ways; it is not a
//! console and nothing logs in on it.
//!
//! Four queues, as the driver expects with named ports: the port's data to
//! the guest (0) and from it (1), control messages to the guest (2) and from
//! it (3). The driver spins, interrupts off, until a control message it sent
//! is taken, so those are taken on the guest's own exit (control_from_guest);
//! everything else moves on the vusb thread. The helper opens the port
//! non-blocking, so the driver never spins on data.
//!
//! Nothing here trusts the guest: every address goes through vblk::host (the
//! guest's own memory or nothing), chains are bounded, lengths are clamped.

use crate::puts;
use crate::vblk::{fence, host, r16, r32, r64, w16, w32};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Its window on the guest's bus (after the touch's at 0x0A00_0600) and its
/// interrupt (after the touch's 37).
pub const IPA: u64 = 0x0A00_0800;
pub const SIZE: u64 = 0x200;
pub const INTID: u32 = 38;
pub const PORT_NAME: &str = "hom3.usb";

const QNUM_MAX: u32 = 64;
const NQ: usize = 4;
const RXQ: usize = 0; // device to driver: the port's bytes
const TXQ: usize = 1; // driver to device: the port's bytes
const CRXQ: usize = 2; // device to driver: control messages
const CTXQ: usize = 3; // driver to device: control messages
const F_NEXT: u16 = 1;
const F_WRITE: u16 = 2;
/// VIRTIO_CONSOLE_F_MULTIPORT: named ports and the two control queues.
const F_MULTIPORT: u32 = 1 << 1;
/// One chain from the guest is at most this long (the driver sends at most
/// 32 KiB per write; the rest is slack).
pub const CHAIN_MAX: usize = 64 * 1024;
const CHAIN_DESCS: usize = 8;

// struct virtio_console_control { le32 id; le16 event; le16 value; }
const EV_DEVICE_READY: u16 = 0;
const EV_PORT_ADD: u16 = 1;
const EV_PORT_READY: u16 = 3;
const EV_PORT_OPEN: u16 = 6;
const EV_PORT_NAME: u16 = 7;

#[derive(Clone, Copy)]
struct Q {
    num: u32,
    ready: u32,
    desc: u64,
    avail: u64,
    used: u64,
    last_avail: u16,
}
const Q0: Q = Q { num: 0, ready: 0, desc: 0, avail: 0, used: 0, last_avail: 0 };

struct Vc {
    status: u32,
    dev_feat_sel: u32,
    drv_feat: [u32; 2],
    drv_feat_sel: u32,
    qsel: u32,
    q: [Q; NQ],
}
static mut VC: Vc = Vc { status: 0, dev_feat_sel: 0, drv_feat: [0; 2], drv_feat_sel: 0, qsel: 0, q: [Q0; NQ] };
static ISR: AtomicU32 = AtomicU32::new(0);
static IRQ: AtomicBool = AtomicBool::new(false);
/// The guest notified a data queue (bytes for us, or buffers for our bytes).
// what the guest's control messages said, for the vusb thread (step())
static SAID_READY: AtomicBool = AtomicBool::new(false);
static SAID_PORT_READY: AtomicBool = AtomicBool::new(false);
static GUEST_OPEN: AtomicBool = AtomicBool::new(false);
static SAID: AtomicBool = AtomicBool::new(false);
// the handshake as far as the vusb thread has taken it: 0 nothing, 1 the
// port announced, 2 named and opened from our side
static STAGE: AtomicU32 = AtomicU32::new(0);
static WANT_IRQ: AtomicBool = AtomicBool::new(false);

fn vc() -> &'static mut Vc {
    unsafe { &mut *core::ptr::addr_of_mut!(VC) }
}

fn driver_ok() -> bool {
    vc().status & 4 != 0
}

/// The helper in HOM3 Linux has the port open and the driver took named
/// ports: bytes can flow.
pub fn open() -> bool {
    driver_ok() && vc().drv_feat[0] & F_MULTIPORT != 0 && STAGE.load(Ordering::Acquire) == 2 && GUEST_OPEN.load(Ordering::Acquire)
}

/// A new guest: everything forgotten.
pub fn reset() {
    let v = vc();
    v.status = 0;
    v.dev_feat_sel = 0;
    v.drv_feat = [0; 2];
    v.drv_feat_sel = 0;
    v.qsel = 0;
    v.q = [Q0; NQ];
    forget();
    SAID.store(false, Ordering::Relaxed);
}
fn forget() {
    ISR.store(0, Ordering::Relaxed);
    IRQ.store(false, Ordering::Relaxed);
    SAID_READY.store(false, Ordering::Relaxed);
    SAID_PORT_READY.store(false, Ordering::Relaxed);
    GUEST_OPEN.store(false, Ordering::Relaxed);
    STAGE.store(0, Ordering::Release);
    WANT_IRQ.store(false, Ordering::Relaxed);
}

pub fn irq_take() -> bool {
    IRQ.swap(false, Ordering::AcqRel)
}

pub fn mmio(off: u64, write: bool, val: u64, size: u32) -> u64 {
    let v = vc();
    if off >= 0x100 {
        // struct virtio_console_config: cols u16, rows u16, max_nr_ports u32, emerg_wr u32
        let o = (off - 0x100) as usize;
        if write {
            return 0;
        }
        let cfg: [u8; 12] = [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        let mut r = 0u64;
        for k in 0..(size as usize).min(8) {
            if o + k < cfg.len() {
                r |= (cfg[o + k] as u64) << (8 * k);
            }
        }
        return r;
    }
    let w = val as u32;
    let qs = v.qsel as usize;
    match (off, write) {
        (0x000, false) => 0x7472_6976, // "virt"
        (0x004, false) => 2,           // version 2
        (0x008, false) => 3,           // console device
        (0x00C, false) => 0x484F_4D33, // vendor "HOM3"
        (0x010, false) => match v.dev_feat_sel {
            0 => F_MULTIPORT as u64,
            1 => 1, // bit 32: VIRTIO_F_VERSION_1
            _ => 0,
        },
        (0x014, true) => {
            v.dev_feat_sel = w;
            0
        }
        (0x020, true) => {
            if v.drv_feat_sel < 2 {
                v.drv_feat[v.drv_feat_sel as usize] = w;
            }
            0
        }
        (0x024, true) => {
            v.drv_feat_sel = w;
            0
        }
        (0x030, true) => {
            v.qsel = w;
            0
        }
        (0x034, false) => {
            if qs < NQ {
                QNUM_MAX as u64
            } else {
                0
            }
        }
        (0x038, true) => {
            if qs < NQ {
                v.q[qs].num = w.min(QNUM_MAX);
            }
            0
        }
        (0x044, false) => {
            if qs < NQ {
                v.q[qs].ready as u64
            } else {
                0
            }
        }
        (0x044, true) => {
            if qs < NQ {
                v.q[qs].ready = w & 1;
                if v.q[qs].ready == 0 {
                    v.q[qs].last_avail = 0;
                }
            }
            0
        }
        (0x050, true) => {
            // queue notify: its control messages are taken here and now (the
            // driver spins until they are); the data queues wake the thread
            if w as usize == CTXQ {
                control_from_guest();
            }
            crate::vusb::wake();
            0
        }
        (0x060, false) => ISR.load(Ordering::Acquire) as u64,
        (0x064, true) => {
            ISR.fetch_and(!w, Ordering::AcqRel);
            0
        }
        (0x070, false) => v.status as u64,
        (0x070, true) => {
            let was = v.status;
            v.status = w;
            if w == 0 {
                v.q = [Q0; NQ];
                v.drv_feat = [0; 2];
                forget();
            } else if w & 4 != 0 && was & 4 == 0 && !SAID.swap(true, Ordering::Relaxed) {
                puts("\n    vm: the guest's USB link is ready (virtio console, port hom3.usb)\n");
            }
            0
        }
        (0x080, true) => {
            if qs < NQ {
                v.q[qs].desc = (v.q[qs].desc & !0xFFFF_FFFF) | w as u64;
            }
            0
        }
        (0x084, true) => {
            if qs < NQ {
                v.q[qs].desc = (v.q[qs].desc & 0xFFFF_FFFF) | ((w as u64) << 32);
            }
            0
        }
        (0x090, true) => {
            if qs < NQ {
                v.q[qs].avail = (v.q[qs].avail & !0xFFFF_FFFF) | w as u64;
            }
            0
        }
        (0x094, true) => {
            if qs < NQ {
                v.q[qs].avail = (v.q[qs].avail & 0xFFFF_FFFF) | ((w as u64) << 32);
            }
            0
        }
        (0x0A0, true) => {
            if qs < NQ {
                v.q[qs].used = (v.q[qs].used & !0xFFFF_FFFF) | w as u64;
            }
            0
        }
        (0x0A4, true) => {
            if qs < NQ {
                v.q[qs].used = (v.q[qs].used & 0xFFFF_FFFF) | ((w as u64) << 32);
            }
            0
        }
        (0x0FC, false) => 0,
        _ => 0,
    }
}

/// A queue's rings as HOM3OS's addresses, when the guest set them up whole.
fn rings(q: &Q) -> Option<(usize, usize, usize, usize)> {
    let num = q.num as usize;
    if q.ready == 0 || num == 0 || num > QNUM_MAX as usize {
        return None;
    }
    match (host(q.desc, 16 * num as u64), host(q.avail, 4 + 2 * num as u64), host(q.used, 4 + 8 * num as u64)) {
        (Some(d), Some(a), Some(u)) => Some((d, a, u, num)),
        _ => None,
    }
}

/// The used ring: the entry, fenced, then the index the guest polls.
fn give_back(used: usize, num: usize, head: u32, len: u32) {
    let uidx = r16(used + 2);
    let e = used + 4 + 8 * (uidx as usize % num);
    w32(e, head);
    w32(e + 4, len);
    fence();
    w16(used + 2, uidx.wrapping_add(1));
    fence();
}

/// The next chain the guest made available on queue `qi`: its head, or None.
fn next_head(qi: usize, avail: usize, num: usize) -> Option<usize> {
    fence();
    let la = vc().q[qi].last_avail;
    if la == r16(avail + 2) {
        return None;
    }
    let head = r16(avail + 4 + 2 * (la as usize % num)) as usize;
    vc().q[qi].last_avail = la.wrapping_add(1);
    Some(head)
}

/// What a control message said: (event, value) for port 0 or for the device.
pub fn control_event(id: u32, event: u16, value: u16) {
    match event {
        EV_DEVICE_READY if value == 1 => SAID_READY.store(true, Ordering::Release),
        EV_PORT_READY if id == 0 && value == 1 => SAID_PORT_READY.store(true, Ordering::Release),
        EV_PORT_OPEN if id == 0 => GUEST_OPEN.store(value != 0, Ordering::Release),
        _ => {}
    }
}

/// The guest's control messages, taken on its own exit (it waits for each).
fn control_from_guest() {
    let (desc_t, avail, used, num) = match rings(&vc().q[CTXQ]) {
        Some(r) => r,
        None => return,
    };
    let mut k = 0;
    while k < num {
        let head = match next_head(CTXQ, avail, num) {
            Some(h) => h,
            None => break,
        };
        if head < num {
            let d = desc_t + 16 * head;
            let (addr, len, flags) = (r64(d), r32(d + 8), r16(d + 12));
            if flags & F_WRITE == 0 && len >= 8 {
                if let Some(h) = host(addr, 8) {
                    control_event(r32(h), r16(h + 4), r16(h + 6));
                }
            }
        }
        give_back(used, num, head as u32, 0);
        k += 1;
    }
}

/// One control message to the guest, with the port's name after it when
/// `name`. False when the guest has no buffer for it yet.
fn control_to_guest(event: u16, value: u16, name: bool) -> bool {
    let (desc_t, avail, used, num) = match rings(&vc().q[CRXQ]) {
        Some(r) => r,
        None => return false,
    };
    let head = match next_head(CRXQ, avail, num) {
        Some(h) => h,
        None => return false,
    };
    let mut written = 0u32;
    if head < num {
        let d = desc_t + 16 * head;
        let (addr, len, flags) = (r64(d), r32(d + 8), r16(d + 12));
        let n = if name { PORT_NAME.len() } else { 0 };
        if flags & F_WRITE != 0 && len as usize >= 8 + n {
            if let Some(h) = host(addr, 8 + n as u64) {
                w32(h, 0); // port 0
                w16(h + 4, event);
                w16(h + 6, value);
                for (i, b) in PORT_NAME.as_bytes().iter().enumerate().take(n) {
                    unsafe { core::ptr::write_volatile((h + 8 + i) as *mut u8, *b) };
                }
                written = 8 + n as u32;
            }
        }
    }
    give_back(used, num, head as u32, written);
    WANT_IRQ.store(true, Ordering::Release);
    true
}

/// The handshake, a step at a time (the vusb thread): the port announced
/// once the driver is ready, named and opened once the driver made it.
pub fn step() {
    if !driver_ok() || vc().drv_feat[0] & F_MULTIPORT == 0 {
        return;
    }
    let stage = STAGE.load(Ordering::Acquire);
    if stage == 0 && SAID_READY.load(Ordering::Acquire) {
        if control_to_guest(EV_PORT_ADD, 0, false) {
            STAGE.store(1, Ordering::Release);
        }
    } else if stage == 1 && SAID_PORT_READY.load(Ordering::Acquire) {
        // the name first (udev makes /dev/virtio-ports/hom3.usb from it), then our side open
        if control_to_guest(EV_PORT_NAME, 1, true) && control_to_guest(EV_PORT_OPEN, 1, false) {
            STAGE.store(2, Ordering::Release);
        }
    }
}

/// The next chain of bytes from the guest, copied to `buf`. None when there
/// is none, or when it does not fit `buf` (it stays for the next call, with
/// more room); Some(0) for a chain that could never be right (dropped).
pub fn read_into(buf: &mut [u8]) -> Option<usize> {
    if !driver_ok() {
        return None;
    }
    let (desc_t, avail, used, num) = rings(&vc().q[TXQ])?;
    fence();
    let la = vc().q[TXQ].last_avail;
    if la == r16(avail + 2) {
        return None;
    }
    let head = r16(avail + 4 + 2 * (la as usize % num)) as usize;
    // measure first: a chain is taken whole or left whole
    let mut total = 0usize;
    let mut bad = head >= num;
    let mut i = head;
    let mut steps = 0;
    while !bad {
        let d = desc_t + 16 * i;
        let (len, flags, next) = (r32(d + 8) as usize, r16(d + 12), r16(d + 14) as usize);
        if flags & F_WRITE != 0 {
            bad = true;
            break;
        }
        total += len;
        steps += 1;
        if flags & F_NEXT == 0 {
            break;
        }
        if steps >= CHAIN_DESCS || next >= num || total > CHAIN_MAX {
            bad = true;
            break;
        }
        i = next;
    }
    if total > CHAIN_MAX {
        bad = true;
    }
    if !bad && total > buf.len() {
        return None;
    }
    vc().q[TXQ].last_avail = la.wrapping_add(1);
    let mut got = 0usize;
    if !bad {
        let mut i = head;
        loop {
            let d = desc_t + 16 * i;
            let (addr, len, flags, next) = (r64(d), r32(d + 8) as usize, r16(d + 12), r16(d + 14) as usize);
            match host(addr, len as u64) {
                Some(h) if got + len <= buf.len() => {
                    unsafe { core::ptr::copy_nonoverlapping(h as *const u8, buf.as_mut_ptr().add(got), len) };
                    got += len;
                }
                _ => {
                    got = 0;
                    break;
                }
            }
            if flags & F_NEXT == 0 {
                break;
            }
            i = next;
        }
    }
    give_back(used, num, head as u32, 0);
    WANT_IRQ.store(true, Ordering::Release);
    Some(got)
}

/// Bytes to the guest, into as many of its buffers as it has waiting.
/// Returns how many went; the rest is the caller's to offer again.
pub fn write(data: &[u8]) -> usize {
    if !open() {
        return 0;
    }
    let (desc_t, avail, used, num) = match rings(&vc().q[RXQ]) {
        Some(r) => r,
        None => return 0,
    };
    let mut sent = 0usize;
    while sent < data.len() {
        let head = match next_head(RXQ, avail, num) {
            Some(h) => h,
            None => break,
        };
        let mut written = 0usize;
        if head < num {
            let d = desc_t + 16 * head;
            let (addr, len, flags) = (r64(d), r32(d + 8) as usize, r16(d + 12));
            if flags & F_WRITE != 0 && len > 0 {
                let n = len.min(data.len() - sent);
                if let Some(h) = host(addr, n as u64) {
                    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr().add(sent), h as *mut u8, n) };
                    written = n;
                }
            }
        }
        give_back(used, num, head as u32, written as u32);
        WANT_IRQ.store(true, Ordering::Release);
        sent += written;
        if written == 0 {
            break; // a buffer we could not use: not a loop to spin in
        }
    }
    sent
}

/// The guest is told once, after a pass that gave it something.
pub fn flush_irq() {
    if WANT_IRQ.swap(false, Ordering::AcqRel) {
        ISR.fetch_or(1, Ordering::AcqRel);
        IRQ.store(true, Ordering::Release);
        crate::hv::irq_poke(INTID);
    }
}
