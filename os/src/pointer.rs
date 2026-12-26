//! /dev/input/event1: the USB mouse as an evdev pointer for programs. An
//! absolute pointer in panel coordinates (ABS_X, ABS_Y: exactly where
//! HOM3OS draws the dot, so a program's pointer and the dot never part),
//! three buttons (BTN_LEFT, BTN_RIGHT, BTN_MIDDLE) and the wheel
//! (REL_WHEEL), each report ended by SYN_REPORT, in the 24-byte input_event
//! layout event0 uses. The left button is ALSO a tap on the program's page
//! through event0 (usb.rs), whether or not this node is open: programs read
//! clicks there (the engine does) and take the wheel, the other buttons and
//! the position here. BTN_LEFT is reported here too, for a program that
//! wants it; one that also reads event0 should ignore it. HOM3OS's own
//! screens take clicks as taps as well.
use crate::{gic, sched, time};

const EINVAL: i64 = 22;
const EAGAIN: i64 = 11;
const EINTR: i64 = 4;
const EFAULT: i64 = 14;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const REL_WHEEL: u16 = 0x08;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;

const QN: usize = 256;
static mut Q: [[u8; 24]; QN] = [[0; 24]; QN];
static mut QH: usize = 0;
static mut QT: usize = 0;
static mut OPEN: u32 = 0;
static mut X: i32 = 0;
static mut Y: i32 = 0;
static mut BTNS: u8 = 0; // bit 0 left, 1 right, 2 middle
static mut CLOCK_MONO: bool = false;
static mut VID: u16 = 0;
static mut PID: u16 = 0;

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

fn chan() -> u64 {
    core::ptr::addr_of!(Q) as u64
}

/// A program opened the node / closed it.
pub fn opened() {
    gic::critical(|| wv(core::ptr::addr_of_mut!(OPEN), rv(core::ptr::addr_of!(OPEN)) + 1));
}
pub fn closed() {
    gic::critical(|| {
        let n = rv(core::ptr::addr_of!(OPEN));
        wv(core::ptr::addr_of_mut!(OPEN), n.saturating_sub(1));
    });
}
/// A program holds the node: it takes the mouse's buttons itself.
pub fn held() -> bool {
    rv(core::ptr::addr_of!(OPEN)) > 0
}

/// usb.rs: the mouse that reports (for EVIOCGID).
pub fn device(vid: u16, pid: u16) {
    wv(core::ptr::addr_of_mut!(VID), vid);
    wv(core::ptr::addr_of_mut!(PID), pid);
}

fn now_ns() -> u64 {
    let f = time::cntfrq().max(1) as u128;
    ((time::cntpct() as u128) * 1_000_000_000 / f) as u64
}

fn user_ok(p: usize, len: usize) -> bool {
    len == 0 || crate::proc::in_user(p, len)
}

fn user_mut(p: u64, len: usize) -> Option<&'static mut [u8]> {
    if p == 0 || !user_ok(p as usize, len) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut(p as *mut u8, len) })
}

fn user_ref(p: u64, len: usize) -> Option<&'static [u8]> {
    if p == 0 || !user_ok(p as usize, len) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(p as *const u8, len) })
}

fn stamp() -> (i64, i64) {
    let mut ns = now_ns();
    if !rv(core::ptr::addr_of!(CLOCK_MONO)) {
        let w = crate::rtc::wall_offset();
        ns = ns.saturating_add(w.saturating_mul(1_000_000_000));
    }
    ((ns / 1_000_000_000) as i64, ((ns % 1_000_000_000) / 1000) as i64)
}

unsafe fn write_ev(ts: (i64, i64), ty: u16, code: u16, value: i32) {
    let e = &mut *(core::ptr::addr_of_mut!(Q) as *mut [u8; 24]).add(QT);
    e[0..8].copy_from_slice(&ts.0.to_le_bytes());
    e[8..16].copy_from_slice(&ts.1.to_le_bytes());
    e[16..18].copy_from_slice(&ty.to_le_bytes());
    e[18..20].copy_from_slice(&code.to_le_bytes());
    e[20..24].copy_from_slice(&value.to_le_bytes());
    QT = (QT + 1) % QN;
}

/// One event; a full queue drops what is queued and tells the reader to resync.
fn push(ts: (i64, i64), ty: u16, code: u16, value: i32) {
    unsafe {
        let next = (QT + 1) % QN;
        if next == QH {
            QH = 0;
            QT = 0;
            write_ev(ts, EV_SYN, SYN_DROPPED, 0);
            return;
        }
        write_ev(ts, ty, code, value);
    }
}

/// usb.rs, on every mouse report: the dot's position (panel coordinates),
/// the buttons (bit 0 left, 1 right, 2 middle) and the wheel's steps. Only
/// what changed is queued, then SYN_REPORT; nothing while no program holds
/// the node (no queue fills for nobody).
pub fn report(x: i32, y: i32, buttons: u8, wheel: i32) {
    if !held() {
        gic::critical(|| {
            wv(core::ptr::addr_of_mut!(X), x);
            wv(core::ptr::addr_of_mut!(Y), y);
            wv(core::ptr::addr_of_mut!(BTNS), buttons);
        });
        return;
    }
    let ts = stamp();
    let any = gic::critical(|| {
        let mut any = false;
        if rv(core::ptr::addr_of!(X)) != x {
            push(ts, EV_ABS, ABS_X, x);
            wv(core::ptr::addr_of_mut!(X), x);
            any = true;
        }
        if rv(core::ptr::addr_of!(Y)) != y {
            push(ts, EV_ABS, ABS_Y, y);
            wv(core::ptr::addr_of_mut!(Y), y);
            any = true;
        }
        let was = rv(core::ptr::addr_of!(BTNS));
        for (bit, code) in [(0u8, BTN_LEFT), (1, BTN_RIGHT), (2, BTN_MIDDLE)] {
            let now = buttons >> bit & 1;
            if now != was >> bit & 1 {
                push(ts, EV_KEY, code, now as i32);
                any = true;
            }
        }
        wv(core::ptr::addr_of_mut!(BTNS), buttons);
        if wheel != 0 {
            push(ts, EV_REL, REL_WHEEL, wheel);
            any = true;
        }
        if any {
            push(ts, EV_SYN, SYN_REPORT, 0);
        }
        any
    });
    if any {
        sched::wake(chan(), usize::MAX);
    }
}

pub fn pending() -> bool {
    gic::critical(|| unsafe { QH != QT })
}

pub fn read(out: &mut [u8], nonblock: bool) -> i64 {
    let max = out.len() / 24;
    if max == 0 {
        return -EINVAL;
    }
    loop {
        let n = gic::critical(|| unsafe {
            let mut n = 0;
            while n < max && QH != QT {
                let src = &*(core::ptr::addr_of!(Q) as *const [u8; 24]).add(QH);
                out[n * 24..n * 24 + 24].copy_from_slice(src);
                QH = (QH + 1) % QN;
                n += 1;
            }
            n
        });
        if n > 0 {
            return (n * 24) as i64;
        }
        if nonblock {
            return -EAGAIN;
        }
        if crate::proc::exiting() {
            return -EINTR;
        }
        let _ = sched::block(chan(), Some(100));
    }
}

fn set_bit(b: &mut [u8], bit: usize) {
    if bit / 8 < b.len() {
        b[bit / 8] |= 1 << (bit % 8);
    }
}

/// The evdev ioctls a pointer program uses (the same numbers as event0's).
pub fn ioctl(req: u64, arg: u64) -> i64 {
    let dir = (req >> 30) & 3;
    let size = ((req >> 16) & 0x3FFF) as usize;
    let ty = (req >> 8) & 0xFF;
    let nr = req & 0xFF;
    if ty != b'E' as u64 {
        return -EINVAL;
    }
    if dir == 1 {
        let v = match user_ref(arg, 4) {
            Some(b) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => return -EFAULT,
        };
        return match nr {
            0x90 => 0, // EVIOCGRAB: the program alone reads this node anyway
            0xA0 => {
                match v {
                    0 => wv(core::ptr::addr_of_mut!(CLOCK_MONO), false),
                    1 | 7 => wv(core::ptr::addr_of_mut!(CLOCK_MONO), true),
                    _ => return -EINVAL,
                }
                0
            }
            _ => -EINVAL,
        };
    }
    if dir != 2 || size == 0 {
        return -EINVAL;
    }
    let out = match user_mut(arg, size) {
        Some(b) => b,
        None => return -EFAULT,
    };
    for x in out.iter_mut() {
        *x = 0;
    }
    let (w, h) = {
        let (fb, w, h, _) = crate::screen::panel();
        if fb == 0 { (800, 1280) } else { (w as i32, h as i32) }
    };
    match nr {
        0x01 => {
            if size < 4 {
                return -EINVAL;
            }
            out[..4].copy_from_slice(&0x0001_0001i32.to_le_bytes());
            0
        }
        0x02 => {
            if size < 8 {
                return -EINVAL;
            }
            let id: [u16; 4] = [3, rv(core::ptr::addr_of!(VID)), rv(core::ptr::addr_of!(PID)), 0x0100]; // BUS_USB
            for (i, v) in id.iter().enumerate() {
                out[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
            }
            0
        }
        0x06 => {
            let name = b"HOM3OS mouse (USB)";
            let k = name.len().min(size.saturating_sub(1));
            out[..k].copy_from_slice(&name[..k]);
            (k + 1) as i64
        }
        0x07 | 0x08 => -2,       // EVIOCGPHYS / EVIOCGUNIQ: none
        0x09 => size.min(8) as i64, // EVIOCGPROP: a plain pointer, no properties
        0x18 => {
            let b = rv(core::ptr::addr_of!(BTNS));
            for (bit, code) in [(0u8, BTN_LEFT), (1, BTN_RIGHT), (2, BTN_MIDDLE)] {
                if b >> bit & 1 != 0 {
                    set_bit(out, code as usize);
                }
            }
            size.min(96) as i64
        }
        0x19 | 0x1B | 0x1C => size.min(8) as i64, // LEDs, sounds, switches: none
        0x20 => {
            // EVIOCGBIT(0): the event types
            for t in [EV_SYN, EV_KEY, EV_REL, EV_ABS] {
                set_bit(out, t as usize);
            }
            size.min(4) as i64
        }
        0x21 => {
            // EVIOCGBIT(EV_KEY)
            for c in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE] {
                set_bit(out, c as usize);
            }
            size.min(96) as i64
        }
        0x22 => {
            // EVIOCGBIT(EV_REL)
            set_bit(out, REL_WHEEL as usize);
            size.min(2) as i64
        }
        0x23 => {
            // EVIOCGBIT(EV_ABS)
            set_bit(out, ABS_X as usize);
            set_bit(out, ABS_Y as usize);
            size.min(8) as i64
        }
        0x24..=0x3F => size.min(8) as i64, // other event types: none
        0x40 | 0x41 => {
            // EVIOCGABS(ABS_X / ABS_Y): value, min, max, fuzz, flat, resolution
            if size < 24 {
                return -EINVAL;
            }
            let (val, max) = if nr == 0x40 { (rv(core::ptr::addr_of!(X)), w - 1) } else { (rv(core::ptr::addr_of!(Y)), h - 1) };
            out[0..4].copy_from_slice(&val.to_le_bytes());
            out[8..12].copy_from_slice(&max.to_le_bytes());
            0
        }
        _ => -EINVAL,
    }
}
