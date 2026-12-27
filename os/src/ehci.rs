//! EHCI host for the board's USB 2.0 ports (the black ones): high speed,
//! 480 Mbit/s. Each EHCI shares its port with an OHCI companion (usb.rs),
//! the arrangement EHCI 1.0 §4.2 describes: with CONFIGFLAG set every port
//! belongs to EHCI first; a low-speed device (K state on the lines) or a
//! full-speed one (the port stays disabled after reset) is handed to the
//! companion with PORT_OWNER, and so is a high-speed device that is not
//! bulk-only mass storage (usb.rs decides that from its interfaces, before
//! configuring it): keyboards, mice and hubs run on OHCI, and sticks get high
//! speed. A disconnect returns the port to EHCI.
//!
//! Transfers go through the asynchronous schedule (EHCI 1.0 §4.8, §4.10):
//! a head queue head that only points at itself, and one transfer queue head
//! linked in for each transfer and unlinked after it with the doorbell
//! handshake (§4.8.2), so no structure is reused while the controller may
//! still hold it. Control transfers are a setup, data and status qTD chain;
//! bulk is sent 16 KiB per qTD, one after another, so a short packet simply
//! ends the transfer. Data toggles are carried by the qTDs (DTC) and counted
//! here from the packets moved; a cleared halt resets them (usb.rs).
//! Polled, under usb.rs's transfer lock: one transfer at a time.
//!
//! If a controller does not come up, its ports stay routed to the companion
//! (CONFIGFLAG 0): the black ports still work, at full speed. `hom3os.ehci=off` keeps them there too.

use crate::mmio::{from_dma, rd, to_dma, wr};
use crate::{put_hex, puts, time};

pub const BUS_EHCI: u8 = 2;
/// Its part of the device DMA window (usb.rs): 4 KiB per controller.
pub const EHCI_OFF: usize = 0x64000;
pub const EHCI_NEED: usize = 0x2000;
const NCTL: usize = 2;

// PORTSC
pub const CCS: u32 = 1 << 0;
pub const CSC: u32 = 1 << 1;
pub const PE: u32 = 1 << 2;
const PEC: u32 = 1 << 3;
const OCC: u32 = 1 << 5;
const PR: u32 = 1 << 8;
const PP: u32 = 1 << 12;
pub const PO: u32 = 1 << 13;
const W1C: u32 = CSC | PEC | OCC;

// qTD token
const ACTIVE: u32 = 1 << 7;
const HALTED: u32 = 1 << 6;
const BUFERR: u32 = 1 << 5;
const BABBLE: u32 = 1 << 4;
const XACTERR: u32 = 1 << 3;
const PID_OUT: u32 = 0;
const PID_IN: u32 = 1;
const PID_SETUP: u32 = 2;
const CHUNK: usize = 16 * 1024;

// the controller's 4 KiB: queue heads, qTDs, the setup packet, control data
const HEAD: usize = 0x000;
const XQH: usize = 0x080;
const QTD0: usize = 0x100;
const QTD_SZ: usize = 0x40;
const SETUP_BUF: usize = 0x400;
const DATA_BUF: usize = 0x800;
const DATA_MAX: usize = 0x400;

#[derive(Clone, Copy)]
struct Ctl {
    base: usize,
    op: usize,
    mem: usize,
    ports: usize,
    up: bool,
}
const NO_CTL: Ctl = Ctl { base: 0, op: 0, mem: 0, ports: 0, up: false };
static mut CTLS: [Ctl; NCTL] = [NO_CTL; NCTL];
static mut NOTED: usize = 0;
/// data toggles of the bulk endpoints in use: (controller, address, endpoint with direction bit, toggle)
static mut TOG: [(u8, u8, u8, u8); 16] = [(0xFF, 0, 0, 0); 16];

// the structures and buffers in the device DMA window (non-cacheable memory, not registers)
fn mw(a: usize, v: u32) {
    unsafe { core::ptr::write_volatile(a as *mut u32, v) }
}
fn mr(a: usize) -> u32 {
    unsafe { core::ptr::read_volatile(a as *const u32) }
}
fn ctl(i: usize) -> Ctl {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(CTLS[i % NCTL])) }
}
fn dsb() {
    unsafe { core::arch::asm!("dsb sy") };
}

/// An EHCI found in the tree (usb.rs, in tree order: the companions' order).
pub fn note(base: usize) {
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NOTED)) };
    if n < NCTL {
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(CTLS[n].base), base);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(NOTED), n + 1);
        }
    }
}

pub fn count() -> usize {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NOTED)) }
}

pub fn up(i: usize) -> bool {
    i < NCTL && ctl(i).up
}

pub fn ports(i: usize) -> usize {
    if up(i) { ctl(i).ports } else { 0 }
}

/// Controller `i` running, its ports routed to it. `mem`: its 4 KiB of the
/// device DMA window (non-cacheable). False leaves its ports with the companion.
pub fn start(i: usize, mem: usize) -> bool {
    let base = ctl(i).base;
    if base == 0 {
        return false;
    }
    let caplen = (rd(base) & 0xFF) as usize;
    let op = base + caplen;
    let hcs = rd(base + 0x04);
    let nports = ((hcs & 0xF) as usize).clamp(1, 4);
    let ppc = hcs & (1 << 4) != 0;
    let hcc = rd(base + 0x08);
    puts("    usb: EHCI @");
    put_hex(base as u64);
    // halted, reset
    wr(op, rd(op) & !1);
    let t0 = time::uptime_ms_raw();
    while rd(op + 0x04) & (1 << 12) == 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 20 {
            break;
        }
    }
    wr(op, 1 << 1);
    let t1 = time::uptime_ms_raw();
    while rd(op) & (1 << 1) != 0 {
        if time::uptime_ms_raw().saturating_sub(t1) > 50 {
            puts(": did not reset; its port stays at full speed\n");
            return false;
        }
    }
    for k in (0..0x1000).step_by(4) {
        mw(mem + k, 0);
    }
    if hcc & 1 != 0 {
        wr(op + 0x10, 0); // CTRLDSSEGMENT: structures below 4 GiB
    }
    wr(op + 0x08, 0); // USBINTR: polled
    // the asynchronous ring: a head that points at itself, halted (EHCI 1.0 §4.8)
    let head = mem + HEAD;
    mw(head, (head as u32) | 2);
    mw(head + 4, 1 << 15);
    mw(head + 8, 1 << 30);
    mw(head + 16, 1);
    mw(head + 20, 1);
    mw(head + 24, HALTED);
    dsb();
    wr(op + 0x18, head as u32); // ASYNCLISTADDR
    // interrupt threshold one microframe: nothing here takes an interrupt, but
    // the answer to the doorbell (`unlink`, four of them a stick's command)
    // comes at it, and at the reset value of eight it took a millisecond
    wr(op, (1 << 16) | (1 << 5) | 1); // async schedule, run
    let t2 = time::uptime_ms_raw();
    while rd(op + 0x04) & (1 << 15) == 0 || rd(op + 0x04) & (1 << 12) != 0 {
        if time::uptime_ms_raw().saturating_sub(t2) > 20 {
            wr(op, 0);
            puts(": did not start; its port stays at full speed\n");
            return false;
        }
    }
    wr(op + 0x40, 1); // CONFIGFLAG: the ports are EHCI's first
    time::delay_ms(5);
    if ppc {
        for p in 0..nports {
            let r = op + 0x44 + 4 * p;
            wr(r, (rd(r) & !W1C) | PP);
        }
        time::delay_ms(20);
    }
    unsafe {
        core::ptr::write_volatile(
            core::ptr::addr_of_mut!(CTLS[i]),
            Ctl { base, op, mem, ports: nports, up: true },
        );
    }
    puts(": running, ");
    crate::put_dec(nports as u32);
    puts(if nports == 1 { " port" } else { " ports" });
    puts(": high speed for storage (480 Mbit/s); keyboards, mice and hubs on the USB 1.1 controller\n");
    true
}

/// Before HOM3OS hands the board to Linux (usb.rs stop_all): the ports back
/// to the companions (CONFIGFLAG 0), the controller stopped, halted and
/// reset, so it no longer walks a schedule in memory that becomes Linux's.
pub fn park(i: usize) {
    let c = ctl(i);
    if c.op == 0 {
        return;
    }
    wr(c.op + 0x40, 0);
    wr(c.op, rd(c.op) & !1);
    let t0 = time::uptime_ms_raw();
    while rd(c.op + 0x04) & (1 << 12) == 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 20 {
            break;
        }
    }
    wr(c.op, 1 << 1);
    let t1 = time::uptime_ms_raw();
    while rd(c.op) & (1 << 1) != 0 {
        if time::uptime_ms_raw().saturating_sub(t1) > 50 {
            break;
        }
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(CTLS[i].up), false) };
}

fn portsc_reg(i: usize, p: usize) -> usize {
    ctl(i).op + 0x44 + 4 * p
}

pub fn portsc(i: usize, p: usize) -> u32 {
    if !up(i) {
        return 0;
    }
    rd(portsc_reg(i, p))
}

pub fn clear_csc(i: usize, p: usize) {
    let r = portsc_reg(i, p);
    wr(r, (rd(r) & !W1C) | CSC);
}

/// The lines' state before reset: 1 is K, a low-speed device.
pub fn line_status(i: usize, p: usize) -> u32 {
    (portsc(i, p) >> 10) & 3
}

/// The port to the companion (OHCI) until the device goes.
pub fn release(i: usize, p: usize) {
    let r = portsc_reg(i, p);
    wr(r, (rd(r) & !W1C) | PO);
}

/// Port reset (50 ms, USB 2.0 §7.1.7.5): Some(true) for a high-speed device
/// (the port enabled), Some(false) for full speed (left disabled), None if
/// the device went or the reset did not finish.
pub fn port_reset(i: usize, p: usize) -> Option<bool> {
    let r = portsc_reg(i, p);
    wr(r, ((rd(r) & !W1C) & !PE) | PR);
    time::delay_ms(50);
    wr(r, (rd(r) & !W1C) & !PR);
    let t0 = time::uptime_ms_raw();
    while rd(r) & PR != 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 10 {
            return None;
        }
    }
    time::delay_ms(2);
    let s = rd(r);
    if s & CCS == 0 {
        return None;
    }
    Some(s & PE != 0)
}

// ---------------------------------------------------------------- transfers
fn qtd(c: &Ctl, k: usize) -> usize {
    c.mem + QTD0 + k * QTD_SZ
}

/// A qTD: `pid`, data toggle `dt`, `len` bytes at `buf` (one buffer pointer
/// per 4 KiB page it touches), next qTD or terminate.
pub fn qtd_token(pid: u32, dt: u32, len: usize, ioc: bool) -> u32 {
    (dt << 31) | ((len as u32) << 16) | (if ioc { 1 << 15 } else { 0 }) | (3 << 10) | (pid << 8) | ACTIVE
}

fn fill_qtd(q: usize, next: u32, pid: u32, dt: u32, len: usize, buf: usize, ioc: bool) {
    for k in (0..QTD_SZ).step_by(4) {
        mw(q + k, 0);
    }
    mw(q, next);
    mw(q + 4, 1);
    mw(q + 12, buf as u32);
    let mut page = (buf & !0xFFF) + 0x1000;
    for k in 1..5 {
        mw(q + 12 + 4 * k, page as u32);
        page += 0x1000;
    }
    mw(q + 8, qtd_token(pid, dt, len, ioc));
}

/// The transfer queue head's endpoint characteristics (EHCI 1.0 §3.6.2):
/// high speed, toggle from the qTDs, NAK reload 8.
pub fn qh_chars(addr: u8, ep: u8, mps: u16) -> u32 {
    (8 << 28) | ((mps as u32 & 0x7FF) << 16) | (1 << 14) | (2 << 12) | (((ep & 0xF) as u32) << 8) | (addr as u32 & 0x7F)
}

fn link(c: &Ctl, addr: u8, ep: u8, mps: u16, first: usize) {
    let x = c.mem + XQH;
    for k in (0..0x60).step_by(4) {
        mw(x + k, 0);
    }
    mw(x, ((c.mem + HEAD) as u32) | 2);
    mw(x + 4, qh_chars(addr, ep, mps));
    mw(x + 8, 1 << 30);
    mw(x + 16, first as u32);
    mw(x + 20, 1);
    dsb();
    mw(c.mem + HEAD, (x as u32) | 2);
    dsb();
}

/// The transfer queue head out of the ring, and the controller's word that
/// it no longer holds it (the async advance doorbell, EHCI 1.0 §4.8.2).
fn unlink(c: &Ctl) {
    mw(c.mem + HEAD, ((c.mem + HEAD) as u32) | 2);
    dsb();
    wr(c.op + 0x04, 1 << 5);
    wr(c.op, rd(c.op) | (1 << 6));
    let t0 = time::uptime_ms_raw();
    while rd(c.op + 0x04) & (1 << 5) == 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 20 {
            break;
        }
    }
    wr(c.op + 0x04, 1 << 5);
}

fn wait(q: usize, ms: u64) -> Result<u32, &'static str> {
    let t0 = time::uptime_ms_raw();
    loop {
        let t = mr(q + 8);
        if t & ACTIVE == 0 {
            return Ok(t);
        }
        if t & HALTED != 0 {
            return Ok(t);
        }
        if time::uptime_ms_raw().saturating_sub(t0) > ms {
            return Err("timed out");
        }
    }
}

/// What a finished qTD's status says.
pub fn status_err(t: u32) -> Option<&'static str> {
    if t & HALTED == 0 {
        None
    } else if t & BABBLE != 0 {
        Some("babble")
    } else if t & BUFERR != 0 {
        Some("data buffer error")
    } else if t & XACTERR != 0 {
        Some("transaction error")
    } else {
        Some("stall")
    }
}

/// One control transfer to `addr`'s default pipe; up to 1 KiB of data.
pub fn control(i: usize, addr: u8, mps0: u16, setup: &[u8; 8], data: &mut [u8], out: bool) -> Result<usize, &'static str> {
    if !up(i) || data.len() > DATA_MAX {
        return Err("no controller / bad length");
    }
    let c = ctl(i);
    for (k, b) in setup.iter().enumerate() {
        unsafe { core::ptr::write_volatile((c.mem + SETUP_BUF + k) as *mut u8, *b) };
    }
    if out {
        for (k, b) in data.iter().enumerate() {
            unsafe { core::ptr::write_volatile((c.mem + DATA_BUF + k) as *mut u8, *b) };
        }
    }
    let (q0, q1, q2) = (qtd(&c, 0), qtd(&c, 1), qtd(&c, 2));
    let has_data = !data.is_empty();
    let status_pid = if has_data && !out { PID_OUT } else { PID_IN };
    fill_qtd(q2, 1, status_pid, 1, 0, c.mem + DATA_BUF, true);
    if has_data {
        fill_qtd(q1, q2 as u32, if out { PID_OUT } else { PID_IN }, 1, data.len(), c.mem + DATA_BUF, false);
    }
    fill_qtd(q0, if has_data { q1 as u32 } else { q2 as u32 }, PID_SETUP, 0, 8, c.mem + SETUP_BUF, false);
    link(&c, addr, 0, mps0.max(8), q0);
    let r = wait(q2, 1000);
    let t0 = mr(q0 + 8);
    let t1 = if has_data { mr(q1 + 8) } else { 0 };
    let t2 = mr(q2 + 8);
    unlink(&c);
    r?;
    for t in [t0, t1, t2] {
        if let Some(e) = status_err(t) {
            return Err(e);
        }
    }
    if t2 & ACTIVE != 0 {
        return Err("timed out");
    }
    let moved = if has_data { data.len() - ((t1 >> 16) & 0x7FFF) as usize } else { 0 };
    if !out {
        for (k, b) in data.iter_mut().take(moved).enumerate() {
            *b = unsafe { core::ptr::read_volatile((c.mem + DATA_BUF + k) as *const u8) };
        }
    }
    Ok(moved)
}

fn tog_slot(i: usize, addr: u8, ep: u8) -> usize {
    let t = unsafe { &mut *core::ptr::addr_of_mut!(TOG) };
    if let Some(k) = t.iter().position(|e| e.0 == i as u8 && e.1 == addr && e.2 == ep) {
        return k;
    }
    let k = t.iter().position(|e| e.0 == 0xFF).unwrap_or(0);
    t[k] = (i as u8, addr, ep, 0);
    k
}

/// The toggle after `moved` bytes went in `mps`-byte packets (a zero-length
/// transfer is one packet).
pub fn next_toggle(tog: u8, moved: usize, mps: u16) -> u8 {
    let mps = (mps as usize).max(1);
    let packets = if moved == 0 { 1 } else { (moved + mps - 1) / mps };
    tog ^ ((packets & 1) as u8)
}

/// A bulk transfer on `addr`'s endpoint `ep` (direction bit 0x80 = IN), at
/// most 32 KiB through `bounce` (usb.rs's bulk buffer, DMA). Ok(bytes moved).
pub fn bulk(i: usize, addr: u8, ep: u8, mps: u16, bounce: usize, data: &mut [u8], out: bool) -> Result<usize, &'static str> {
    if !up(i) || data.len() > 32 * 1024 {
        return Err("no controller / bad length");
    }
    let c = ctl(i);
    if out {
        to_dma(bounce, data);
    }
    let ts = tog_slot(i, addr, ep);
    let mut tog = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(TOG[ts].3)) };
    let mut done = 0usize;
    let mut result: Result<usize, &'static str> = Ok(0);
    loop {
        let n = (data.len() - done).min(CHUNK);
        let q = qtd(&c, 3);
        fill_qtd(q, 1, if out { PID_OUT } else { PID_IN }, tog as u32, n, bounce + done, true);
        link(&c, addr, ep & 0x0F, mps, q);
        let r = wait(q, 5000);
        let t = mr(q + 8);
        unlink(&c);
        if let Err(e) = r {
            result = Err(e);
            break;
        }
        if let Some(e) = status_err(t) {
            result = Err(e);
            break;
        }
        if t & ACTIVE != 0 {
            result = Err("timed out");
            break;
        }
        let moved = n - ((t >> 16) & 0x7FFF) as usize;
        tog = next_toggle(tog, moved, mps);
        done += moved;
        if moved < n || done >= data.len() {
            break;
        }
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(TOG[ts].3), tog) };
    result?;
    if !out {
        from_dma(bounce, &mut data[..done]);
    }
    Ok(done)
}

/// After a cleared halt the endpoint starts again at DATA0.
pub fn reset_toggle(i: usize, addr: u8, ep: u8) {
    let ts = tog_slot(i, addr, ep);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(TOG[ts].3), 0) };
}

/// A device gone: its toggles forgotten.
pub fn forget(i: usize, addr: u8) {
    let t = unsafe { &mut *core::ptr::addr_of_mut!(TOG) };
    for e in t.iter_mut() {
        if e.0 == i as u8 && e.1 == addr {
            *e = (0xFF, 0, 0, 0);
        }
    }
}
