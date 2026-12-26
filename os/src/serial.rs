//! /dev/hom3/radio: the mesh radio's serial line for programs (the app's
//! mesh code opens it with pyserial). usb.rs finds the radio (a CDC-ACM
//! device such as an ESP32 with native USB, or a Silicon Labs CP210x such as
//! the Heltec V3), keeps a receive transfer armed and hands the bytes here;
//! writes go straight out as bulk transfers. The fd behaves as a Linux
//! serial tty as far as pyserial looks: the termios calls (TCGETS/TCSETS*,
//! the baud rate from c_cflag's CBAUD bits), the modem lines (TIOCM*), the
//! queue counts (TIOCINQ, TIOCOUTQ), flushes and drains, exclusive mode.
//! Reads block on the receive ring with the usual EAGAIN when non-blocking;
//! poll says readable when bytes wait and always writable.

use crate::{sched, usb};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const EAGAIN: i64 = 11;
const EINTR: i64 = 4;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const ENOTTY: i64 = 25;
const ENODEV: i64 = 19;

const RXN: usize = 16384;
static mut RXB: [u8; RXN] = [0; RXN];
static RXH: AtomicUsize = AtomicUsize::new(0);
static RXT: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);
/// programs holding /dev/hom3/radio raw (while one does, the mesh does not sniff)
static RAW_OPEN: AtomicUsize = AtomicUsize::new(0);

/// open/close of the raw node (syscall.rs): EBUSY while the mesh owns the port.
pub fn raw_open() -> bool {
    if crate::mesh::on_serial() {
        return false;
    }
    RAW_OPEN.fetch_add(1, Ordering::AcqRel);
    true
}
pub fn raw_close() {
    let _ = RAW_OPEN.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| Some(v.saturating_sub(1)));
}

/// A program holds the port raw (the mesh does not look at it meanwhile).
pub fn raw_held() -> bool {
    RAW_OPEN.load(Ordering::Acquire) > 0
}

// termios as the kernel's TCGETS hands it out on arm64: four 32-bit flag
// words, c_line, 19 control characters: 36 bytes
const TERMIOS_LEN: usize = 36;
const VTIME: usize = 5;
const VMIN: usize = 6;
const CBAUD: u32 = 0x100F;
const CS8: u32 = 0x30;
const CREAD: u32 = 0x80;
const CLOCAL: u32 = 0x800;
const B115200: u32 = 0x1002;
static IFLAG: AtomicU32 = AtomicU32::new(0);
static OFLAG: AtomicU32 = AtomicU32::new(0);
static CFLAG: AtomicU32 = AtomicU32::new(B115200 | CS8 | CREAD | CLOCAL);
static LFLAG: AtomicU32 = AtomicU32::new(0);
static BAUD: AtomicU32 = AtomicU32::new(115_200);
/// modem control: DTR (TIOCM_DTR 0x002), RTS (TIOCM_RTS 0x004)
static MODEM: AtomicU32 = AtomicU32::new(0x006);

fn user_ok(p: usize, len: usize) -> bool {
    len == 0 || crate::proc::in_user(p, len)
}

fn user_mut(p: u64, len: usize) -> Option<&'static mut [u8]> {
    if p == 0 || !user_ok(p as usize, len) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts_mut(p as *mut u8, len) })
}

fn chan() -> u64 {
    core::ptr::addr_of!(RXB) as u64
}

pub fn present() -> bool {
    usb::serial_present()
}

/// Bytes waiting to be read.
pub fn pending() -> usize {
    let h = RXH.load(Ordering::Acquire);
    let t = RXT.load(Ordering::Relaxed);
    (h + RXN - t) % RXN
}

/// usb.rs: bytes received from the radio. A HOM3 node's frames go to the
/// mesh (mesh.rs, which claims the port at its first valid frame) while no
/// program holds the port raw; otherwise into the ring. A full ring drops the oldest.
pub fn rx_push(data: &[u8]) {
    if RAW_OPEN.load(Ordering::Acquire) == 0 && crate::mesh::sniff(data) {
        return;
    }
    for &b in data {
        let h = RXH.load(Ordering::Relaxed);
        let t = RXT.load(Ordering::Acquire);
        if (h + 1) % RXN == t {
            RXT.store((t + 1) % RXN, Ordering::Release);
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { core::ptr::write_volatile((core::ptr::addr_of_mut!(RXB) as *mut u8).add(h), b) };
        RXH.store((h + 1) % RXN, Ordering::Release);
    }
    if !data.is_empty() {
        sched::wake(chan(), usize::MAX);
    }
}

/// usb.rs: the radio unplugged: whatever waited is gone, readers wake (EOF next).
pub fn gone() {
    crate::mesh::carrier_gone();
    flush_rx();
    sched::wake(chan(), usize::MAX);
}

pub fn flush_rx() {
    RXT.store(RXH.load(Ordering::Acquire), Ordering::Release);
}

fn take(out: &mut [u8]) -> usize {
    let mut n = 0;
    while n < out.len() {
        let t = RXT.load(Ordering::Relaxed);
        if RXH.load(Ordering::Acquire) == t {
            break;
        }
        out[n] = unsafe { core::ptr::read_volatile((core::ptr::addr_of!(RXB) as *const u8).add(t)) };
        RXT.store((t + 1) % RXN, Ordering::Release);
        n += 1;
    }
    n
}

/// read(2): what has arrived, at least one byte unless non-blocking; 0 (end
/// of file) once the radio is gone.
pub fn read(out: &mut [u8], nonblock: bool) -> i64 {
    if out.is_empty() {
        return 0;
    }
    loop {
        let n = take(out);
        if n > 0 {
            return n as i64;
        }
        if !present() {
            return 0;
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

/// write(2): out to the radio now.
pub fn write(data: &[u8]) -> i64 {
    if !present() {
        return -ENODEV;
    }
    match usb::serial_write(data) {
        Ok(n) => n as i64,
        Err(_) => -5, // EIO
    }
}

/// What c_cflag's CBAUD bits name (the Linux Bnnn codes), 0 if unknown.
pub fn baud_of(cflag: u32) -> u32 {
    match cflag & CBAUD {
        0x0001 => 50,
        0x0002 => 75,
        0x0003 => 110,
        0x0004 => 134,
        0x0005 => 150,
        0x0006 => 200,
        0x0007 => 300,
        0x0008 => 600,
        0x0009 => 1200,
        0x000A => 1800,
        0x000B => 2400,
        0x000C => 4800,
        0x000D => 9600,
        0x000E => 19200,
        0x000F => 38400,
        0x1001 => 57600,
        0x1002 => 115200,
        0x1003 => 230400,
        0x1004 => 460800,
        0x1005 => 500000,
        0x1006 => 576000,
        0x1007 => 921600,
        0x1008 => 1000000,
        0x1009 => 1152000,
        0x100A => 1500000,
        0x100B => 2000000,
        0x100C => 2500000,
        0x100D => 3000000,
        0x100E => 3500000,
        0x100F => 4000000,
        _ => 0,
    }
}

fn termios_out(arg: u64) -> i64 {
    let b = match user_mut(arg, TERMIOS_LEN) {
        Some(b) => b,
        None => return -EFAULT,
    };
    for x in b.iter_mut() {
        *x = 0;
    }
    b[0..4].copy_from_slice(&IFLAG.load(Ordering::Relaxed).to_le_bytes());
    b[4..8].copy_from_slice(&OFLAG.load(Ordering::Relaxed).to_le_bytes());
    b[8..12].copy_from_slice(&CFLAG.load(Ordering::Relaxed).to_le_bytes());
    b[12..16].copy_from_slice(&LFLAG.load(Ordering::Relaxed).to_le_bytes());
    b[17 + VMIN] = 1;
    b[17 + VTIME] = 0;
    0
}

fn termios_in(arg: u64, flush: bool) -> i64 {
    let b = match user_mut(arg, TERMIOS_LEN) {
        Some(b) => b,
        None => return -EFAULT,
    };
    let rd = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let cflag = rd(8);
    IFLAG.store(rd(0), Ordering::Relaxed);
    OFLAG.store(rd(4), Ordering::Relaxed);
    LFLAG.store(rd(12), Ordering::Relaxed);
    let baud = baud_of(cflag);
    let old = CFLAG.swap(cflag, Ordering::Relaxed);
    if baud != 0 && baud != BAUD.load(Ordering::Relaxed) {
        BAUD.store(baud, Ordering::Relaxed);
        usb::serial_set_line(baud);
    } else if baud == 0 && cflag & CBAUD != old & CBAUD {
        return -EINVAL;
    }
    if flush {
        flush_rx();
    }
    0
}

fn modem_apply() {
    let m = MODEM.load(Ordering::Relaxed);
    usb::serial_set_modem(m & 0x002 != 0, m & 0x004 != 0);
}

/// ioctl(2) on the radio fd (FIONBIO is handled before this, in syscall.rs).
pub fn ioctl(req: u64, arg: u64) -> i64 {
    match req as u32 {
        0x5401 => termios_out(arg),                   // TCGETS
        0x5402 | 0x5403 => termios_in(arg, false),    // TCSETS, TCSETSW
        0x5404 => termios_in(arg, true),              // TCSETSF
        0x5409 | 0x540A => 0,                         // TCSBRK (drain; writes are synchronous), TCXONC
        0x540B => {
            // TCFLSH: 0 input, 1 output, 2 both
            let which = arg as u32;
            if which == 0 || which == 2 {
                flush_rx();
            }
            0
        }
        0x540C | 0x540D | 0x540E => 0,                // TIOCEXCL, TIOCNXCL, TIOCSCTTY
        0x5411 => wr_i32(arg, 0),                     // TIOCOUTQ: nothing queued, writes are synchronous
        0x5415 => wr_i32(arg, (MODEM.load(Ordering::Relaxed) | 0x020 | 0x040 | 0x100) as i32), // TIOCMGET: DTR/RTS as set; CTS, CD, DSR up
        0x5416 | 0x5417 | 0x5418 => {
            // TIOCMBIS, TIOCMBIC, TIOCMSET
            let v = match user_mut(arg, 4) {
                Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) & 0x006,
                None => return -EFAULT,
            };
            let m = MODEM.load(Ordering::Relaxed);
            let n = match req as u32 {
                0x5416 => m | v,
                0x5417 => m & !v,
                _ => v,
            };
            MODEM.store(n, Ordering::Relaxed);
            modem_apply();
            0
        }
        0x541B => wr_i32(arg, pending() as i32),      // TIOCINQ / FIONREAD
        0x5413 | 0x540F | 0x5410 | 0x5405 | 0x5406 | 0x5407 | 0x5408 => -ENOTTY, // window size, process group, termio
        _ => -ENOTTY,
    }
}

fn wr_i32(arg: u64, v: i32) -> i64 {
    match user_mut(arg, 4) {
        Some(b) => {
            b.copy_from_slice(&v.to_le_bytes());
            0
        }
        None => -EFAULT,
    }
}

/// Dropped bytes so far (the ring was full), for `usb` and the log.
pub fn dropped() -> u32 {
    DROPPED.load(Ordering::Relaxed)
}
