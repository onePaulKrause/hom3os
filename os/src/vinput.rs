//! The guest's keyboard, mouse and touch: three virtio-input
//! devices (virtio 1.x, device 18) on the guest's virtio-mmio bus beside its
//! disk. HOM3OS feeds them only while the guest's screen is up: the keys as
//! Linux key codes (usb.rs maps them for programs already), the mouse as an
//! absolute pointer at the arrow's place (as QEMU's virtio tablet does), the
//! panel as a single-touch screen (INPUT_PROP_DIRECT: GNOME's touch mode). The
//! top band stays HOM3OS's. When the guest's screen comes down, every key,
//! button and finger it still holds is let go, so nothing sticks there.
//!
//! The registers are written on the guest's core (its exits, hv.rs); the
//! events are made and delivered on core 0 (the main loop), as the disk's
//! requests are. A report (its events, then SYN_REPORT) is queued whole or
//! dropped whole, never split; while the guest's driver is not up, nothing is
//! queued (no stale input arrives later).

use crate::vblk::{fence, host, r16, r32, r64, w16, w32};
use crate::{put_dec, puts};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub const N: usize = 3;
pub const KBD: usize = 0;
pub const MOUSE: usize = 1;
pub const TOUCH: usize = 2;
/// Their windows on the guest's bus (after the disk's at 0x0A00_0000) and
/// interrupts (after the disk's 34), one each.
pub const IPA_KBD: u64 = 0x0A00_0200;
pub const IPA_MOUSE: u64 = 0x0A00_0400;
pub const IPA_TOUCH: u64 = 0x0A00_0600;
pub const SIZE: u64 = 0x200;
pub const INTID_KBD: u32 = 35;
pub const INTID_MOUSE: u32 = 36;
pub const INTID_TOUCH: u32 = 37;
pub const IPA: [u64; N] = [IPA_KBD, IPA_MOUSE, IPA_TOUCH];
pub const INTID: [u32; N] = [INTID_KBD, INTID_MOUSE, INTID_TOUCH];
const NAME: [&str; N] = ["HOM3 keyboard", "HOM3 mouse", "HOM3 touch"];
const SAY: [&str; N] = ["keyboard", "mouse", "touch"];
/// The guest's screen is the panel's: the pointer's and the touch's range.
pub const W: u32 = 800;
pub const H: u32 = 1280;

const QNUM_MAX: u32 = 64;
const EVQ: usize = 0; // device to driver: the events
const STQ: usize = 1; // driver to device: LEDs and the like (taken back, not used)
const F_WRITE: u16 = 2;

// Linux's input codes (include/uapi/linux/input-event-codes.h)
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const EV_REP: u16 = 0x14;
const SYN_REPORT: u16 = 0;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_TOUCH: u16 = 0x14a;
const REL_WHEEL: u16 = 0x08;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const INPUT_PROP_DIRECT: u16 = 0x01;
const BUS_VIRTUAL: u16 = 0x06;

// the config's selectors (virtio spec 5.8.5)
const CFG_ID_NAME: u8 = 0x01;
const CFG_ID_SERIAL: u8 = 0x02;
const CFG_ID_DEVIDS: u8 = 0x03;
const CFG_PROP_BITS: u8 = 0x10;
const CFG_EV_BITS: u8 = 0x11;
const CFG_ABS_INFO: u8 = 0x12;

// ---------------------------------------------------------------- registers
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

struct Vi {
    status: u32,
    dev_feat_sel: u32,
    drv_feat: [u32; 2],
    drv_feat_sel: u32,
    qsel: u32,
    q: [Q; 2],
    sel: u8,
    sub: u8,
}
const VI0: Vi = Vi { status: 0, dev_feat_sel: 0, drv_feat: [0; 2], drv_feat_sel: 0, qsel: 0, q: [Q0; 2], sel: 0, sub: 0 };
static mut VI: [Vi; N] = [VI0, VI0, VI0];
static ISR: [AtomicU32; N] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
static IRQ: [AtomicBool; N] = [AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false)];
static ST_KICK: [AtomicBool; N] = [AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false)];
static CLEAR: [AtomicBool; N] = [AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false)];
static SAID: [AtomicBool; N] = [AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false)];
static RELEASE: AtomicBool = AtomicBool::new(false);
static DELIVERED: AtomicU32 = AtomicU32::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);

fn vi(i: usize) -> &'static mut Vi {
    unsafe { &mut (*core::ptr::addr_of_mut!(VI))[i] }
}

/// Which device's window an address of the guest's falls in.
pub fn which(ipa: u64) -> Option<usize> {
    let mut i = 0;
    while i < N {
        if ipa >= IPA[i] && ipa < IPA[i] + SIZE {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// The guest's access to device `i`'s registers (its core, at an exit).
pub fn mmio(i: usize, off: u64, write: bool, val: u64, size: u32) -> u64 {
    let v = vi(i);
    if off >= 0x100 {
        return config(i, v, (off - 0x100) as usize, write, val, size);
    }
    let w = val as u32;
    let qs = v.qsel as usize;
    match (off, write) {
        (0x000, false) => 0x7472_6976, // "virt"
        (0x004, false) => 2,           // version 2
        (0x008, false) => 18,          // input device
        (0x00C, false) => 0x484F_4D33, // vendor "HOM3"
        (0x010, false) => {
            if v.dev_feat_sel == 1 {
                1 // bit 32: VIRTIO_F_VERSION_1 (the only feature offered; the driver requires it)
            } else {
                0
            }
        }
        (0x014, true) => {
            v.dev_feat_sel = w;
            0
        }
        (0x020, false) => v.drv_feat[v.drv_feat_sel.min(1) as usize] as u64,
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
            if qs < 2 {
                QNUM_MAX as u64 // both queues: the driver will not start without its status queue
            } else {
                0
            }
        }
        (0x038, true) => {
            if qs < 2 {
                v.q[qs].num = w.min(QNUM_MAX);
            }
            0
        }
        (0x044, false) => {
            if qs < 2 {
                v.q[qs].ready as u64
            } else {
                0
            }
        }
        (0x044, true) => {
            if qs < 2 {
                v.q[qs].ready = w & 1;
                if v.q[qs].ready == 0 {
                    v.q[qs].last_avail = 0;
                }
            }
            0
        }
        (0x050, true) => {
            // queue notify: new event buffers are looked at every pass; the
            // status queue's entries are taken back at core 0's next pass
            if w as usize == STQ {
                ST_KICK[i].store(true, Ordering::Release);
            }
            0
        }
        (0x060, false) => ISR[i].load(Ordering::Acquire) as u64,
        (0x064, true) => {
            ISR[i].fetch_and(!w, Ordering::AcqRel);
            0
        }
        (0x070, false) => v.status as u64,
        (0x070, true) => {
            let was = v.status;
            v.status = w;
            if w == 0 {
                // reset
                v.q = [Q0; 2];
                v.drv_feat = [0; 2];
                ISR[i].store(0, Ordering::Relaxed);
                IRQ[i].store(false, Ordering::Relaxed);
                CLEAR[i].store(true, Ordering::Release);
            } else if w & 4 != 0 && was & 4 == 0 && !SAID[i].swap(true, Ordering::Relaxed) {
                puts("\n    vm: the guest's ");
                puts(SAY[i]);
                puts(" is ready (virtio input)\n");
            }
            0
        }
        (0x080, true) => {
            if qs < 2 {
                v.q[qs].desc = (v.q[qs].desc & !0xFFFF_FFFF) | w as u64;
            }
            0
        }
        (0x084, true) => {
            if qs < 2 {
                v.q[qs].desc = (v.q[qs].desc & 0xFFFF_FFFF) | ((w as u64) << 32);
            }
            0
        }
        (0x090, true) => {
            if qs < 2 {
                v.q[qs].avail = (v.q[qs].avail & !0xFFFF_FFFF) | w as u64;
            }
            0
        }
        (0x094, true) => {
            if qs < 2 {
                v.q[qs].avail = (v.q[qs].avail & 0xFFFF_FFFF) | ((w as u64) << 32);
            }
            0
        }
        (0x0A0, true) => {
            if qs < 2 {
                v.q[qs].used = (v.q[qs].used & !0xFFFF_FFFF) | w as u64;
            }
            0
        }
        (0x0A4, true) => {
            if qs < 2 {
                v.q[qs].used = (v.q[qs].used & 0xFFFF_FFFF) | ((w as u64) << 32);
            }
            0
        }
        (0x0FC, false) => 0, // config generation: the answers never change
        _ => 0,
    }
}

/// The config space (struct virtio_input_config): select at 0, subsel at 1,
/// size at 2, the answer's 128 bytes at 8; read in pieces of any width.
fn config(i: usize, v: &mut Vi, o: usize, write: bool, val: u64, size: u32) -> u64 {
    if write {
        let mut k = 0usize;
        while k < size as usize && k < 8 {
            let b = (val >> (8 * k)) as u8;
            match o + k {
                0 => v.sel = b,
                1 => v.sub = b,
                _ => {}
            }
            k += 1;
        }
        return 0;
    }
    let mut u = [0u8; 128];
    let n = cfg(i, v.sel, v.sub, &mut u);
    let mut r = 0u64;
    let mut k = 0usize;
    while k < size as usize && k < 8 {
        let p = o + k;
        let b = match p {
            0 => v.sel,
            1 => v.sub,
            2 => n,
            8..=135 => u[p - 8],
            _ => 0,
        };
        r |= (b as u64) << (8 * k);
        k += 1;
    }
    r
}

/// The answer to (select, subsel) for device `i`: its bytes in `u`, its size
/// (0: nothing to say, which is how a device says "not this").
fn cfg(i: usize, sel: u8, sub: u8, u: &mut [u8; 128]) -> u8 {
    match sel {
        CFG_ID_NAME if sub == 0 => put_str(u, NAME[i]),
        CFG_ID_SERIAL if sub == 0 => put_str(u, "hom3"),
        CFG_ID_DEVIDS if sub == 0 => {
            // bustype, vendor, product, version
            let ids: [u16; 4] = [BUS_VIRTUAL, 0, 1 + i as u16, 1];
            for (k, x) in ids.iter().enumerate() {
                u[2 * k..2 * k + 2].copy_from_slice(&x.to_le_bytes());
            }
            8
        }
        CFG_PROP_BITS if sub == 0 => {
            if i == TOUCH {
                set(u, INPUT_PROP_DIRECT)
            } else {
                0
            }
        }
        CFG_EV_BITS => ev_bits(i, sub as u16, u),
        CFG_ABS_INFO if i != KBD && (sub as u16 == ABS_X || sub as u16 == ABS_Y) => {
            let max = if sub as u16 == ABS_X { W - 1 } else { H - 1 };
            let info: [u32; 5] = [0, max, 0, 0, 0]; // min, max, fuzz, flat, res
            for (k, x) in info.iter().enumerate() {
                u[4 * k..4 * k + 4].copy_from_slice(&x.to_le_bytes());
            }
            20
        }
        _ => 0,
    }
}

fn put_str(u: &mut [u8; 128], s: &str) -> u8 {
    let b = s.as_bytes();
    let n = b.len().min(128);
    u[..n].copy_from_slice(&b[..n]);
    n as u8
}

/// Bit `bit` set in the bitmap; the bytes the bitmap then needs.
fn set(u: &mut [u8; 128], bit: u16) -> u8 {
    u[(bit / 8) as usize] |= 1 << (bit % 8);
    (bit / 8 + 1) as u8
}

/// What each device sends, by event type.
fn ev_bits(i: usize, ty: u16, u: &mut [u8; 128]) -> u8 {
    let mut n = 0u8;
    match (i, ty) {
        (KBD, EV_KEY) => {
            let mut c = 0u32;
            while c < 256 {
                let k = crate::usb::usage_to_key(c as u8);
                if k != 0 && k < 256 {
                    n = n.max(set(u, k));
                }
                c += 1;
            }
            for &k in crate::usb::MOD_CODES.iter() {
                n = n.max(set(u, k));
            }
        }
        (KBD, EV_REP) => n = 1, // the guest repeats a held key itself
        (MOUSE, EV_KEY) => {
            for b in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE] {
                n = n.max(set(u, b));
            }
        }
        (MOUSE, EV_REL) => n = set(u, REL_WHEEL),
        (MOUSE, EV_ABS) | (TOUCH, EV_ABS) => n = set(u, ABS_X).max(set(u, ABS_Y)),
        (TOUCH, EV_KEY) => n = set(u, BTN_TOUCH),
        _ => {}
    }
    n
}

/// The guest's interrupt for device `i` waits to be offered: taken once, by
/// whichever of the guest's CPUs looks first (hv.rs sync), in one atomic step.
pub fn irq_take(i: usize) -> bool {
    IRQ[i].swap(false, Ordering::AcqRel)
}

/// Events delivered and reports dropped since the guest started (`vm info`).
pub fn counts() -> (u32, u32) {
    (DELIVERED.load(Ordering::Relaxed), DROPPED.load(Ordering::Relaxed))
}

// ---------------------------------------------------------------- events (core 0)
#[derive(Clone, Copy)]
struct Ev {
    t: u16,
    c: u16,
    v: u32,
}
const E0: Ev = Ev { t: 0, c: 0, v: 0 };
const PEND: usize = 256;

struct St {
    q: [[Ev; PEND]; N],
    head: [usize; N], // next to deliver
    tail: [usize; N], // next free
    keys: [u32; 8],   // keyboard codes held (0..255)
    btns: u8,         // mouse buttons held (left, right, middle)
    touching: bool,
}
static mut ST: St = St { q: [[E0; PEND]; N], head: [0; N], tail: [0; N], keys: [0; 8], btns: 0, touching: false };

fn st() -> &'static mut St {
    unsafe { &mut *core::ptr::addr_of_mut!(ST) }
}

/// The guest's driver has device `i` up (DRIVER_OK, its event queue ready).
fn live(i: usize) -> bool {
    let v = vi(i);
    v.status & 4 != 0 && v.q[EVQ].ready == 1
}

/// One report: its events, then SYN_REPORT; queued whole or not at all.
fn report(i: usize, evs: &[Ev]) {
    if !live(i) {
        return;
    }
    let s = st();
    let used = (s.tail[i] + PEND - s.head[i]) % PEND;
    if PEND - 1 - used < evs.len() + 1 {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    for e in evs.iter().chain([Ev { t: EV_SYN, c: SYN_REPORT, v: 0 }].iter()) {
        let t = s.tail[i];
        s.q[i][t] = *e;
        s.tail[i] = (t + 1) % PEND;
    }
}

/// The guest's keyboard driver is up: keys reach the guest.
pub fn keyboard_live() -> bool {
    live(KBD)
}

const KEY_LEFTALT: u16 = 56;
const KEY_SYSRQ: u16 = 99;

/// Alt+SysRq+`code`, typed on the guest's keyboard (core 0): the chord the
/// guest's kernel answers itself, whatever holds its screen (hv.rs, the stop
/// that leaves its disk clean). Six key events, each its own report.
pub fn sysrq(code: u16) {
    for (c, down) in [(KEY_LEFTALT, true), (KEY_SYSRQ, true), (code, true), (code, false), (KEY_SYSRQ, false), (KEY_LEFTALT, false)] {
        key(c, down);
    }
}

/// A key from a USB keyboard while the guest's screen is up (screen.rs).
pub fn key(code: u16, down: bool) {
    if code == 0 || code >= 256 {
        return;
    }
    let s = st();
    let (w, b) = ((code / 32) as usize, 1u32 << (code % 32));
    if down {
        s.keys[w] |= b;
    } else {
        s.keys[w] &= !b;
    }
    report(KBD, &[Ev { t: EV_KEY, c: code, v: down as u32 }]);
}

/// A mouse report while the guest's screen is up (usb.rs): the arrow's place
/// on the panel, the three buttons as bits (left 1, right 2, middle 4), the
/// wheel's clicks.
pub fn mouse(x: i32, y: i32, buttons: u8, wheel: i32) {
    let s = st();
    let mut evs = [E0; 6];
    let mut n = 0usize;
    evs[n] = Ev { t: EV_ABS, c: ABS_X, v: x.clamp(0, W as i32 - 1) as u32 };
    n += 1;
    evs[n] = Ev { t: EV_ABS, c: ABS_Y, v: y.clamp(0, H as i32 - 1) as u32 };
    n += 1;
    let b = buttons & 7;
    let changed = b ^ s.btns;
    for (k, code) in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE].iter().enumerate() {
        if changed & (1 << k) != 0 {
            evs[n] = Ev { t: EV_KEY, c: *code, v: ((b >> k) & 1) as u32 };
            n += 1;
        }
    }
    if wheel != 0 {
        evs[n] = Ev { t: EV_REL, c: REL_WHEEL, v: wheel as u32 };
        n += 1;
    }
    s.btns = b;
    report(MOUSE, &evs[..n]);
}

/// The finger on the guest's part of the panel (main.rs): where it is, or
/// None when it lifts.
pub fn touch(at: Option<(u32, u32)>) {
    let s = st();
    match at {
        Some((x, y)) => {
            let mut evs = [E0; 3];
            evs[0] = Ev { t: EV_ABS, c: ABS_X, v: x.min(W - 1) };
            evs[1] = Ev { t: EV_ABS, c: ABS_Y, v: y.min(H - 1) };
            let mut n = 2usize;
            if !s.touching {
                evs[n] = Ev { t: EV_KEY, c: BTN_TOUCH, v: 1 };
                n += 1;
                s.touching = true;
            }
            report(TOUCH, &evs[..n]);
        }
        None => {
            if s.touching {
                s.touching = false;
                report(TOUCH, &[Ev { t: EV_KEY, c: BTN_TOUCH, v: 0 }]);
            }
        }
    }
}

/// The guest's screen comes down (screen.rs hide_vm, any core): core 0 lets
/// go of every key, button and finger the guest still holds, at its next pass.
pub fn release_all() {
    RELEASE.store(true, Ordering::Release);
}

/// Before a guest starts (hv.rs, core 0): fresh devices, nothing queued or held.
pub fn reset() {
    for i in 0..N {
        *vi(i) = VI0;
        ISR[i].store(0, Ordering::Relaxed);
        IRQ[i].store(false, Ordering::Relaxed);
        ST_KICK[i].store(false, Ordering::Relaxed);
        CLEAR[i].store(false, Ordering::Relaxed);
    }
    let s = st();
    s.head = [0; N];
    s.tail = [0; N];
    s.keys = [0; 8];
    s.btns = 0;
    s.touching = false;
    RELEASE.store(false, Ordering::Relaxed);
    DELIVERED.store(0, Ordering::Relaxed);
    DROPPED.store(0, Ordering::Relaxed);
}

/// Core 0, each main-loop pass: what HOM3OS let go of, the queued events into
/// the buffers the guest's driver gave, the status queue taken back.
pub fn tick() {
    if RELEASE.swap(false, Ordering::AcqRel) {
        // what is held, taken out first (no reference to the state is kept
        // across the reports, which take it themselves)
        let (keys, btns) = {
            let s = st();
            let held = (s.keys, s.btns);
            s.keys = [0; 8];
            s.btns = 0;
            held
        };
        for (w, &word) in keys.iter().enumerate() {
            let mut m = word;
            while m != 0 {
                let b = m.trailing_zeros();
                m &= m - 1;
                report(KBD, &[Ev { t: EV_KEY, c: (w as u32 * 32 + b) as u16, v: 0 }]);
            }
        }
        let mut evs = [E0; 3];
        let mut n = 0usize;
        for (k, code) in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE].iter().enumerate() {
            if btns & (1 << k) != 0 {
                evs[n] = Ev { t: EV_KEY, c: *code, v: 0 };
                n += 1;
            }
        }
        if n > 0 {
            report(MOUSE, &evs[..n]);
        }
        touch(None);
    }
    for i in 0..N {
        if CLEAR[i].swap(false, Ordering::AcqRel) {
            let s = st();
            s.head[i] = s.tail[i]; // the driver reset: what was queued is stale
        }
        let mut any = deliver(i);
        if ST_KICK[i].swap(false, Ordering::AcqRel) {
            any |= take_status(i);
        }
        if any {
            ISR[i].fetch_or(1, Ordering::AcqRel);
            IRQ[i].store(true, Ordering::Release);
            crate::hv::irq_poke(INTID[i]); // the guest CPU this interrupt is routed to looks now
        }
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

/// Queued events into the event queue's buffers, one 8-byte event each
/// (struct virtio_input_event: type u16, code u16, value u32, little-endian).
fn deliver(i: usize) -> bool {
    let s = st();
    if s.head[i] == s.tail[i] || vi(i).status & 4 == 0 {
        return false;
    }
    let (desc_t, avail, used, num) = match rings(&vi(i).q[EVQ]) {
        Some(r) => r,
        None => return false,
    };
    let mut any = false;
    while s.head[i] != s.tail[i] {
        fence();
        let la = vi(i).q[EVQ].last_avail;
        if la == r16(avail + 2) {
            break; // no buffer yet: the rest waits for the driver's next ones
        }
        let head = r16(avail + 4 + 2 * (la as usize % num)) as usize;
        vi(i).q[EVQ].last_avail = la.wrapping_add(1);
        let mut written = 0u32;
        if head < num {
            let d = desc_t + 16 * head;
            let (addr, len, flags) = (r64(d), r32(d + 8), r16(d + 12));
            if flags & F_WRITE != 0 && len >= 8 {
                if let Some(h) = host(addr, 8) {
                    let e = s.q[i][s.head[i]];
                    w16(h, e.t);
                    w16(h + 2, e.c);
                    w32(h + 4, e.v);
                    s.head[i] = (s.head[i] + 1) % PEND;
                    written = 8;
                    DELIVERED.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        give_back(used, num, head as u32, written); // a bad buffer goes back empty; its event stays queued
        any = true;
    }
    any
}

/// The status queue's entries (LEDs and the like) taken and given back unread.
fn take_status(i: usize) -> bool {
    let (_, avail, used, num) = match rings(&vi(i).q[STQ]) {
        Some(r) => r,
        None => return false,
    };
    let mut any = false;
    let mut k = 0;
    while k < num {
        fence();
        let la = vi(i).q[STQ].last_avail;
        if la == r16(avail + 2) {
            break;
        }
        let head = r16(avail + 4 + 2 * (la as usize % num)) as u32;
        vi(i).q[STQ].last_avail = la.wrapping_add(1);
        give_back(used, num, head, 0);
        any = true;
        k += 1;
    }
    any
}

/// `vm info`: the input line.
pub fn say_counts() {
    let (d, x) = counts();
    puts("; input events ");
    put_dec(d);
    if x != 0 {
        puts(" (reports dropped ");
        put_dec(x);
        puts(")");
    }
}
