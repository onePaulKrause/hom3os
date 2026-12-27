//! USB: the devices, whichever controller they hang on, and the OHCI
//! controllers themselves.
//!
//! The chip's two USB 2.0 ports each hang on an OHCI controller (full and low
//! speed, which is what keyboards and mice are) with an EHCI beside it for
//! high speed (ehci.rs: sticks); the USB 3.0 port on an xHCI (xhci.rs, at USB 2
//! speeds). What a device is, and what is done with it, is decided here for
//! all three: hubs, keyboards, mice, storage (media.rs reads it), a mesh
//! radio's serial line (serial.rs), a device handed to HOM3 Linux (vusb.rs).
//!
//! Everything the hardware is told comes from the device tree: the controllers
//! (`generic-ohci` / `generic-ehci`), each one's PHY port and the PHY's GRF
//! and resets (`rockchip,rk3588-usb2phy`), and the 5 V switch for the ports
//! (the port's `phy-supply` regulator and its GPIO).
//!
//! Sources: the OHCI 1.0a specification (registers, ED/TD layout, the init
//! sequence, root-hub port reset), USB 2.0 chapter 9 and 11 (enumeration and
//! hubs), the HID specification (the boot protocol's 8-byte keyboard and
//! 3-byte mouse reports, and report descriptors), the bulk-only transport and
//! SCSI's block commands for storage. The PHYs are rk3588.rs's (usb2phy_up).
//!
//! Descriptors and buffers live in the device-DMA window, mapped Normal
//! non-cacheable, so the controller and the CPU never disagree through a
//! cache line. One control transfer at a time, polled; interrupt endpoints
//! are serviced from the main loop (`poll`), keys go to the console ring and
//! to the program on the screen (EV_KEY), a mouse becomes a touch contact.

use crate::cpufreq::{self, Dt};
use crate::mmio::{rd, wr};
use crate::rk3588 as soc;
use crate::touch::{Ev, Point};
use crate::ehci::{self, BUS_EHCI};
use crate::xhci::{self, BUS_XHCI};
use crate::{put_dec, put_hex, puts, screen, time};

// ---------------------------------------------------------------- OHCI registers
const HC_REVISION: usize = 0x00;
const HC_CONTROL: usize = 0x04;
const HC_CMDSTATUS: usize = 0x08;
const HC_INTSTATUS: usize = 0x0C;
const HC_INTDISABLE: usize = 0x14;
const HC_HCCA: usize = 0x18;
const HC_CTRL_HEAD: usize = 0x20;
const HC_BULK_HEAD: usize = 0x28;
const HC_FMINTERVAL: usize = 0x34;
const HC_PERIODICSTART: usize = 0x40;
const HC_RH_A: usize = 0x48;
const HC_RH_STATUS: usize = 0x50;
const HC_RH_PORT: usize = 0x54;
const CTRL_PLE: u32 = 1 << 2;
const CTRL_CLE: u32 = 1 << 4;
const CTRL_HCFS_OPER: u32 = 2 << 6;
const CTRL_HCFS_MASK: u32 = 3 << 6;
const CMD_HCR: u32 = 1 << 0;
const CMD_CLF: u32 = 1 << 1;
const INT_WDH: u32 = 1 << 1;
const FI: u32 = 11999;
const FSMPS: u32 = (FI - 210) * 6 / 7; // 10104
const PERIODIC_START: u32 = FI * 9 / 10;
const PORT_CCS: u32 = 1 << 0;
const PORT_PES: u32 = 1 << 1;
const PORT_PRS: u32 = 1 << 4;
const PORT_PPS: u32 = 1 << 8;
const PORT_LSDA: u32 = 1 << 9;
const PORT_CSC: u32 = 1 << 16;
const PORT_PRSC: u32 = 1 << 20;
const RH_LPSC: u32 = 1 << 16;

// ---------------------------------------------------------------- DMA window layout
const HCCA_OFF: usize = 0x0000; // 2 x 256 B (256-byte aligned)
const ED_OFF: usize = 0x1000; // 32 x 64 B
const TD_OFF: usize = 0x2000; // 128 x 64 B
const BUF_OFF: usize = 0x10000; // 64 x 1 KiB
const N_ED: usize = 32;
const N_TD: usize = 128;
const N_BUF: usize = 64;
const BUF_SZ: usize = 1024;
const DMA_NEED: usize = BUF_OFF + N_BUF * BUF_SZ;
/// TD slots 0..3 serve the one control transfer in flight, 4..12 the one
/// bulk transfer in flight (8 data TDs of 4 KiB and a tail); interrupt
/// endpoints take pairs from 16 on. ED slots 0 and 1 are the two
/// controllers' control EDs; interrupt and bulk EDs come from 2 on. Buffer 0
/// is control data, 1 the setup packet, interrupt endpoints 2..31, and
/// 32..63 together are the 32 KiB bulk buffer.
const TD_CTRL_SETUP: usize = 0;
const TD_CTRL_DATA: usize = 1;
const TD_CTRL_STATUS: usize = 2;
const TD_CTRL_TAIL: usize = 3;
const TD_BULK_FIRST: usize = 4;
const TD_INT_FIRST: usize = 16;
const ED_DYN_FIRST: usize = 2;
const BUF_DATA: usize = 0;
const BUF_SETUP: usize = 1;
const BUF_INT_FIRST: usize = 2;
const BUF_INT_LAST: usize = 31;
const BUF_BULK: usize = 32;
const BULK_BYTES: usize = 32 * BUF_SZ;
const TD_BULK_CHUNK: usize = 4096;

const EP0_MPS_DEFAULT: u16 = 8;
const MAX_DEVS: usize = 16;
const CTRL_TIMEOUT_MS: u64 = 1000;

// device kinds (0 = none)
pub const KIND_KEYBOARD: u8 = 1;
pub const KIND_MOUSE: u8 = 2;
pub const KIND_HUB: u8 = 3;
pub const KIND_OTHER: u8 = 4;
pub const KIND_STORAGE: u8 = 5;
/// a serial radio (serial.rs): CDC-ACM or CP210x
pub const KIND_SERIAL: u8 = 6;
/// handed to HOM3 Linux in its window (vusb.rs): addressed by HOM3OS, then
/// left alone; HOM3 Linux's own drivers configure and use it
pub const KIND_GIVEN: u8 = 7;
pub const SERIAL_CDC: u8 = 1;
pub const SERIAL_CP210X: u8 = 2;

#[derive(Clone, Copy)]
struct Hc {
    base: usize,
    hcca: usize,
    ports: u32,
    up: bool,
}

#[derive(Clone, Copy)]
struct Dev {
    live: bool,
    hc: u8,
    addr: u8,
    low: bool,
    mps0: u16,
    kind: u8,
    vid: u16,
    pid: u16,
    /// where it hangs: root port (1-based) or hub address + port
    hub: u8,
    port: u8,
    /// interrupt IN endpoint: number, max packet, ED slot, active and tail TD slots, buffer slot
    ep: u8,
    ep_mps: u16,
    ed: u8,
    td_a: u8,
    td_b: u8,
    buf: u8,
    prev: [u8; 8],
    hub_ports: u8,
    dead: bool,
    /// the interface this function lives on; HID report protocol: the
    /// report id (0 = none) and, for a mouse, where buttons, X and Y sit
    /// (bit offset, bit width) in the report
    iface: u8,
    report_id: u8,
    btn: (u16, u16),
    wheel: (u16, u16), // the wheel's bit offset and width in a report (0 = none)
    x: (u16, u16),
    y: (u16, u16),
    /// storage: bulk endpoints, their EDs, the medium
    bulk_in: u8,
    bulk_out: u8,
    mps_in: u16,
    mps_out: u16,
    ed_in: u8,
    ed_out: u8,
    blocks: u64,
    block_size: u32,
    tag: u32,
    /// which controller kind (0 OHCI by `hc`, BUS_XHCI by `slot_id`), the
    /// speed (1 full, 2 low, 3 high), and on xHCI the route to the device
    /// (hub port nibbles), its root port, and the high-speed hub whose
    /// transaction translator serves it (slot, port) when it is slower
    bus: u8,
    slot_id: u8,
    speed: u8,
    route: u32,
    root_port: u8,
    tt_slot: u8,
    tt_port: u8,
    binterval: u8,
    serial: u8,
}

const NO_DEV: Dev = Dev { live: false, hc: 0, addr: 0, low: false, mps0: 8, kind: 0, vid: 0, pid: 0, hub: 0, port: 0, ep: 0, ep_mps: 8, ed: 0, td_a: 0, td_b: 0, buf: 0, prev: [0; 8], hub_ports: 0, dead: false, iface: 0, report_id: 0, btn: (0, 8), wheel: (0, 0), x: (8, 8), y: (16, 8), bulk_in: 0, bulk_out: 0, mps_in: 64, mps_out: 64, ed_in: 0, ed_out: 0, blocks: 0, block_size: 512, tag: 1, bus: 0, slot_id: 0, speed: 1, route: 0, root_port: 0, tt_slot: 0, tt_port: 0, binterval: 10, serial: 0 };

static mut HCS: [Hc; 2] = [Hc { base: 0, hcca: 0, ports: 0, up: false }; 2];
static mut NHC: usize = 0;
static mut DEVS: [Dev; MAX_DEVS] = [NO_DEV; MAX_DEVS];
static mut DMA: usize = 0;
static mut NEXT_ADDR: u8 = 1;
static mut NEXT_INT: usize = 0;
static mut NEXT_ED: usize = ED_DYN_FIRST;
/// one synchronous transfer (control or bulk) at a time: they share TD slots
static XFER: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static mut CAPS: bool = false;
static mut MX: i32 = 400;
static mut MY: i32 = 640;
static mut MBTN: bool = false;
static mut UI_DOWN: bool = false;
// a press on HOM3OS's own screens they have not looked at yet: a click can be
// over before they do (a tap on a touchpad, a computer busy with other things)
static mut UI_PRESS: bool = false;
static mut SCREEN_DOWN: bool = false;
/// The guest's screen has a left-button press of the guest's (one that
/// started below the band): dragged into the band it stays the guest's.
static mut GUEST_DOWN: bool = false;
/// A left-button press that started in the system band on the program's
/// screen or the guest's: the y it started at (HOM3OS's press), or -1.
static mut BAND_Y: i32 = -1;
/// The rest of a press HOM3OS took (dragged out of the band): no tap anywhere
/// until the button is released.
static mut MOUSE_SWALLOW: bool = false;
/// The mouse moved or its button changed since the main loop last asked.
static mut MOVED: bool = false;
/// The pointer's pace on a monitor (pace()): the remainders of the counts
/// carried from one report to the next, so slow moves are not lost.
static mut PACE_X: i32 = 0;
static mut PACE_Y: i32 = 0;
static mut NEXT_SCAN_MS: u64 = 0;
static mut UP: bool = false;
/// The ports whose device is HOM3 Linux's: (hub address, port) on the USB 3.0
/// controller's bus, (0, 0) = free. Set by give(), cleared by take() or when
/// the device is unplugged: a device plugged in is always HOM3OS's first.
const MAX_GIVEN: usize = 4;
static mut GIVEN: [(u8, u8); MAX_GIVEN] = [(0, 0); MAX_GIVEN];
static mut QUIET_FORGET: bool = false;

fn dma() -> usize {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DMA)) }
}
fn ed_at(slot: usize) -> usize {
    dma() + ED_OFF + slot * 64
}
fn td_at(slot: usize) -> usize {
    dma() + TD_OFF + slot * 64
}
fn buf_at(slot: usize) -> usize {
    dma() + BUF_OFF + slot * BUF_SZ
}
fn w32(a: usize, v: u32) {
    unsafe { core::ptr::write_volatile(a as *mut u32, v) }
}
fn r32(a: usize) -> u32 {
    unsafe { core::ptr::read_volatile(a as *const u32) }
}
fn w8(a: usize, v: u8) {
    unsafe { core::ptr::write_volatile(a as *mut u8, v) }
}
fn r8(a: usize) -> u8 {
    unsafe { core::ptr::read_volatile(a as *const u8) }
}
fn barrier() {
    unsafe { core::arch::asm!("dsb sy") }
}

pub fn vbus_on_pub(d: &Dt, port_node: usize) -> bool {
    vbus_on(d, port_node)
}

pub fn available() -> bool {
    if xhci::available() {
        return true;
    }
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(UP)) }
}

// ---------------------------------------------------------------- descriptors
/// ED dword 0: function address, endpoint, direction (0 = from the TD, 1
/// OUT, 2 IN), speed, max packet size.
pub fn ed_word0(fa: u8, ep: u8, dir: u32, low: bool, mps: u16) -> u32 {
    (fa as u32 & 0x7F) | ((ep as u32 & 0xF) << 7) | ((dir & 3) << 11) | (if low { 1 << 13 } else { 0 }) | ((mps as u32 & 0x7FF) << 16)
}

/// TD dword 0: buffer rounding (a short packet is fine), direction (0 SETUP,
/// 1 OUT, 2 IN), delay interrupt (7 = none), data toggle (0 = the ED's
/// carry, 2 = DATA0, 3 = DATA1), condition code 0xF = not accessed.
pub fn td_word0(dir: u32, toggle: u32, round: bool) -> u32 {
    (if round { 1 << 18 } else { 0 }) | ((dir & 3) << 19) | (7 << 21) | ((toggle & 3) << 24) | (0xF << 28)
}

fn td_write(slot: usize, word0: u32, cbp: u32, next: u32, be: u32) {
    let t = td_at(slot);
    w32(t, word0);
    w32(t + 4, cbp);
    w32(t + 8, next);
    w32(t + 12, be);
}

fn td_cc(slot: usize) -> u32 {
    r32(td_at(slot)) >> 28
}

// ---------------------------------------------------------------- the controller
fn hc_reset(hc: &Hc) -> bool {
    let b = hc.base;
    // the controller to its reset state, then operational within 2 ms
    let fi = rd(b + HC_FMINTERVAL);
    wr(b + HC_CMDSTATUS, CMD_HCR);
    let t0 = time::uptime_ms_raw();
    while rd(b + HC_CMDSTATUS) & CMD_HCR != 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 10 {
            return false;
        }
    }
    wr(b + HC_INTDISABLE, 0xC000_007F);
    wr(b + HC_HCCA, hc.hcca as u32);
    wr(b + HC_CTRL_HEAD, ed_at(hc_index(hc)) as u32);
    wr(b + HC_BULK_HEAD, 0);
    wr(b + HC_FMINTERVAL, ((fi ^ (1 << 31)) & (1 << 31)) | (FSMPS << 16) | FI);
    wr(b + HC_PERIODICSTART, PERIODIC_START);
    wr(b + HC_CONTROL, CTRL_HCFS_OPER | CTRL_CLE | CTRL_PLE | 3);
    // root hub: all ports powered
    wr(b + HC_RH_STATUS, RH_LPSC);
    let potpgt = (rd(b + HC_RH_A) >> 24) & 0xFF;
    time::delay_ms(potpgt as u64 * 2 + 20);
    for p in 0..hc.ports as usize {
        wr(b + HC_RH_PORT + p * 4, PORT_PPS);
    }
    time::delay_ms(100);
    rd(b + HC_CONTROL) & CTRL_HCFS_MASK == CTRL_HCFS_OPER
}

fn hc_index(hc: &Hc) -> usize {
    let hcs = unsafe { &*core::ptr::addr_of!(HCS) };
    if hcs[0].base == hc.base {
        0
    } else {
        1
    }
}

/// The EHCI companion halted and reset with its ports routed to OHCI
/// (CONFIGFLAG 0), so full and low speed devices come to us.
fn ehci_halt(base: usize) {
    let caplen = (rd(base) & 0xFF) as usize;
    let op = base + caplen;
    wr(op + 0x00, rd(op + 0x00) & !1); // RS off
    let t0 = time::uptime_ms_raw();
    while rd(op + 0x04) & (1 << 12) == 0 && time::uptime_ms_raw().saturating_sub(t0) < 20 {}
    wr(op + 0x00, 1 << 1); // HCRESET
    let t1 = time::uptime_ms_raw();
    while rd(op + 0x00) & (1 << 1) != 0 && time::uptime_ms_raw().saturating_sub(t1) < 20 {}
    wr(op + 0x40, 0); // CONFIGFLAG: ports to the companions
}

/// Before HOM3OS hands the board to Linux (linux.rs): every USB controller
/// stopped and reset, the EHCIs' ports back to their companions, so none
/// keeps reading or writing its schedule in the DMA window (memory that
/// becomes Linux's) until Linux's own drivers take the controllers.
pub fn stop_all() {
    for i in 0..ehci::count() {
        ehci::park(i);
    }
    let nhc = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NHC)) };
    for i in 0..nhc.min(2) {
        let hc = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HCS[i])) };
        if hc.up {
            wr(hc.base + HC_CMDSTATUS, CMD_HCR);
            let t0 = time::uptime_ms_raw();
            while rd(hc.base + HC_CMDSTATUS) & CMD_HCR != 0 {
                if time::uptime_ms_raw().saturating_sub(t0) > 10 {
                    break;
                }
            }
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(HCS[i].up), false) };
        }
    }
    xhci::stop();
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(UP), false) };
}

/// The thread that holds the bus (usize::MAX: none). Its holders poll and
/// never sleep, so a program's end cannot strand it today; the owner makes
/// that a rule kept rather than a property of today's transfers (rga.rs and
/// sd.rs have the same lock).
static XFER_OWNER: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(usize::MAX);

fn xfer_lock() {
    while XFER.compare_exchange(false, true, core::sync::atomic::Ordering::Acquire, core::sync::atomic::Ordering::Relaxed).is_err() {
        crate::sched::pause();
    }
    XFER_OWNER.store(crate::sched::current(), core::sync::atomic::Ordering::Release);
}
fn xfer_unlock() {
    XFER_OWNER.store(usize::MAX, core::sync::atomic::Ordering::Release);
    XFER.store(false, core::sync::atomic::Ordering::Release);
}

/// At a program's end and before the next one starts (proc.rs): the bus let
/// go of when its holder is a thread of the ended program that stands on no
/// core (it will never run again). A holder still running lets go itself.
pub fn force_unlock() {
    let o = XFER_OWNER.load(core::sync::atomic::Ordering::Acquire);
    if o != usize::MAX && crate::sched::ended_and_off(o) {
        crate::gic::critical(|| {
            if XFER_OWNER.load(core::sync::atomic::Ordering::Acquire) == o && XFER.load(core::sync::atomic::Ordering::Acquire) {
                xfer_unlock();
            }
        });
    }
    // and the one-command-at-a-time hold on a stick (msc_cmd), the same way
    let m = MSC_OWNER.load(core::sync::atomic::Ordering::Acquire);
    if m != usize::MAX && crate::sched::ended_and_off(m) {
        crate::gic::critical(|| {
            if MSC_OWNER.load(core::sync::atomic::Ordering::Acquire) == m && MSC.load(core::sync::atomic::Ordering::Acquire) {
                msc_unlock();
            }
        });
    }
}

/// One control transfer on `dev`'s default pipe, polled; `data` is read
/// (IN) or written (OUT, `out`). Ok(bytes moved).
fn control(dev: &Dev, setup: &[u8; 8], data: &mut [u8], out: bool) -> Result<usize, &'static str> {
    xfer_lock();
    let r = if dev.bus == BUS_XHCI {
        xhci::control(dev.slot_id, setup, data, out)
    } else if dev.bus == BUS_EHCI {
        ehci::control(dev.hc as usize, dev.addr, dev.mps0, setup, data, out)
    } else {
        control_locked(dev, setup, data, out)
    };
    xfer_unlock();
    r
}

fn control_locked(dev: &Dev, setup: &[u8; 8], data: &mut [u8], out: bool) -> Result<usize, &'static str> {
    let hcs = unsafe { &*core::ptr::addr_of!(HCS) };
    let hc = hcs[dev.hc as usize];
    if !hc.up || data.len() > BUF_SZ {
        return Err("no controller / too long");
    }
    let sbuf = buf_at(BUF_SETUP);
    let dbuf = buf_at(BUF_DATA);
    for (i, b) in setup.iter().enumerate() {
        w8(sbuf + i, *b);
    }
    if out {
        for (i, b) in data.iter().enumerate() {
            w8(dbuf + i, *b);
        }
    }
    let ed = ed_at(dev.hc as usize);
    let tail = td_at(TD_CTRL_TAIL) as u32;
    let has_data = !data.is_empty();
    // the TDs: SETUP (DATA0), data (the ED's toggle carry: DATA1 after SETUP), status (DATA1, the other way)
    td_write(TD_CTRL_SETUP, td_word0(0, 2, false), sbuf as u32, if has_data { td_at(TD_CTRL_DATA) as u32 } else { td_at(TD_CTRL_STATUS) as u32 }, sbuf as u32 + 7);
    if has_data {
        td_write(TD_CTRL_DATA, td_word0(if out { 1 } else { 2 }, 0, true), dbuf as u32, td_at(TD_CTRL_STATUS) as u32, (dbuf + data.len() - 1) as u32);
    }
    td_write(TD_CTRL_STATUS, td_word0(if out || !has_data { 2 } else { 1 }, 3, false), 0, tail, 0);
    td_write(TD_CTRL_TAIL, 0, 0, 0, 0);
    // the ED: empty (head = tail) while its words are rewritten, then the new head last
    w32(ed + 8, tail);
    w32(ed, ed_word0(dev.addr, 0, 0, dev.low, dev.mps0));
    w32(ed + 4, tail);
    w32(ed + 12, 0);
    barrier();
    w32(ed + 8, td_at(TD_CTRL_SETUP) as u32);
    barrier();
    wr(hc.base + HC_CMDSTATUS, CMD_CLF);
    let t0 = time::uptime_ms_raw();
    loop {
        let head = r32(ed + 8);
        if head & !0xF == tail {
            break;
        }
        if head & 1 != 0 {
            // halted: a stall, a device that went away, a babble
            let cc = if has_data && td_cc(TD_CTRL_DATA) != 0xF { td_cc(TD_CTRL_DATA) } else { td_cc(TD_CTRL_SETUP) };
            w32(ed + 8, tail);
            ack_done(&hc);
            return Err(cc_name(cc));
        }
        if time::uptime_ms_raw().saturating_sub(t0) > CTRL_TIMEOUT_MS {
            w32(ed + 8, tail);
            ack_done(&hc);
            return Err("timed out");
        }
    }
    ack_done(&hc);
    if !has_data {
        return Ok(0);
    }
    let cbp = r32(td_at(TD_CTRL_DATA) + 4) as usize;
    let moved = if cbp == 0 { data.len() } else { cbp.saturating_sub(dbuf).min(data.len()) };
    if !out {
        for i in 0..moved {
            data[i] = r8(dbuf + i);
        }
    }
    Ok(moved)
}

fn ack_done(hc: &Hc) {
    w32(hc.hcca + 0x84, 0);
    wr(hc.base + HC_INTSTATUS, INT_WDH);
}

/// A bulk transfer on `dev`'s endpoint `ed_slot` (its bulk ED, IN or OUT by
/// the ED's direction), up to 32 KiB, polled. The ED's data toggle carry is
/// kept across calls. Ok(bytes moved).
fn bulk(dev: &Dev, ed_slot: usize, data: &mut [u8], out: bool) -> Result<usize, &'static str> {
    xfer_lock();
    let r = if dev.bus == BUS_XHCI {
        xhci::bulk(ed_slot, buf_at(BUF_BULK), data, out)
    } else if dev.bus == BUS_EHCI {
        // the "ED" of an EHCI endpoint is its address with the direction bit
        let ep = ed_slot as u8;
        let mps = if ep & 0x80 != 0 { dev.mps_in } else { dev.mps_out };
        ehci::bulk(dev.hc as usize, dev.addr, ep, mps, buf_at(BUF_BULK), data, out)
    } else {
        bulk_locked(dev, ed_slot, data, out)
    };
    xfer_unlock();
    r
}

fn bulk_locked(dev: &Dev, ed_slot: usize, data: &mut [u8], out: bool) -> Result<usize, &'static str> {
    let hcs = unsafe { &*core::ptr::addr_of!(HCS) };
    let hc = hcs[dev.hc as usize];
    let len = data.len();
    if !hc.up || len == 0 || len > BULK_BYTES {
        return Err("no controller / bad length");
    }
    let bbuf = buf_at(BUF_BULK);
    if out {
        crate::mmio::to_dma(bbuf, data);
    }
    let ed = ed_at(ed_slot);
    let ntd = (len + TD_BULK_CHUNK - 1) / TD_BULK_CHUNK;
    let tail = td_at(TD_BULK_FIRST + ntd) as u32;
    for k in 0..ntd {
        let start = bbuf + k * TD_BULK_CHUNK;
        let end = (start + TD_BULK_CHUNK).min(bbuf + len);
        let next = td_at(TD_BULK_FIRST + k + 1) as u32;
        td_write(TD_BULK_FIRST + k, td_word0(if out { 1 } else { 2 }, 0, true), start as u32, next, (end - 1) as u32);
    }
    td_write(TD_BULK_FIRST + ntd, 0, 0, 0, 0);
    let old = r32(ed + 8);
    w32(ed + 8, tail | (old & 2));
    w32(ed + 4, tail);
    barrier();
    w32(ed + 8, td_at(TD_BULK_FIRST) as u32 | (old & 2));
    barrier();
    wr(hc.base + HC_CMDSTATUS, 1 << 2); // BLF
    let t0 = time::uptime_ms_raw();
    loop {
        let head = r32(ed + 8);
        if head & !0xF == tail {
            break;
        }
        if head & 1 != 0 {
            let mut cc = 0xF;
            for k in 0..ntd {
                if td_cc(TD_BULK_FIRST + k) != 0xF {
                    cc = td_cc(TD_BULK_FIRST + k);
                }
            }
            w32(ed + 8, tail | (head & 2));
            ack_done(&hc);
            return Err(cc_name(cc));
        }
        if time::uptime_ms_raw().saturating_sub(t0) > 3000 {
            w32(ed + 8, tail | (head & 2));
            ack_done(&hc);
            return Err("timed out");
        }
    }
    ack_done(&hc);
    // bytes moved: a short packet ends the transfer at the TD that saw it
    let mut moved = 0usize;
    for k in 0..ntd {
        let start = bbuf + k * TD_BULK_CHUNK;
        let end = (start + TD_BULK_CHUNK).min(bbuf + len);
        let cbp = r32(td_at(TD_BULK_FIRST + k) + 4) as usize;
        if cbp == 0 {
            moved += end - start;
        } else {
            moved += cbp.saturating_sub(start).min(end - start);
            break;
        }
    }
    if !out {
        barrier();
        crate::mmio::from_dma(bbuf, &mut data[..moved]);
    }
    Ok(moved)
}

/// A fresh bulk ED for `dev`'s endpoint `ep` in direction `dir` (1 OUT, 2
/// IN) on the controller's bulk list: toggle carry 0, no TDs.
fn add_bulk_ed(dev: &Dev, ep: u8, dir: u32, mps: u16) -> Option<usize> {
    if dev.bus == BUS_EHCI {
        return Some((ep | if dir == 2 { 0x80 } else { 0 }) as usize);
    }
    if dev.bus == BUS_XHCI {
        let ep_addr = ep | (if dir == 2 { 0x80 } else { 0 });
        return xhci::add_endpoint(dev.slot_id, ep_addr, 2, mps, 0, dev.speed);
    }
    let slot = alloc_ed()?;
    let ed = ed_at(slot);
    let tail = td_at(TD_BULK_FIRST) as u32;
    let hcs = unsafe { &*core::ptr::addr_of!(HCS) };
    let hc = hcs[dev.hc as usize];
    w32(ed, ed_word0(dev.addr, ep, dir, dev.low, mps));
    w32(ed + 4, tail);
    w32(ed + 8, tail);
    w32(ed + 12, rd(hc.base + HC_BULK_HEAD));
    barrier();
    wr(hc.base + HC_BULK_HEAD, ed as u32);
    wr(hc.base + HC_CONTROL, rd(hc.base + HC_CONTROL) | (1 << 5)); // BLE
    Some(slot)
}

fn alloc_ed() -> Option<usize> {
    let k = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NEXT_ED)) };
    if k >= N_ED {
        return None;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NEXT_ED), k + 1) };
    Some(k)
}

/// The endpoint's halt cleared on the device and the ED's toggle reset.
fn clear_halt(dev: &Dev, ep_addr: u8, ed_slot: usize) {
    let _ = control(dev, &setup(0x02, 1, 0, ep_addr as u16, 0), &mut [], true);
    if dev.bus == BUS_EHCI {
        ehci::reset_toggle(dev.hc as usize, dev.addr, ep_addr);
        return;
    }
    if dev.bus == BUS_XHCI {
        xhci::recover(dev.slot_id, (ep_addr & 0xF) * 2 + (ep_addr >> 7));
        return;
    }
    let ed = ed_at(ed_slot);
    let tail = r32(ed + 4);
    w32(ed + 8, tail);
}

fn cc_name(cc: u32) -> &'static str {
    match cc {
        0 => "no error",
        1 => "CRC",
        2 => "bit stuffing",
        3 => "data toggle mismatch",
        4 => "stall",
        5 => "device not responding",
        6 | 7 => "PID check failed",
        8 | 9 => "data over/underrun",
        0xC | 0xD => "buffer over/underrun",
        _ => "not accessed",
    }
}

// ---------------------------------------------------------------- standard requests
fn setup(rt: u8, req: u8, value: u16, index: u16, len: u16) -> [u8; 8] {
    [rt, req, value as u8, (value >> 8) as u8, index as u8, (index >> 8) as u8, len as u8, (len >> 8) as u8]
}

fn get_descriptor(dev: &Dev, dtype: u8, idx: u8, lang: u16, out: &mut [u8]) -> Result<usize, &'static str> {
    control(dev, &setup(0x80, 6, ((dtype as u16) << 8) | idx as u16, lang, out.len() as u16), out, false)
}

fn set_address(dev: &Dev, addr: u8) -> Result<usize, &'static str> {
    control(dev, &setup(0x00, 5, addr as u16, 0, 0), &mut [], true)
}

fn set_configuration(dev: &Dev, cfg: u8) -> Result<usize, &'static str> {
    control(dev, &setup(0x00, 9, cfg as u16, 0, 0), &mut [], true)
}

// ---------------------------------------------------------------- enumeration
/// A newly reset device at address 0 on `hc`, low or full speed, below root
/// port `port` or hub `hub`/`port`: give it an address, read what it is, set
/// it up. Returns its slot.
/// A new device on `bus`: OHCI controller `hc`, or the xHCI. `speed` 1 full,
/// 2 low, 3 high; `hub`/`port` where it sits (hub 0 = a root port tag);
/// `parent` the hub's device slot for the xHCI route and transaction
/// translator.
fn enumerate(bus: u8, hc: u8, speed: u8, hub: u8, port: u8, parent: Option<usize>) -> Option<usize> {
    let devs = unsafe { &mut *core::ptr::addr_of_mut!(DEVS) };
    let slot = devs.iter().position(|d| !d.live)?;
    let mut dev = NO_DEV;
    dev.live = true;
    dev.bus = bus;
    dev.hc = hc;
    dev.speed = speed;
    dev.low = speed == 2;
    dev.mps0 = EP0_MPS_DEFAULT;
    dev.hub = hub;
    dev.port = port;
    puts("    usb: ");
    where_is(hub, port);
    puts(match speed {
        2 => "low-speed device: ",
        3 => "high-speed device: ",
        _ => "full-speed device: ",
    });
    if bus == BUS_XHCI {
        // the controller addresses the device: a slot, the route through the hubs
        let (root_port, route, tt) = match parent {
            None => (port.wrapping_sub(100), 0u32, None),
            Some(p) => {
                let pd = devs[p];
                let mut tier = 0u32;
                while tier < 5 && (pd.route >> (4 * tier)) & 0xF != 0 {
                    tier += 1;
                }
                let route = pd.route | (((port as u32) & 0xF) << (4 * tier));
                let tt = if speed != 3 {
                    if pd.speed == 3 { Some((pd.slot_id, port)) } else if pd.tt_slot != 0 { Some((pd.tt_slot, pd.tt_port)) } else { None }
                } else {
                    None
                };
                (pd.root_port, route, tt)
            }
        };
        dev.root_port = root_port;
        dev.route = route;
        if let Some((ts, tp)) = tt {
            dev.tt_slot = ts;
            dev.tt_port = tp;
        }
        dev.slot_id = match xhci::new_device(root_port, route, speed, tt) {
            Some(sid) => sid,
            None => {
                puts(": no slot or address from the controller\n");
                return None;
            }
        };
        dev.addr = xhci::address_of(dev.slot_id);
        dev.mps0 = if speed == 3 { 64 } else { 8 };
        let mut d8 = [0u8; 8];
        if let Err(e) = get_descriptor(&dev, 1, 0, 0, &mut d8) {
            puts("no device descriptor (");
            puts(e);
            puts(")\n");
            xhci::free_slot(dev.slot_id);
            return None;
        }
        if d8[7] >= 8 && d8[7] as u16 != dev.mps0 {
            dev.mps0 = d8[7] as u16;
            if !xhci::set_mps0(dev.slot_id, dev.mps0) {
                puts("(endpoint 0 size not accepted) ");
            }
        }
    } else {
        let mut d8 = [0u8; 8];
        if let Err(e) = get_descriptor(&dev, 1, 0, 0, &mut d8) {
            puts("no device descriptor (");
            puts(e);
            puts(")\n");
            return None;
        }
        if d8[7] >= 8 {
            dev.mps0 = d8[7] as u16;
        }
        let addr = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NEXT_ADDR)) };
        if addr > 127 {
            puts("no addresses left\n");
            return None;
        }
        if let Err(e) = set_address(&dev, addr) {
            puts("SET_ADDRESS failed (");
            puts(e);
            puts(")\n");
            return None;
        }
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NEXT_ADDR), addr + 1) };
        time::delay_ms(2);
        dev.addr = addr;
    }
    let mut d18 = [0u8; 18];
    if get_descriptor(&dev, 1, 0, 0, &mut d18).map(|n| n >= 18).unwrap_or(false) {
        dev.vid = u16::from_le_bytes([d18[8], d18[9]]);
        dev.pid = u16::from_le_bytes([d18[10], d18[11]]);
    }
    // vendor:product as lsusb prints them (046d:c077)
    for v in [dev.vid, dev.pid] {
        crate::put_hex8((v >> 8) as u8);
        crate::put_hex8(v as u8);
        if v == dev.vid {
            puts(":");
        }
    }
    puts(" address ");
    put_dec(dev.addr as u32);
    // HOM3 Linux's (BOOT > USB, `vm usb give`): addressed and left exactly
    // so: no configuration set, no driver of HOM3OS's. HOM3 Linux's own
    // drivers take it from here through vusb.rs.
    if bus == BUS_XHCI && is_given(hub, port) {
        dev.kind = KIND_GIVEN;
        puts(": HOM3 Linux's (its own drivers use it; HOM3OS only carries its transfers)\n");
        devs[slot] = dev;
        crate::vusb::arrived(slot);
        return Some(slot);
    }
    // the configuration: its interfaces decide what this is
    let mut cfg = [0u8; 512];
    let total = match get_descriptor(&dev, 2, 0, 0, &mut cfg[..9]) {
        Ok(n) if n >= 9 => (u16::from_le_bytes([cfg[2], cfg[3]]) as usize).min(cfg.len()),
        _ => {
            puts(": no configuration descriptor\n");
            return None;
        }
    };
    let got = get_descriptor(&dev, 2, 0, 0, &mut cfg[..total]).unwrap_or(0);
    let cfg_value = cfg[5];
    let dclass = d18[4];
    let mut ifs = [NO_IFACE; 8];
    let nif = interfaces(&cfg[..got], &mut ifs);
    // EHCI keeps high-speed bulk-only storage; anything else goes back to the
    // USB 1.1 controller (its OHCI companion) before it is configured
    if bus == BUS_EHCI && !ifs[..nif].iter().any(|i| i.class == 8 && i.proto == 0x50 && i.bulk_in != 0 && i.bulk_out != 0) {
        puts(": not storage: to the USB 1.1 controller\n");
        return None;
    }
    if let Err(e) = set_configuration(&dev, cfg_value) {
        puts(": SET_CONFIGURATION failed (");
        puts(e);
        puts(")\n");
        return None;
    }
    let is_hub = dclass == 9 || ifs[..nif].iter().any(|i| i.class == 9);
    if is_hub {
        dev.kind = KIND_HUB;
        puts(": hub");
        devs[slot] = dev;
        hub_setup(slot);
        return Some(slot);
    }
    // storage: bulk-only SCSI (class 8, subclass 6 transparent SCSI or 5/2, protocol 0x50)
    if let Some(st) = ifs[..nif].iter().find(|i| i.class == 8 && i.proto == 0x50 && i.bulk_in != 0 && i.bulk_out != 0) {
        dev.kind = KIND_STORAGE;
        dev.iface = st.num;
        dev.bulk_in = st.bulk_in;
        dev.bulk_out = st.bulk_out;
        dev.mps_in = st.bulk_in_mps;
        dev.mps_out = st.bulk_out_mps;
        puts(": storage");
        match (add_bulk_ed(&dev, dev.bulk_in, 2, dev.mps_in), add_bulk_ed(&dev, dev.bulk_out, 1, dev.mps_out)) {
            (Some(i), Some(o)) => {
                dev.ed_in = i as u8;
                dev.ed_out = o as u8;
            }
            _ => {
                puts(" (no room for its endpoints)\n");
                return None;
            }
        }
        devs[slot] = dev;
        if msc_init(slot) {
            crate::media::mount(slot);
        }
        return Some(slot);
    }
    // a serial radio (serial.rs, /dev/hom3/radio): CDC-ACM (a control
    // interface of class 2/2 and a data interface of class 10 with bulk in
    // and out: an ESP32 with native USB), or a Silicon Labs CP210x (vendor
    // class, bulk in and out: the Heltec V3). One at a time.
    if let Some((model, ctl, data)) = serial_match(dev.vid, dev.pid, &ifs[..nif]) {
        if devs.iter().any(|d| d.live && d.kind == KIND_SERIAL) {
            puts("a second serial radio: not used\n");
            return None;
        }
        dev.kind = KIND_SERIAL;
        dev.serial = model;
        dev.iface = ctl;
        dev.ep = data.bulk_in & 0x0F;
        dev.ep_mps = data.bulk_in_mps;
        dev.bulk_out = data.bulk_out & 0x0F;
        dev.mps_out = data.bulk_out_mps;
        dev.binterval = 0;
        puts(if model == SERIAL_CDC { "serial radio (CDC-ACM)" } else { "serial radio (CP210x)" });
        if !serial_line(&dev, 115_200) || !serial_modem(&dev, true, true) {
            puts(": its line setup was refused\n");
            return None;
        }
        let o = match add_bulk_ed(&dev, dev.bulk_out, 1, dev.mps_out) {
            Some(o) => o,
            None => {
                puts(" (no room for its endpoints)\n");
                return None;
            }
        };
        dev.ed_out = o as u8;
        if !add_interrupt(&mut dev) {
            puts(" (no room for its receive endpoint)\n");
            return None;
        }
        devs[slot] = dev;
        puts(": /dev/hom3/radio, 115200 8N1\n");
        return Some(slot);
    }
    // HID: boot interfaces by their protocol, others by their report descriptor
    let mut used = 0usize;
    let mut have_kbd = false;
    let mut have_mouse = false;
    for i in 0..nif {
        let f = ifs[i];
        if f.class != 3 || f.int_in == 0 {
            continue;
        }
        let mut hd = dev;
        hd.iface = f.num;
        hd.ep = f.int_in;
        hd.ep_mps = f.int_mps;
        hd.binterval = f.int_interval;
        let mut kind = 0u8;
        if f.sub == 1 && (f.proto == 1 || f.proto == 2) {
            kind = if f.proto == 1 { KIND_KEYBOARD } else { KIND_MOUSE };
            let _ = control(&dev, &setup(0x21, 0x0B, 0, f.num as u16, 0), &mut [], true); // boot protocol
        } else if f.hid_len > 0 {
            let mut rd_buf = [0u8; 512];
            let want = (f.hid_len as usize).min(rd_buf.len());
            if let Ok(n) = control(&dev, &setup(0x81, 6, 0x2200, f.num as u16, want as u16), &mut rd_buf[..want], false) {
                if let Some(hi) = hid_parse(&rd_buf[..n]) {
                    kind = hi.kind;
                    hd.report_id = hi.report_id;
                    if hi.kind == KIND_MOUSE && hi.x.1 != 0 && hi.y.1 != 0 {
                        hd.btn = if hi.btn.1 != 0 { hi.btn } else { (0, 0) };
                        hd.x = hi.x;
                        hd.y = hi.y;
                        hd.wheel = hi.wheel;
                        crate::pointer::device(hd.vid, hd.pid); // event1 names this mouse
                    }
                }
            }
        }
        if (kind == KIND_KEYBOARD && have_kbd) || (kind == KIND_MOUSE && have_mouse) || (kind != KIND_KEYBOARD && kind != KIND_MOUSE) {
            continue;
        }
        let _ = control(&dev, &setup(0x21, 0x0A, 0, f.num as u16, 0), &mut [], true); // no idle reports
        hd.kind = kind;
        if !add_interrupt(&mut hd) {
            puts(" (no room for an endpoint)");
            continue;
        }
        let target = if used == 0 {
            slot
        } else {
            match devs.iter().position(|d| !d.live) {
                Some(s2) => s2,
                None => continue,
            }
        };
        devs[target] = hd;
        used += 1;
        if kind == KIND_KEYBOARD {
            have_kbd = true;
            puts(": keyboard");
        } else {
            have_mouse = true;
            puts(": mouse");
        }
        if hd.report_id != 0 {
            puts(" (report id ");
            put_dec(hd.report_id as u32);
            puts(")");
        }
        puts(if f.sub == 1 { " boot protocol" } else { " report protocol" });
    }
    if used > 0 {
        puts("\n");
        return Some(slot);
    }
    // nothing we drive: say exactly what it offered
    dev.kind = KIND_OTHER;
    puts(": class ");
    put_dec(dclass as u32);
    puts(", interfaces:");
    for i in 0..nif {
        let f = ifs[i];
        puts(" ");
        put_dec(f.class as u32);
        puts("/");
        put_dec(f.sub as u32);
        puts("/");
        put_dec(f.proto as u32);
        if f.int_in != 0 {
            puts(" int-in");
            put_dec(f.int_in as u32);
        }
        if f.bulk_in != 0 {
            puts(" bulk-in");
            put_dec(f.bulk_in as u32);
        }
        if f.bulk_out != 0 {
            puts(" bulk-out");
            put_dec(f.bulk_out as u32);
        }
        if f.hid_len != 0 {
            puts(" hid");
            put_dec(f.hid_len as u32);
        }
        puts(";");
    }
    puts(" not used\n");
    devs[slot] = dev;
    Some(slot)
}

// ---------------------------------------------------------------- devices handed to HOM3 Linux
fn is_given(hub: u8, port: u8) -> bool {
    let g = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(GIVEN)) };
    port != 0 && g.iter().any(|&m| m == (hub, port))
}
fn unmark(hub: u8, port: u8) {
    let g = unsafe { &mut *core::ptr::addr_of_mut!(GIVEN) };
    for m in g.iter_mut() {
        if *m == (hub, port) {
            *m = (0, 0);
        }
    }
}

/// One physical device on the USB 3.0 controller's bus that could be, or
/// is, HOM3 Linux's (never a hub: the hub stays HOM3OS's).
#[derive(Clone, Copy)]
pub struct Cand {
    pub hub: u8,
    pub port: u8,
    pub vid: u16,
    pub pid: u16,
    pub kind: u8,
    pub given: bool,
}
pub const NO_CAND: Cand = Cand { hub: 0, port: 0, vid: 0, pid: 0, kind: 0, given: false };

/// The devices that can change hands, in a stable order (by hub, then port).
pub fn candidates(out: &mut [Cand; 8]) -> usize {
    let devs = unsafe { &*core::ptr::addr_of!(DEVS) };
    let mut n = 0;
    for d in devs.iter() {
        if !d.live || d.bus != BUS_XHCI || d.kind == KIND_HUB || d.dead {
            continue;
        }
        if out[..n].iter().any(|c| c.hub == d.hub && c.port == d.port) {
            continue; // a second function of the same device
        }
        if n < out.len() {
            out[n] = Cand { hub: d.hub, port: d.port, vid: d.vid, pid: d.pid, kind: d.kind, given: d.kind == KIND_GIVEN };
            n += 1;
        }
    }
    out[..n].sort_unstable_by_key(|c| (c.hub, c.port));
    n
}

/// The device at (hub, port) becomes HOM3 Linux's: HOM3OS lets go of it
/// (a stick is unmounted, a keyboard stops typing here) and the port is
/// marked, so the next look at the port addresses it again and leaves it
/// unconfigured for HOM3 Linux. False when it cannot be (no such device, a
/// hub, no room, or the controller cannot carry it).
pub fn give(hub: u8, port: u8) -> bool {
    let known = match device_below(BUS_XHCI, hub, port) {
        Some(s) => unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[s])) },
        None => return false,
    };
    if known.kind == KIND_HUB || known.kind == KIND_GIVEN || !xhci::raw_possible() {
        return false;
    }
    let g = unsafe { &mut *core::ptr::addr_of_mut!(GIVEN) };
    let free = match g.iter().position(|&m| m == (0, 0)) {
        Some(i) => i,
        None => return false,
    };
    g[free] = (hub, port);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(QUIET_FORGET), true) };
    forget_below(BUS_XHCI, hub, port);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(QUIET_FORGET), false) };
    rescan_soon();
    true
}

/// The device at (hub, port) is HOM3OS's again: HOM3 Linux is told it left,
/// and the next look at the port sets it up for HOM3OS as when plugged in.
pub fn take(hub: u8, port: u8) {
    unmark(hub, port);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(QUIET_FORGET), true) };
    forget_below(BUS_XHCI, hub, port);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(QUIET_FORGET), false) };
    rescan_soon();
}

/// Every handed-over device back to HOM3OS (HOM3 Linux stopped).
pub fn take_all() -> usize {
    let g = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(GIVEN)) };
    let mut n = 0;
    for &(hub, port) in g.iter() {
        if port != 0 {
            take(hub, port);
            n += 1;
        }
    }
    n
}
fn rescan_soon() {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NEXT_SCAN_MS), 0) };
}

fn given(s: usize) -> Option<Dev> {
    if s >= MAX_DEVS {
        return None;
    }
    let d = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[s])) };
    if d.live && d.kind == KIND_GIVEN && d.bus == BUS_XHCI {
        Some(d)
    } else {
        None
    }
}
/// A handed-over device as HOM3 Linux is told of it: (speed as Linux counts
/// it: 1 low, 2 full, 3 high; vendor; product).
pub fn raw_info(s: usize) -> Option<(u8, u16, u16)> {
    let d = given(s)?;
    let speed = match d.speed {
        2 => 1,
        3 => 3,
        _ => 2,
    };
    Some((speed, d.vid, d.pid))
}
/// Where a handed-over device hangs: (hub address, port).
pub fn raw_where(s: usize) -> Option<(u8, u8)> {
    let d = given(s)?;
    Some((d.hub, d.port))
}
/// What went wrong, as the errno HOM3 Linux's drivers expect in a URB.
pub fn raw_errno(code: u32) -> i32 {
    match code {
        0 => -110,                 // no answer: ETIMEDOUT
        xhci::CC_STALL => -32,     // EPIPE
        3 => -75,                  // babble: EOVERFLOW
        _ => -71,                  // EPROTO
    }
}
/// A control transfer of HOM3 Linux's on a handed-over device.
pub fn raw_control(s: usize, setup: &[u8; 8], data: &mut [u8], out: bool) -> Result<usize, i32> {
    let d = given(s).ok_or(-19)?; // ENODEV
    xhci::control(d.slot_id, setup, data, out).map_err(|e| match e {
        "stall" => -32,
        "timed out" => -110,
        _ => -71,
    })
}
/// The ring of one of its endpoints (made on first use).
pub fn raw_ep(s: usize, ep_addr: u8, kind: u8, mps: u16, interval: u8) -> Option<usize> {
    let d = given(s)?;
    xhci::raw_endpoint(d.slot_id, ep_addr, kind, mps, interval, d.speed)
}
/// An OUT transfer of HOM3 Linux's, waited for. A stalled endpoint is put
/// back in service at once (HOM3 Linux then clears the halt on the device).
pub fn raw_out(ring: usize, data: &[u8]) -> Result<usize, i32> {
    match xhci::raw_out(ring, data) {
        Ok(n) => Ok(n),
        Err(c) => {
            if c == xhci::CC_STALL {
                let (slot, dci) = xhci::ring_ids(ring);
                xhci::recover(slot, dci);
            }
            Err(raw_errno(c))
        }
    }
}
/// Its endpoints taken away, to be made new at their next use (data toggles
/// at zero again): after SET_CONFIGURATION and SET_INTERFACE.
pub fn raw_reset_eps(s: usize) {
    if let Some(d) = given(s) {
        xhci::raw_drop(d.slot_id, 0);
    }
}
/// One endpoint the same way: after CLEAR_FEATURE(ENDPOINT_HALT) on it.
pub fn raw_reset_ep(s: usize, ep_addr: u8) {
    if let Some(d) = given(s) {
        let dci = (ep_addr & 0xF) * 2 + (ep_addr >> 7);
        xhci::raw_drop(d.slot_id, dci);
    }
}

fn where_is(hub: u8, port: u8) {
    if hub == 0 && port >= 100 {
        puts("USB 3.0 port ");
        put_dec(port as u32 - 100);
        puts(": ");
        return;
    }
    if hub == 0 {
        puts("port ");
        put_dec(port as u32);
        puts(": ");
    } else {
        puts("hub ");
        put_dec(hub as u32);
        puts(" port ");
        put_dec(port as u32);
        puts(": ");
    }
}

/// One interface of a configuration (alternate setting 0): class triple,
/// its interrupt IN endpoint, its bulk endpoints, its HID report length.
#[derive(Clone, Copy)]
pub struct Iface {
    pub num: u8,
    pub class: u8,
    pub sub: u8,
    pub proto: u8,
    pub int_in: u8,
    pub int_mps: u16,
    pub int_interval: u8,
    pub bulk_in: u8,
    pub bulk_in_mps: u16,
    pub bulk_out: u8,
    pub bulk_out_mps: u16,
    pub hid_len: u16,
}
const NO_IFACE: Iface = Iface { num: 0, class: 0, sub: 0, proto: 0, int_in: 0, int_mps: 8, int_interval: 10, bulk_in: 0, bulk_in_mps: 64, bulk_out: 0, bulk_out_mps: 64, hid_len: 0 };

/// The interfaces a configuration describes (USB 2.0 9.6.5 / 9.6.6, HID 6.2.1).
pub fn interfaces(cfg: &[u8], out: &mut [Iface; 8]) -> usize {
    let mut n = 0usize;
    let mut cur: Option<usize> = None;
    let mut i = 0usize;
    while i + 2 <= cfg.len() {
        let len = cfg[i] as usize;
        let t = cfg[i + 1];
        if len < 2 || i + len > cfg.len() {
            break;
        }
        match t {
            4 if len >= 9 => {
                if cfg[i + 3] == 0 && n < 8 {
                    out[n] = Iface { num: cfg[i + 2], class: cfg[i + 5], sub: cfg[i + 6], proto: cfg[i + 7], ..NO_IFACE };
                    cur = Some(n);
                    n += 1;
                } else {
                    cur = None; // an alternate setting: its endpoints are not ours
                }
            }
            0x21 if len >= 9 => {
                if let Some(c) = cur {
                    if cfg[i + 6] == 0x22 {
                        out[c].hid_len = u16::from_le_bytes([cfg[i + 7], cfg[i + 8]]);
                    }
                }
            }
            5 if len >= 7 => {
                if let Some(c) = cur {
                    let addr = cfg[i + 2];
                    let attr = cfg[i + 3] & 3;
                    let mps = u16::from_le_bytes([cfg[i + 4], cfg[i + 5]]) & 0x7FF;
                    let input = addr & 0x80 != 0;
                    if attr == 3 && input && out[c].int_in == 0 {
                        out[c].int_in = addr & 0xF;
                        out[c].int_mps = mps;
                        out[c].int_interval = cfg[i + 6];
                    } else if attr == 2 && input && out[c].bulk_in == 0 {
                        out[c].bulk_in = addr & 0xF;
                        out[c].bulk_in_mps = mps;
                    } else if attr == 2 && !input && out[c].bulk_out == 0 {
                        out[c].bulk_out = addr & 0xF;
                        out[c].bulk_out_mps = mps;
                    }
                }
            }
            _ => {}
        }
        i += len;
    }
    n
}

/// What a HID report descriptor says about the device: its first keyboard or
/// mouse application collection, the report id its reports carry (0 = none)
/// and, for a mouse, where the buttons, X and Y bits sit (HID 1.11 6.2.2).
#[derive(Clone, Copy)]
pub struct HidInfo {
    pub kind: u8,
    pub report_id: u8,
    pub btn: (u16, u16),
    pub x: (u16, u16),
    pub y: (u16, u16),
    pub wheel: (u16, u16),
}

pub fn hid_parse(d: &[u8]) -> Option<HidInfo> {
    let mut page = 0u32;
    let mut report_id = 0u8;
    let mut size = 0u32;
    let mut count = 0u32;
    let mut usages = [0u32; 16];
    let mut nus = 0usize;
    let mut umin = 0u32;
    let mut umax = 0u32;
    let mut depth = 0u32;
    let mut app_kind = 0u8;
    let mut bits = 0u32;
    let mut info = HidInfo { kind: 0, report_id: 0, btn: (0, 0), x: (0, 0), y: (0, 0), wheel: (0, 0) };
    let mut have_input = false;
    let mut i = 0usize;
    while i < d.len() {
        let p = d[i];
        if p == 0xFE {
            // long item: skip
            if i + 1 >= d.len() {
                break;
            }
            i += 3 + d[i + 1] as usize;
            continue;
        }
        let sz = [0usize, 1, 2, 4][(p & 3) as usize];
        if i + 1 + sz > d.len() {
            break;
        }
        let mut data = 0u32;
        for k in 0..sz {
            data |= (d[i + 1 + k] as u32) << (8 * k);
        }
        let tag = p >> 4;
        match (p >> 2) & 3 {
            1 => match tag {
                0 => page = data,
                7 => size = data,
                8 => {
                    report_id = data as u8;
                    bits = 0;
                }
                9 => count = data,
                _ => {}
            },
            2 => match tag {
                0 => {
                    if nus < 16 {
                        usages[nus] = if sz == 4 { data } else { (page << 16) | data };
                        nus += 1;
                    }
                }
                1 => umin = if sz == 4 { data } else { (page << 16) | data },
                2 => umax = if sz == 4 { data } else { (page << 16) | data },
                _ => {}
            },
            0 => {
                match tag {
                    0xA => {
                        if depth == 0 && data == 1 && nus > 0 {
                            app_kind = match usages[0] {
                                0x0001_0006 => KIND_KEYBOARD,
                                0x0001_0002 => KIND_MOUSE,
                                _ => KIND_OTHER,
                            };
                            info = HidInfo { kind: app_kind, report_id: 0, btn: (0, 0), x: (0, 0), y: (0, 0), wheel: (0, 0) };
                            have_input = false;
                            bits = 0;
                        }
                        depth += 1;
                    }
                    0xC => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            if (app_kind == KIND_KEYBOARD || app_kind == KIND_MOUSE) && have_input {
                                return Some(info);
                            }
                            app_kind = 0;
                        }
                    }
                    8 => {
                        if app_kind == KIND_KEYBOARD || app_kind == KIND_MOUSE {
                            if !have_input {
                                info.report_id = report_id;
                                have_input = true;
                            }
                            if app_kind == KIND_MOUSE {
                                let is_const = data & 1 != 0;
                                if !is_const {
                                    if page == 9 && info.btn.1 == 0 {
                                        info.btn = (bits as u16, (count * size).min(8) as u16);
                                    } else {
                                        // X and Y by listed usage or by the usage range
                                        let mut k = 0u32;
                                        let mut uu = [0u32; 16];
                                        let mut nu = 0usize;
                                        if nus > 0 {
                                            uu = usages;
                                            nu = nus;
                                        } else if umin != 0 && umax >= umin {
                                            let mut u = umin;
                                            while u <= umax && nu < 16 {
                                                uu[nu] = u;
                                                nu += 1;
                                                u += 1;
                                            }
                                        }
                                        while (k as usize) < nu && k < count {
                                            let u = uu[k as usize];
                                            if u == 0x0001_0030 && info.x.1 == 0 {
                                                info.x = ((bits + k * size) as u16, size as u16);
                                            } else if u == 0x0001_0031 && info.y.1 == 0 {
                                                info.y = ((bits + k * size) as u16, size as u16);
                                            } else if u == 0x0001_0038 && info.wheel.1 == 0 {
                                                info.wheel = ((bits + k * size) as u16, size as u16); // the wheel
                                            }
                                            k += 1;
                                        }
                                    }
                                }
                            }
                            bits += size * count;
                        }
                        nus = 0;
                        umin = 0;
                        umax = 0;
                    }
                    _ => {
                        nus = 0;
                        umin = 0;
                        umax = 0;
                    }
                }
                if tag == 0xA {
                    nus = 0;
                    umin = 0;
                    umax = 0;
                }
            }
            _ => {}
        }
        i += 1 + sz;
    }
    None
}

/// A field of `width` bits at bit `off` of a report, little-endian bit order.
pub fn bits_at(rep: &[u8], off: u16, width: u16) -> u32 {
    let mut v = 0u32;
    for k in 0..width.min(32) {
        let b = (off + k) as usize;
        if b / 8 < rep.len() && rep[b / 8] >> (b % 8) & 1 != 0 {
            v |= 1 << k;
        }
    }
    v
}

/// Sign-extend a `width`-bit field.
pub fn signed(v: u32, width: u16) -> i32 {
    if width == 0 || width >= 32 {
        return v as i32;
    }
    let sh = 32 - width as u32;
    ((v << sh) as i32) >> sh
}

/// An interrupt IN endpoint on the periodic list: its ED, two TDs (active
/// and tail), a buffer; the ED heads the list every frame.
fn add_interrupt(dev: &mut Dev) -> bool {
    if dev.bus == BUS_XHCI {
        // a radio's receive endpoint is bulk; a keyboard's or mouse's, interrupt
        let kind = if dev.kind == KIND_SERIAL { 2 } else { 3 };
        return match xhci::add_endpoint(dev.slot_id, dev.ep | 0x80, kind, dev.ep_mps, dev.binterval, dev.speed) {
            Some(ring) => {
                dev.ed = ring as u8;
                true
            }
            None => false,
        };
    }
    let k = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NEXT_INT)) };
    let td_a = TD_INT_FIRST + 2 * k;
    if td_a + 1 >= N_TD || BUF_INT_FIRST + k > BUF_INT_LAST {
        return false;
    }
    let ed_slot = match alloc_ed() {
        Some(e) => e,
        None => return false,
    };
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NEXT_INT), k + 1) };
    dev.ed = ed_slot as u8;
    dev.td_a = td_a as u8;
    dev.td_b = (td_a + 1) as u8;
    dev.buf = (BUF_INT_FIRST + k) as u8;
    let mps = dev.ep_mps.min(64);
    let ed = ed_at(ed_slot);
    let buf = buf_at(dev.buf as usize);
    td_write(td_a, td_word0(2, 0, true), buf as u32, td_at(td_a + 1) as u32, (buf + mps as usize - 1) as u32);
    td_write(td_a + 1, 0, 0, 0, 0);
    let hcs = unsafe { &*core::ptr::addr_of!(HCS) };
    let hcca = hcs[dev.hc as usize].hcca;
    let old_head = r32(hcca);
    w32(ed, ed_word0(dev.addr, dev.ep, 2, dev.low, mps));
    w32(ed + 4, td_at(td_a + 1) as u32);
    w32(ed + 8, td_at(td_a) as u32);
    w32(ed + 12, old_head);
    barrier();
    for i in 0..32 {
        w32(hcca + i * 4, ed as u32);
    }
    barrier();
    true
}

// ---------------------------------------------------------------- serial radios (serial.rs)
/// The radio among a device's interfaces: (model, the interface its line
/// requests go to, the interface with its bulk endpoints).
pub fn serial_match(vid: u16, pid: u16, ifs: &[Iface]) -> Option<(u8, u8, Iface)> {
    if let Some(c) = ifs.iter().find(|i| i.class == 2 && i.sub == 2) {
        if let Some(d) = ifs.iter().find(|i| i.class == 10 && i.bulk_in != 0 && i.bulk_out != 0) {
            return Some((SERIAL_CDC, c.num, *d));
        }
    }
    if vid == 0x10C4 && (pid == 0xEA60 || pid == 0xEA70 || pid == 0xEA71 || pid == 0xEA7A) {
        if let Some(d) = ifs.iter().find(|i| i.class == 0xFF && i.bulk_in != 0 && i.bulk_out != 0) {
            return Some((SERIAL_CP210X, d.num, *d));
        }
    }
    None
}

/// The line at `baud`, 8 data bits, no parity, 1 stop bit (CDC PSTN 1.2
/// SET_LINE_CODING; CP210x AN571 IFC_ENABLE, SET_BAUDRATE, SET_LINE_CTL).
fn serial_line(dev: &Dev, baud: u32) -> bool {
    let w = dev.iface as u16;
    if dev.serial == SERIAL_CDC {
        let b = baud.to_le_bytes();
        let mut lc = [b[0], b[1], b[2], b[3], 0, 0, 8];
        control(dev, &setup(0x21, 0x20, 0, w, 7), &mut lc, true).is_ok()
    } else {
        if control(dev, &setup(0x41, 0x00, 1, w, 0), &mut [], true).is_err() {
            return false;
        }
        let mut b = baud.to_le_bytes();
        control(dev, &setup(0x41, 0x1E, 0, w, 4), &mut b, true).is_ok() && control(dev, &setup(0x41, 0x03, 0x0800, w, 0), &mut [], true).is_ok()
    }
}

/// DTR and RTS (CDC SET_CONTROL_LINE_STATE; CP210x SET_MHS with both masks).
fn serial_modem(dev: &Dev, dtr: bool, rts: bool) -> bool {
    let w = dev.iface as u16;
    let v: u16 = (if dtr { 1 } else { 0 }) | (if rts { 2 } else { 0 });
    if dev.serial == SERIAL_CDC {
        control(dev, &setup(0x21, 0x22, v, w, 0), &mut [], true).is_ok()
    } else {
        control(dev, &setup(0x41, 0x07, v | 0x0300, w, 0), &mut [], true).is_ok()
    }
}

fn serial_dev() -> Option<Dev> {
    let devs = unsafe { &*core::ptr::addr_of!(DEVS) };
    devs.iter().find(|d| d.live && !d.dead && d.kind == KIND_SERIAL).copied()
}

pub fn serial_present() -> bool {
    serial_dev().is_some()
}

/// serial.rs: `data` out to the radio, in bulk transfers of up to 4 KiB.
pub fn serial_write(data: &[u8]) -> Result<usize, &'static str> {
    let dev = serial_dev().ok_or("no radio")?;
    let mut done = 0;
    let mut chunk = [0u8; 4096];
    while done < data.len() {
        let n = (data.len() - done).min(chunk.len());
        chunk[..n].copy_from_slice(&data[done..done + n]);
        let moved = bulk(&dev, dev.ed_out as usize, &mut chunk[..n], true)?;
        done += moved;
        if moved < n {
            break;
        }
    }
    Ok(done)
}

/// serial.rs: a new baud rate from termios.
pub fn serial_set_line(baud: u32) -> bool {
    match serial_dev() {
        Some(dev) => serial_line(&dev, baud),
        None => false,
    }
}

/// serial.rs: DTR and RTS from the TIOCM calls.
pub fn serial_set_modem(dtr: bool, rts: bool) -> bool {
    match serial_dev() {
        Some(dev) => serial_modem(&dev, dtr, rts),
        None => false,
    }
}

// ---------------------------------------------------------------- hubs
fn hub_setup(slot: usize) {
    let devs = unsafe { &mut *core::ptr::addr_of_mut!(DEVS) };
    let dev = devs[slot];
    let mut hd = [0u8; 9];
    let n = match control(&dev, &setup(0xA0, 6, 0x2900, 0, 9), &mut hd, false) {
        Ok(n) if n >= 5 => hd[2],
        _ => {
            puts(" (no hub descriptor)\n");
            return;
        }
    };
    let ports = n.min(8);
    devs[slot].hub_ports = ports;
    puts(" with ");
    put_dec(ports as u32);
    puts(" ports");
    if dev.bus == BUS_XHCI {
        // the controller must know the slot is a hub (and its TT when high speed)
        let ttt = (hd[3] >> 5) & 3;
        if !xhci::hub_slot(dev.slot_id, ports, dev.speed == 3, false, ttt) {
            puts(" (hub context refused)");
        }
    }
    puts("\n");
    for p in 1..=ports {
        let _ = control(&dev, &setup(0x23, 3, 8, p as u16, 0), &mut [], true); // PORT_POWER
    }
    let potpgt = hd[5] as u64 * 2;
    time::delay_ms(potpgt + 100);
    for p in 1..=ports {
        hub_port_check(slot, p);
    }
}

/// A hub port: on a new connection, reset it and enumerate what is there.
fn hub_port_check(slot: usize, port: u8) {
    let dev = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[slot])) };
    let mut st = [0u8; 4];
    if control(&dev, &setup(0xA3, 0, 0, port as u16, 4), &mut st, false).is_err() {
        return;
    }
    let status = u16::from_le_bytes([st[0], st[1]]);
    let change = u16::from_le_bytes([st[2], st[3]]);
    if change & 1 != 0 {
        let _ = control(&dev, &setup(0x23, 1, 16, port as u16, 0), &mut [], true); // C_PORT_CONNECTION
        forget_below(dev.bus, dev.addr, port);
    }
    let connected = status & 1 != 0;
    let known = device_below(dev.bus, dev.addr, port).is_some();
    if !connected || known {
        return;
    }
    // the connection holds still for 100 ms before the reset
    if !debounced(&mut || {
        let mut s = [0u8; 4];
        if control(&dev, &setup(0xA3, 0, 0, port as u16, 4), &mut s, false).is_err() {
            return Some(false);
        }
        let status = u16::from_le_bytes([s[0], s[1]]);
        let change = u16::from_le_bytes([s[2], s[3]]);
        if change & 1 != 0 {
            let _ = control(&dev, &setup(0x23, 1, 16, port as u16, 0), &mut [], true); // C_PORT_CONNECTION
            if status & 1 != 0 {
                return None;
            }
        }
        Some(status & 1 != 0)
    }) {
        return;
    }
    // reset the port: 10 ms minimum, the hub reports completion
    let _ = control(&dev, &setup(0x23, 3, 4, port as u16, 0), &mut [], true); // PORT_RESET
    let t0 = time::uptime_ms_raw();
    loop {
        time::delay_ms(20);
        if control(&dev, &setup(0xA3, 0, 0, port as u16, 4), &mut st, false).is_err() {
            return;
        }
        let s = u16::from_le_bytes([st[0], st[1]]);
        let c = u16::from_le_bytes([st[2], st[3]]);
        if c & (1 << 4) != 0 || s & (1 << 4) == 0 {
            let _ = control(&dev, &setup(0x23, 1, 20, port as u16, 0), &mut [], true); // C_PORT_RESET
            let speed = if s & (1 << 9) != 0 { 2 } else if s & (1 << 10) != 0 { 3 } else { 1 };
            time::delay_ms(10);
            enumerate(dev.bus, dev.hc, speed, dev.addr, port, Some(slot));
            return;
        }
        if time::uptime_ms_raw().saturating_sub(t0) > 500 {
            return;
        }
    }
}

fn device_below(bus: u8, hub: u8, port: u8) -> Option<usize> {
    let devs = unsafe { &*core::ptr::addr_of!(DEVS) };
    devs.iter().position(|d| d.live && d.bus == bus && d.hub == hub && d.port == port)
}

/// A device unplugged (and everything below it, if it was a hub): its
/// endpoint skipped, its slot freed.
fn forget_below(bus: u8, hub: u8, port: u8) {
    let mut any = false;
    while let Some(s) = device_below(bus, hub, port) {
        let devs = unsafe { &mut *core::ptr::addr_of_mut!(DEVS) };
        let d = devs[s];
        if d.bus == BUS_EHCI {
            ehci::forget(d.hc as usize, d.addr);
        }
        if d.kind == KIND_MOUSE {
            screen::cursor_hide(); // unplugged: the arrow goes
        }
        if d.kind == KIND_SERIAL {
            crate::serial::gone();
        }
        if d.bus == 0 {
            if d.kind == KIND_SERIAL {
                for slot in [d.ed, d.ed_out] {
                    let ed = ed_at(slot as usize);
                    w32(ed, r32(ed) | (1 << 14)); // sK: its receive and send EDs skipped from now on
                }
            }
            if d.kind == KIND_KEYBOARD || d.kind == KIND_MOUSE {
                let ed = ed_at(d.ed as usize);
                w32(ed, r32(ed) | (1 << 14)); // sK: skip from now on
            }
            if d.kind == KIND_STORAGE {
                for slot in [d.ed_in, d.ed_out] {
                    let ed = ed_at(slot as usize);
                    w32(ed, r32(ed) | (1 << 14));
                }
            }
        }
        if d.kind == KIND_STORAGE {
            crate::media::unmount_dev(s);
        }
        if d.kind == KIND_HUB {
            for p in 1..=d.hub_ports {
                forget_below(bus, d.addr, p);
            }
        }
        if d.kind == KIND_GIVEN {
            crate::vusb::gone(s); // HOM3 Linux is told it left; its port is HOM3OS's again
            unmark(d.hub, d.port);
        }
        devs[s] = NO_DEV;
        // the xHCI slot goes once no other function of the device holds it
        if d.bus == BUS_XHCI && !devs.iter().any(|o| o.live && o.bus == BUS_XHCI && o.slot_id == d.slot_id) {
            xhci::free_slot(d.slot_id);
        }
        any = true;
    }
    if any && !unsafe { core::ptr::read_volatile(core::ptr::addr_of!(QUIET_FORGET)) } {
        puts("    usb: ");
        where_is(hub, port);
        puts("unplugged\n");
    }
}

// ---------------------------------------------------------------- mass storage (bulk-only, SCSI)
/// One command at a time on a stick, its CBW to its CSW: a program's read
/// of its stick and HOM3OS's own write (update.rs) never interleave their
/// stages (the device would take one command's block for the other's data).
/// Held across the transport's stages only, never while printing; the owner
/// lets proc.rs free it from a program that ended holding it (as XFER).
static MSC: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static MSC_OWNER: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(usize::MAX);

fn msc_lock() {
    while MSC.compare_exchange(false, true, core::sync::atomic::Ordering::Acquire, core::sync::atomic::Ordering::Relaxed).is_err() {
        crate::sched::pause();
    }
    MSC_OWNER.store(crate::sched::current(), core::sync::atomic::Ordering::Release);
}
fn msc_unlock() {
    MSC_OWNER.store(usize::MAX, core::sync::atomic::Ordering::Release);
    MSC.store(false, core::sync::atomic::Ordering::Release);
}

/// One command through the bulk-only transport, the stick held for it.
fn msc_cmd(slot: usize, cdb: &[u8], data: &mut [u8], data_in: bool) -> Result<usize, &'static str> {
    msc_lock();
    let r = msc_cmd_locked(slot, cdb, data, data_in);
    msc_unlock();
    r
}

/// One command through the bulk-only transport (USB MSC BOT 1.0 §5): CBW
/// out, data (if any), CSW in. Ok(bytes of data moved) when the CSW says
/// passed; Err otherwise (a stall on a data endpoint is cleared first). A
/// write the device took less of than was sent (the CSW's residue) fails.
fn msc_cmd_locked(slot: usize, cdb: &[u8], data: &mut [u8], data_in: bool) -> Result<usize, &'static str> {
    let dev = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[slot])) };
    let tag = dev.tag;
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(DEVS[slot].tag), tag.wrapping_add(1)) };
    let mut cbw = [0u8; 31];
    cbw[0..4].copy_from_slice(b"USBC");
    cbw[4..8].copy_from_slice(&tag.to_le_bytes());
    cbw[8..12].copy_from_slice(&(data.len() as u32).to_le_bytes());
    cbw[12] = if data_in { 0x80 } else { 0 };
    cbw[13] = 0;
    cbw[14] = cdb.len() as u8;
    cbw[15..15 + cdb.len()].copy_from_slice(cdb);
    bulk(&dev, dev.ed_out as usize, &mut cbw, true)?;
    let mut moved = 0usize;
    if !data.is_empty() {
        match bulk(&dev, if data_in { dev.ed_in as usize } else { dev.ed_out as usize }, data, !data_in) {
            Ok(n) => moved = n,
            Err("stall") => {
                if data_in {
                    clear_halt(&dev, 0x80 | dev.bulk_in, dev.ed_in as usize);
                } else {
                    clear_halt(&dev, dev.bulk_out, dev.ed_out as usize);
                }
            }
            Err(e) => return Err(e),
        }
    }
    let mut csw = [0u8; 13];
    let mut got = bulk(&dev, dev.ed_in as usize, &mut csw, false);
    if let Err("stall") = got {
        clear_halt(&dev, 0x80 | dev.bulk_in, dev.ed_in as usize);
        got = bulk(&dev, dev.ed_in as usize, &mut csw, false);
    }
    let n = got?;
    if n < 13 || &csw[0..4] != b"USBS" || u32::from_le_bytes([csw[4], csw[5], csw[6], csw[7]]) != tag {
        return Err("bad CSW");
    }
    match csw[12] {
        0 if !data_in && !data.is_empty() && u32::from_le_bytes([csw[8], csw[9], csw[10], csw[11]]) != 0 => Err("short write"),
        0 => Ok(moved),
        1 => Err("command failed"),
        _ => Err("phase error"),
    }
}

/// Bulk-only mass storage reset (class request 0xFF) and both endpoints' halts cleared.
fn msc_reset(slot: usize) {
    msc_lock();
    let dev = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[slot])) };
    let _ = control(&dev, &setup(0x21, 0xFF, 0, dev.iface as u16, 0), &mut [], true);
    clear_halt(&dev, 0x80 | dev.bulk_in, dev.ed_in as usize);
    clear_halt(&dev, dev.bulk_out, dev.ed_out as usize);
    msc_unlock();
}

/// INQUIRY, TEST UNIT READY (with REQUEST SENSE while it settles), READ
/// CAPACITY(10): the medium's size and block size, logged.
fn msc_init(slot: usize) -> bool {
    let mut inq = [0u8; 36];
    if msc_cmd(slot, &[0x12, 0, 0, 0, 36, 0], &mut inq, true).is_ok() {
        puts(" ");
        let mut end = 32;
        while end > 8 && (inq[end - 1] == b' ' || inq[end - 1] == 0) {
            end -= 1;
        }
        for b in inq[8..end].iter() {
            if *b >= 0x20 && *b < 0x7F {
                crate::put_bytes(&[*b]);
            }
        }
    }
    let mut ready = false;
    for _ in 0..20 {
        if msc_cmd(slot, &[0; 6], &mut [], false).is_ok() {
            ready = true;
            break;
        }
        let mut sense = [0u8; 18];
        let _ = msc_cmd(slot, &[0x03, 0, 0, 0, 18, 0], &mut sense, true);
        time::delay_ms(100);
    }
    if !ready {
        puts(": not ready\n");
        return false;
    }
    let mut cap = [0u8; 8];
    match msc_cmd(slot, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], &mut cap, true) {
        Ok(8) => {}
        _ => {
            puts(": no capacity\n");
            return false;
        }
    }
    let last = u32::from_be_bytes([cap[0], cap[1], cap[2], cap[3]]) as u64;
    let bs = u32::from_be_bytes([cap[4], cap[5], cap[6], cap[7]]);
    if bs != 512 && bs != 1024 && bs != 2048 && bs != 4096 {
        puts(": odd block size\n");
        return false;
    }
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(DEVS[slot].blocks), last + 1);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(DEVS[slot].block_size), bs);
    }
    puts(": ");
    put_dec(((last + 1) * bs as u64 / (1024 * 1024)) as u32);
    puts(" MiB in ");
    put_dec(bs);
    puts("-byte blocks\n");
    true
}

/// `n` blocks from `lba` of storage device `slot` into `buf` (media.rs).
pub fn msc_read(slot: usize, lba: u64, n: usize, buf: &mut [u8]) -> bool {
    if slot >= MAX_DEVS {
        return false;
    }
    let dev = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[slot])) };
    if !dev.live || dev.kind != KIND_STORAGE || dev.dead {
        return false;
    }
    let bs = dev.block_size as usize;
    if n == 0 || buf.len() < n * bs || lba + n as u64 > dev.blocks {
        return false;
    }
    let per = (BULK_BYTES / bs).max(1);
    let mut done = 0usize;
    while done < n {
        let take = (n - done).min(per);
        let l = lba + done as u64;
        let cdb = [0x28, 0, (l >> 24) as u8, (l >> 16) as u8, (l >> 8) as u8, l as u8, 0, (take >> 8) as u8, take as u8, 0];
        let mut ok = false;
        for attempt in 0..3 {
            match msc_cmd(slot, &cdb, &mut buf[done * bs..(done + take) * bs], true) {
                Ok(m) if m == take * bs => {
                    ok = true;
                    break;
                }
                _ => {
                    if attempt == 2 {
                        break;
                    }
                    msc_reset(slot);
                    let mut sense = [0u8; 18];
                    let _ = msc_cmd(slot, &[0x03, 0, 0, 0, 18, 0], &mut sense, true);
                }
            }
        }
        if !ok {
            return false;
        }
        done += take;
    }
    true
}

/// A storage device's (blocks, block size), while it is attached.
pub fn msc_geometry(slot: usize) -> Option<(u64, u32)> {
    if slot >= MAX_DEVS {
        return None;
    }
    let dev = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[slot])) };
    if !dev.live || dev.kind != KIND_STORAGE || dev.dead {
        return None;
    }
    Some((dev.blocks, dev.block_size))
}

/// `n` blocks from `buf` to `lba` of storage device `slot` (update.rs: the
/// card's old program store and backups onto the stick labeled HOM3).
/// WRITE(10) a bulk buffer at a time, each retried after a reset like a
/// read; a piece the device took less of than was sent fails. `buf` is
/// taken mutably only because the transport's is; it is not changed.
pub fn msc_write(slot: usize, lba: u64, n: usize, buf: &mut [u8]) -> bool {
    if slot >= MAX_DEVS {
        return false;
    }
    let dev = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[slot])) };
    if !dev.live || dev.kind != KIND_STORAGE || dev.dead {
        return false;
    }
    let bs = dev.block_size as usize;
    if n == 0 || buf.len() < n * bs || lba + n as u64 > dev.blocks || lba + n as u64 > 0xFFFF_FFFF {
        return false;
    }
    let per = (BULK_BYTES / bs).max(1);
    let mut done = 0usize;
    while done < n {
        let take = (n - done).min(per);
        let l = lba + done as u64;
        let cdb = [0x2A, 0, (l >> 24) as u8, (l >> 16) as u8, (l >> 8) as u8, l as u8, 0, (take >> 8) as u8, take as u8, 0];
        let mut ok = false;
        for attempt in 0..3 {
            match msc_cmd(slot, &cdb, &mut buf[done * bs..(done + take) * bs], false) {
                Ok(m) if m == take * bs => {
                    ok = true;
                    break;
                }
                _ => {
                    if attempt == 2 {
                        break;
                    }
                    msc_reset(slot);
                    let mut sense = [0u8; 18];
                    let _ = msc_cmd(slot, &[0x03, 0, 0, 0, 18, 0], &mut sense, true);
                }
            }
        }
        if !ok {
            return false;
        }
        done += take;
    }
    true
}

/// Each stick's write cache, as its caching page says (msc_write_protected
/// reads it): SYNCHRONIZE CACHE goes only to a stick that has one.
#[allow(clippy::declare_interior_mutable_const)]
const NO_WCE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static WCE: [core::sync::atomic::AtomicBool; MAX_DEVS] = [NO_WCE; MAX_DEVS];

/// Is the stick's medium write-protected? MODE SENSE(6), every page, as
/// Linux's usb-storage asks it (192 bytes): the header's device-specific
/// byte, bit 7. The caching page (8) among the pages says whether the
/// stick keeps writes in a cache of its own (WCE, byte 2 bit 2). None when
/// the device does not answer (a write then says).
pub fn msc_write_protected(slot: usize) -> Option<bool> {
    msc_geometry(slot)?;
    WCE[slot].store(false, core::sync::atomic::Ordering::Relaxed);
    let mut h = [0u8; 192];
    match msc_cmd(slot, &[0x1A, 0, 0x3F, 0, 192, 0], &mut h, true) {
        Ok(m) if m >= 4 => {
            // the pages after the header and the block descriptors
            let end = m.min(h[0] as usize + 1).min(h.len());
            let mut at = 4 + h[3] as usize;
            while at + 2 <= end {
                let (code, len) = (h[at] & 0x3F, h[at + 1] as usize);
                if code == 0x08 && at + 2 < end && len >= 1 {
                    WCE[slot].store(h[at + 2] & 0x04 != 0, core::sync::atomic::Ordering::Relaxed);
                }
                at += 2 + len;
            }
            Some(h[2] & 0x80 != 0)
        }
        _ => {
            let mut sense = [0u8; 18];
            let _ = msc_cmd(slot, &[0x03, 0, 0, 0, 18, 0], &mut sense, true);
            None
        }
    }
}

/// What the stick holds in its own write cache onto its flash:
/// SYNCHRONIZE CACHE(10), sent only to a stick whose caching page said it
/// has one (as Linux's sd does; a stick without one has nothing to flush,
/// and a few take the command badly). True when there was nothing to do or
/// it was done.
pub fn msc_sync(slot: usize) -> bool {
    if msc_geometry(slot).is_none() {
        return false;
    }
    if !WCE[slot].load(core::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    if msc_cmd(slot, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], &mut [], false).is_ok() {
        return true;
    }
    let mut sense = [0u8; 18];
    let _ = msc_cmd(slot, &[0x03, 0, 0, 0, 18, 0], &mut sense, true);
    false
}

// ---------------------------------------------------------------- root hub
/// USB 2.0 7.1.7.3 (TATTDB): a new connection must hold for 100 ms before
/// the port is reset; a device caught mid-insertion answers with garbage
/// (a stick plugged in at run time enumerated as vendor class 255/240 on
/// its first try). `sample` reports the connection: Some(true) there and
/// unchanged, Some(false) gone, None there after a change (a bounce: the
/// 100 ms start over). Sampled every 25 ms like Linux's hub_port_debounce;
/// false when it goes away or never settles within 1.5 s.
fn debounced(sample: &mut dyn FnMut() -> Option<bool>) -> bool {
    let t0 = time::uptime_ms_raw();
    let mut since = t0;
    loop {
        time::delay_ms(25);
        let now = time::uptime_ms_raw();
        match sample() {
            Some(false) => return false,
            None => since = now,
            Some(true) => {
                if now.saturating_sub(since) >= 100 {
                    return true;
                }
            }
        }
        if now.saturating_sub(t0) > 1500 {
            return false;
        }
    }
}

/// A black port on its EHCI: a high-speed storage device stays (USB 2, 480
/// Mbit/s); a low-speed device (K on the lines), a full-speed one (the port
/// stays disabled after reset), a high-speed one that is not storage, or one
/// that fails here goes to the OHCI companion, where root_port_check takes
/// it as before. Same port tag as the companion's: one physical port.
fn ehci_port_check(i: usize, p: usize) {
    let tag = root_port_tag(i, p);
    let st = ehci::portsc(i, p);
    if st & ehci::CSC != 0 {
        ehci::clear_csc(i, p);
        forget_below(BUS_EHCI, 0, tag);
    }
    if st & ehci::CCS == 0 || st & ehci::PO != 0 || device_below(BUS_EHCI, 0, tag).is_some() {
        return;
    }
    if !debounced(&mut || {
        let s = ehci::portsc(i, p);
        if s & ehci::CSC != 0 {
            ehci::clear_csc(i, p);
            if s & ehci::CCS != 0 {
                return None;
            }
        }
        Some(s & ehci::CCS != 0)
    }) {
        return;
    }
    if ehci::line_status(i, p) == 1 {
        ehci::release(i, p);
        return;
    }
    match ehci::port_reset(i, p) {
        Some(true) => {}
        Some(false) => {
            ehci::release(i, p);
            return;
        }
        None => return,
    }
    time::delay_ms(10);
    if enumerate(BUS_EHCI, i as u8, 3, 0, tag, None).is_none() {
        ehci::release(i, p);
    }
}

fn root_port_check(hc_i: usize, port: usize) {
    let hc = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HCS[hc_i])) };
    let reg = hc.base + HC_RH_PORT + port * 4;
    let st = rd(reg);
    if st & PORT_CSC != 0 {
        wr(reg, PORT_CSC);
        forget_below(0, 0, root_port_tag(hc_i, port));
    }
    let connected = st & PORT_CCS != 0;
    if !connected || device_below(0, 0, root_port_tag(hc_i, port)).is_some() {
        return;
    }
    // the connection holds still for 100 ms before the reset
    if !debounced(&mut || {
        let s = rd(reg);
        if s & PORT_CSC != 0 {
            wr(reg, PORT_CSC);
            if s & PORT_CCS != 0 {
                return None;
            }
        }
        Some(s & PORT_CCS != 0)
    }) {
        return;
    }
    // reset: the controller holds it 50 ms and flags completion
    wr(reg, PORT_PRS);
    let t0 = time::uptime_ms_raw();
    while rd(reg) & PORT_PRSC == 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 200 {
            return;
        }
    }
    wr(reg, PORT_PRSC);
    let st = rd(reg);
    if st & PORT_PES == 0 {
        return;
    }
    time::delay_ms(10);
    enumerate(0, hc_i as u8, if st & PORT_LSDA != 0 { 2 } else { 1 }, 0, root_port_tag(hc_i, port), None);
}

/// An xHCI root port: a connect change drops what was there; a new
/// connection is reset and enumerated at the speed the port reports.
fn xhci_port_check(p: u8) {
    let tag = 100 + p;
    if xhci::port_changed(p) {
        forget_below(BUS_XHCI, 0, tag);
    }
    let (connected, speed) = xhci::port_state(p);
    if !connected || device_below(BUS_XHCI, 0, tag).is_some() {
        return;
    }
    if speed == 4 {
        return; // a SuperSpeed port: not until the USBDP PHY is written
    }
    // the connection holds still for 100 ms before the reset
    if !debounced(&mut || {
        let changed = xhci::port_changed(p);
        let (c, _) = xhci::port_state(p);
        if changed && c { None } else { Some(c) }
    }) {
        return;
    }
    let speed = match xhci::port_reset(p) {
        Some(sp) if (1..=3).contains(&sp) => sp,
        _ => return,
    };
    enumerate(BUS_XHCI, 0, speed, 0, tag, None);
}

/// Root ports are numbered across the controllers: 1 and 2 on the board.
fn root_port_tag(hc_i: usize, port: usize) -> u8 {
    let hcs = unsafe { &*core::ptr::addr_of!(HCS) };
    let before: u32 = hcs[..hc_i.min(2)].iter().map(|h| h.ports).sum();
    (before as usize + port + 1) as u8
}

// ---------------------------------------------------------------- HID
pub(crate) const MOD_CODES: [u16; 8] = [29, 42, 56, 125, 97, 54, 100, 126];

/// Every Linux key code a keyboard can send (usage_to_key over all usages,
/// and the modifiers): what /dev/input/event0 advertises for EV_KEY.
pub fn for_each_key_code(f: &mut dyn FnMut(u16)) {
    for u in 0..=255u8 {
        let c = usage_to_key(u);
        if c != 0 {
            f(c);
        }
    }
    for c in MOD_CODES.iter() {
        f(*c);
    }
}

/// HID keyboard usage -> Linux key code (hid-input's table, the boot-protocol part).
pub fn usage_to_key(u: u8) -> u16 {
    match u {
        0x04..=0x1D => [30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44][(u - 4) as usize],
        0x1E..=0x27 => [2, 3, 4, 5, 6, 7, 8, 9, 10, 11][(u - 0x1E) as usize],
        0x28 => 28,
        0x29 => 1,
        0x2A => 14,
        0x2B => 15,
        0x2C => 57,
        0x2D => 12,
        0x2E => 13,
        0x2F => 26,
        0x30 => 27,
        0x31 | 0x32 => 43,
        0x33 => 39,
        0x34 => 40,
        0x35 => 41,
        0x36 => 51,
        0x37 => 52,
        0x38 => 53,
        0x39 => 58,
        0x3A..=0x45 => [59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88][(u - 0x3A) as usize],
        0x46 => 99,
        0x47 => 70,
        0x48 => 119,
        0x49 => 110,
        0x4A => 102,
        0x4B => 104,
        0x4C => 111,
        0x4D => 107,
        0x4E => 109,
        0x4F => 106,
        0x50 => 105,
        0x51 => 108,
        0x52 => 103,
        0x53 => 69,
        0x54 => 98,
        0x55 => 55,
        0x56 => 74,
        0x57 => 78,
        0x58 => 96,
        0x59..=0x61 => [79, 80, 81, 75, 76, 77, 71, 72, 73][(u - 0x59) as usize],
        0x62 => 82,
        0x63 => 83,
        _ => 0,
    }
}

/// What a key types at the console (US layout): the byte, or an escape
/// sequence for the editing keys; none for keys that type nothing.
pub fn usage_to_console(u: u8, shift: bool, caps: bool) -> ([u8; 4], usize) {
    let one = |b: u8| -> ([u8; 4], usize) { ([b, 0, 0, 0], 1) };
    match u {
        0x04..=0x1D => {
            let c = b'a' + (u - 4);
            one(if shift != caps { c - 32 } else { c })
        }
        0x1E..=0x27 => {
            let plain = b"1234567890";
            let shifted = b"!@#$%^&*()";
            one(if shift { shifted[(u - 0x1E) as usize] } else { plain[(u - 0x1E) as usize] })
        }
        0x28 => one(b'\r'),
        0x29 => one(0x1B),
        0x2A => one(0x7F),
        0x2B => one(b'\t'),
        0x2C => one(b' '),
        0x2D..=0x38 => {
            let plain = b"-=[]\\\\;'`,./";
            let shifted = b"_+{}||:\"~<>?";
            one(if shift { shifted[(u - 0x2D) as usize] } else { plain[(u - 0x2D) as usize] })
        }
        0x4F => ([0x1B, b'[', b'C', 0], 3),
        0x50 => ([0x1B, b'[', b'D', 0], 3),
        0x51 => ([0x1B, b'[', b'B', 0], 3),
        0x52 => ([0x1B, b'[', b'A', 0], 3),
        0x4C => ([0x1B, b'[', b'3', b'~'], 4),
        0x4A => ([0x1B, b'[', b'H', 0], 3),
        0x4D => ([0x1B, b'[', b'F', 0], 3),
        _ => ([0; 4], 0),
    }
}

/// Keys for HOM3OS's own screens (TERM, PIN) while they are up; main drains
/// them. Elsewhere keys go to the console and to the program on the screen.
static mut UI_KEYS: [u8; 64] = [0; 64];
static mut UI_KEYS_N: usize = 0;

pub fn take_ui_key() -> Option<u8> {
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(UI_KEYS_N)) };
    if n == 0 {
        return None;
    }
    let b = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(UI_KEYS[0])) };
    for k in 1..n {
        let v = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(UI_KEYS[k])) };
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_KEYS[k - 1]), v) };
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_KEYS_N), n - 1) };
    Some(b)
}

fn push_ui_key(b: u8) {
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(UI_KEYS_N)) };
    if n < 64 {
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_KEYS[n]), b);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_KEYS_N), n + 1);
        }
    }
}

/// A USB keyboard is plugged in (the touch keyboard steps aside).
pub fn keyboard_present() -> bool {
    if crate::board::VM {
        return true; // the one in front of the computer
    }
    let devs = unsafe { &*core::ptr::addr_of!(DEVS) };
    devs.iter().any(|d| d.live && !d.dead && d.kind == KIND_KEYBOARD)
}

/// What is plugged in, as a small text for programs (/dev/hom3/usb):
/// one line per kind present.
pub fn presence_text(out: &mut [u8; 160]) -> usize {
    let devs = unsafe { &*core::ptr::addr_of!(DEVS) };
    let mut n = 0usize;
    let mut put = |s: &[u8]| {
        for b in s {
            if n < 160 {
                out[n] = *b;
                n += 1;
            }
        }
    };
    if crate::board::VM || devs.iter().any(|d| d.live && d.kind == KIND_KEYBOARD) {
        put(b"keyboard\n");
    }
    if crate::board::VM || devs.iter().any(|d| d.live && d.kind == KIND_MOUSE) {
        put(b"mouse\n");
    }
    if let Some(d) = devs.iter().find(|d| d.live && d.kind == KIND_SERIAL) {
        let line: &[u8] = if d.serial == SERIAL_CDC { b"radio /dev/hom3/radio cdc-acm" } else { b"radio /dev/hom3/radio cp210x" };
        put(line);
        let lost = crate::serial::dropped();
        if lost > 0 {
            // bytes lost to a full receive buffer (nothing was reading the port)
            let mut digits = [0u8; 10];
            let mut v = lost;
            let mut k = 10;
            while v > 0 || k == 10 {
                k -= 1;
                digits[k] = b'0' + (v % 10) as u8;
                v /= 10;
            }
            put(b" lost=");
            put(&digits[k..]);
        }
        put(b"\n");
    }
    for i in 0..crate::media::MAX_MEDIA {
        if crate::media::volume(i).is_some() {
            put(b"storage /media/usb");
            put(&[b'1' + i as u8, b'\n']);
        }
    }
    n
}

fn key_event(usage: u8, down: bool, shift: bool) {
    let code = usage_to_key(usage);
    if code != 0 {
        screen::key_report(code, down);
    }
    if !down {
        return;
    }
    if usage == 0x39 {
        let c = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(CAPS)) };
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(CAPS), !c) };
        return;
    }
    let caps = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(CAPS)) };
    let (bytes, n) = usage_to_console(usage, shift, caps);
    for b in bytes[..n].iter() {
        // HOM3OS's own screens take the keys; with a program's page up they
        // are the program's alone (as key events, below), never the console's
        if !screen::program_input() {
            push_ui_key(*b);
        }
    }
}

/// A key by Linux's number for it, down or up: a virtual machine's keyboard
/// (virtio.rs). A key held down comes again and again there; once is enough.
pub fn key(code: u16, down: bool) {
    static mut HELD: [u32; 8] = [0; 8];
    let held = |c: u16| unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HELD[(c / 32) as usize & 7])) } >> (c % 32) & 1 != 0;
    if held(code) == down {
        return;
    }
    unsafe {
        let p = core::ptr::addr_of_mut!(HELD[(code / 32) as usize & 7]);
        core::ptr::write_volatile(p, core::ptr::read_volatile(p) ^ 1 << (code % 32));
    }
    let shift = held(42) || held(54);
    match (0x04..=0x63u8).find(|&u| usage_to_key(u) == code) {
        Some(u) => key_event(u, down, shift),
        None => screen::key_report(code, down), // a modifier, or a key that types nothing
    }
}

/// An 8-byte boot keyboard report against the previous one: releases, then
/// presses, modifiers first.
fn keyboard_report(dev: &mut Dev, rep: &[u8; 8]) {
    if rep[2] == 1 {
        return; // rollover error: the keyboard cannot say which keys
    }
    let prev = dev.prev;
    let shift = rep[0] & 0x22 != 0;
    for bit in 0..8 {
        let was = prev[0] >> bit & 1;
        let now = rep[0] >> bit & 1;
        if was != now {
            screen::key_report(MOD_CODES[bit], now == 1);
        }
    }
    for k in prev[2..8].iter() {
        if *k != 0 && !rep[2..8].contains(k) {
            key_event(*k, false, shift);
        }
    }
    for k in rep[2..8].iter() {
        if *k != 0 && !prev[2..8].contains(k) {
            key_event(*k, true, shift);
        }
    }
    dev.prev = *rep;
}

/// The mouse's counts in canvas units (the 800 x 1280 the pointer is kept
/// in), paced for the screen being looked at: on the panel one count is one
/// pixel; on a monitor one count is one of the monitor's pixels. A program's
/// page on its main screen, the monitor, maps the canvas onto the whole
/// monitor (x by w / 800, y by h / 1280), so a count there is 800 / w across
/// and 1280 / h down; HOM3OS's view on a monitor with no panel beside it is
/// the mirror, the canvas scaled into (mw x mh), so a count is 800 / mw.
fn pace(dx: i32, dy: i32) -> (i32, i32) {
    let (num_x, den_x, num_y, den_y) = match crate::hdmiout::geometry() {
        Some(((w, h), _)) if crate::hdmiout::main_showing() && w > 0 && h > 0 => (800, w as i32, 1280, h as i32),
        Some((_, (_, _, mw, mh))) if crate::board::panel().is_none() && mw > 0 && mh > 0 => (800, mw as i32, 1280, mh as i32),
        _ => return (dx, dy),
    };
    unsafe {
        let ax = core::ptr::read_volatile(core::ptr::addr_of!(PACE_X)) + dx * num_x;
        let ay = core::ptr::read_volatile(core::ptr::addr_of!(PACE_Y)) + dy * num_y;
        let (sx, sy) = (ax / den_x, ay / den_y);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(PACE_X), ax - sx * den_x);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(PACE_Y), ay - sy * den_y);
        (sx, sy)
    }
}

/// A mouse report, laid out as the device said (boot: buttons, dx, dy as
/// bytes). The pointer is a touch contact while the left button is held, on
/// the program's screen or on HOM3OS's own. On the program's screen the
/// system band is HOM3OS's for the mouse as for a finger (docs/OS-ABI.md): a
/// press that starts in it never reaches the program; released there, or
/// dragged BAND_SWIPE px down, it brings HOM3OS's screens. That is the way to
/// HOM3OS on a board with no touch screen (the Forlinx OK3588-C). The
/// program's screen is the panel, or the monitor when that is its main
/// screen (hdmiout.rs): there the band is the monitor's top, and HOM3OS's
/// screens come onto the monitor.
fn mouse_report(d: &Dev, rep: &[u8]) {
    if rep.len() < 3 {
        return;
    }
    let btn_bits = if d.btn.1 != 0 { bits_at(rep, d.btn.0, d.btn.1) } else { rep[0] as u32 };
    let (dx, dy) = pace(signed(bits_at(rep, d.x.0, d.x.1), d.x.1), signed(bits_at(rep, d.y.0, d.y.1), d.y.1));
    let wheel = if d.wheel.1 != 0 { signed(bits_at(rep, d.wheel.0, d.wheel.1), d.wheel.1) } else { 0 };
    let (x, y) = unsafe { (core::ptr::read_volatile(core::ptr::addr_of!(MX)), core::ptr::read_volatile(core::ptr::addr_of!(MY))) };
    pointer_at((x + dx).clamp(0, 799), (y + dy).clamp(0, 1279), btn_bits, wheel);
}

/// The pointer at a place of the canvas, its buttons and the wheel's steps:
/// what a mouse report comes to, and what a virtual machine's mouse says in so
/// many words (virtio.rs).
pub fn pointer_at(x: i32, y: i32, btn_bits: u32, wheel: i32) {
    unsafe {
        let moved = x != core::ptr::read_volatile(core::ptr::addr_of!(MX)) || y != core::ptr::read_volatile(core::ptr::addr_of!(MY));
        core::ptr::write_volatile(core::ptr::addr_of_mut!(MX), x);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(MY), y);
        if crate::hdmiout::main_showing() {
            screen::cursor_hide(); // the program draws its own pointer on its main screen
        } else {
            screen::cursor_move(x, y); // the arrow follows, on the panel and the monitor's mirror
        }
        let btn = btn_bits & 1 != 0;
        let pressed = btn && !core::ptr::read_volatile(core::ptr::addr_of!(MBTN));
        if moved || btn != core::ptr::read_volatile(core::ptr::addr_of!(MBTN)) {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(MOVED), true); // input: the idle time starts again
        }
        core::ptr::write_volatile(core::ptr::addr_of_mut!(MBTN), btn);
        // the system band on the program's screen, or on the guest's (the band
        // is HOM3OS's there too, for the mouse as for a finger: on a board with
        // no touch screen it is the way back from HOM3 Linux's window), decided
        // before anything is reported
        let guest = screen::vm_shown();
        let mut band = core::ptr::read_volatile(core::ptr::addr_of!(BAND_Y));
        let held_below = core::ptr::read_volatile(core::ptr::addr_of!(SCREEN_DOWN)) || (guest && core::ptr::read_volatile(core::ptr::addr_of!(GUEST_DOWN)));
        if !screen::program_input() && !guest {
            if band >= 0 && btn {
                // the program went while HOM3OS held this press: no tap where it now lands
                core::ptr::write_volatile(core::ptr::addr_of_mut!(MOUSE_SWALLOW), true);
            }
            band = -1; // no program's page in front: nothing to hold the press from
        } else if band < 0 {
            if btn && !held_below && (y as usize) < screen::BAND_H {
                band = y; // a press that starts in the band: HOM3OS's
            }
        } else if !btn || y >= band + screen::BAND_SWIPE as i32 {
            // released in the band (a tap on it) or dragged down: HOM3OS's screens
            if btn {
                core::ptr::write_volatile(core::ptr::addr_of_mut!(MOUSE_SWALLOW), true);
            }
            band = -1;
            if guest {
                screen::hide_vm(); // HOM3 Linux keeps running behind HOM3OS's screens
                puts("screen: HOM3OS's screens; HOM3 Linux keeps running (BOOT > its window, or `vm screen`, to go back)\n");
            } else if crate::hdmiout::main_showing() {
                crate::hdmiout::go_away(); // onto the monitor, the program's main screen
                screen::suspend(); // and the panel, if the program holds it too
                // (said for the mouse that did it: no panel to swipe on where the monitor is the screen)
                puts(if crate::board::panel().is_some() {
                    "screen: HOM3OS shows on the monitor; the app keeps running (swipe down from the top band, or tap HOM3, to go back)\n"
                } else {
                    "screen: HOM3OS shows on the monitor; the app keeps running (click the top band, or HOM3, to go back)\n"
                });
            } else {
                screen::suspend();
                puts("screen: HOM3OS shows; the app keeps running (swipe down from the top band, or tap HOM3, to go back)\n");
            }
        }
        core::ptr::write_volatile(core::ptr::addr_of_mut!(BAND_Y), band);
        // a press HOM3OS holds, and every press while HOM3OS's screens are up
        // over the program, is no button of the program's
        let held_back = band >= 0 || core::ptr::read_volatile(core::ptr::addr_of!(MOUSE_SWALLOW)) || screen::suspended() || crate::hdmiout::away();
        let prog_bits = if held_back { btn_bits & !1 } else { btn_bits };
        // /dev/input/event1 (pointer.rs): the position, three buttons, the wheel
        if screen::vm_shown() {
            // the guest's screen is up: its mouse, but for a press HOM3OS holds (the band's)
            let guest_bits = if band >= 0 || core::ptr::read_volatile(core::ptr::addr_of!(MOUSE_SWALLOW)) { btn_bits & !1 } else { btn_bits };
            core::ptr::write_volatile(core::ptr::addr_of_mut!(GUEST_DOWN), guest_bits & 1 != 0);
            crate::vinput::mouse(x, y, (guest_bits & 7) as u8, wheel);
        } else {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(GUEST_DOWN), false);
            crate::pointer::report(x, y, (prog_bits & 7) as u8, wheel);
        }
        // the left button is also a tap on the program's page (event0), with
        // or without event1 open: the contract the engine reads clicks by
        if screen::program_input() {
            let was = core::ptr::read_volatile(core::ptr::addr_of!(SCREEN_DOWN));
            if btn && !held_back {
                screen::touch_report(&[Point { x: x as u32, y: y as u32, id: 0 }]);
                core::ptr::write_volatile(core::ptr::addr_of_mut!(SCREEN_DOWN), true);
            } else if was {
                screen::touch_report(&[]);
                core::ptr::write_volatile(core::ptr::addr_of_mut!(SCREEN_DOWN), false);
            }
        } else {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(SCREEN_DOWN), false);
        }
        if screen::program_input() || screen::vm_shown() || core::ptr::read_volatile(core::ptr::addr_of!(MOUSE_SWALLOW)) {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_PRESS), false); // not HOM3OS's screens'
        } else if pressed {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_PRESS), true);
        }
        if !btn {
            // a swallowed press ends with its release, whichever screen is up
            core::ptr::write_volatile(core::ptr::addr_of_mut!(MOUSE_SWALLOW), false);
        }
    }
}

/// For HOM3OS's own screens: the mouse as a finger (Down while the button is
/// held, one Up when released), or None when there is nothing to say. A click
/// that was over before this looked is told all the same, its Down now and its
/// Up at the next look. The rest of a press HOM3OS took on the program's
/// screen says nothing.
pub fn pointer_event() -> Option<Ev> {
    unsafe {
        let btn = core::ptr::read_volatile(core::ptr::addr_of!(MBTN));
        if core::ptr::read_volatile(core::ptr::addr_of!(MOUSE_SWALLOW)) {
            if !btn {
                core::ptr::write_volatile(core::ptr::addr_of_mut!(MOUSE_SWALLOW), false);
            }
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_DOWN), false);
            return None;
        }
        let was = core::ptr::read_volatile(core::ptr::addr_of!(UI_DOWN));
        let press = core::ptr::read_volatile(core::ptr::addr_of!(UI_PRESS));
        if was && press {
            // let go and pressed again since the last look: one after the other
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_DOWN), false);
            Some(Ev::Up)
        } else if btn || press {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_PRESS), false);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_DOWN), true);
            Some(Ev::Down(Point { x: core::ptr::read_volatile(core::ptr::addr_of!(MX)) as u32, y: core::ptr::read_volatile(core::ptr::addr_of!(MY)) as u32, id: 0 }))
        } else if was {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_DOWN), false);
            Some(Ev::Up)
        } else {
            None
        }
    }
}

/// The press under way (if the left button is held) is HOM3OS's to its
/// release: the click on HOM3 that brings a program back does not land on it.
pub fn swallow_press() {
    unsafe {
        if core::ptr::read_volatile(core::ptr::addr_of!(MBTN)) {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(MOUSE_SWALLOW), true);
        }
        core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_DOWN), false); // (a quick click is over already)
        core::ptr::write_volatile(core::ptr::addr_of_mut!(UI_PRESS), false);
    }
}

/// Did the mouse move or its button change since the last call (the main
/// loop's idle time and the screensaver's wake).
pub fn pointer_moved() -> bool {
    unsafe {
        let m = core::ptr::read_volatile(core::ptr::addr_of!(MOVED));
        core::ptr::write_volatile(core::ptr::addr_of_mut!(MOVED), false);
        m
    }
}

// ---------------------------------------------------------------- service
/// From the main loop: reports from the keyboards and mice, and every half
/// second the ports, for plugs and unplugs.
pub fn poll() {
    if !available() {
        return;
    }
    let devs = unsafe { &mut *core::ptr::addr_of_mut!(DEVS) };
    for s in 0..MAX_DEVS {
        let d = devs[s];
        if !d.live || d.dead || d.bus == BUS_XHCI || d.bus == BUS_EHCI || (d.kind != KIND_KEYBOARD && d.kind != KIND_MOUSE && d.kind != KIND_SERIAL) {
            continue;
        }
        let ed = ed_at(d.ed as usize);
        let head = r32(ed + 8);
        let (ta, tb) = (d.td_a as usize, d.td_b as usize);
        if head & !0xF != td_at(tb) as u32 {
            continue; // the active TD is still waiting for a report
        }
        let cc = td_cc(ta);
        if head & 1 != 0 || cc != 0 {
            if cc != 0xF {
                puts("    usb: address ");
                put_dec(d.addr as u32);
                puts(": stopped answering (");
                puts(cc_name(cc));
                puts("; unplugged?)\n");
                devs[s].dead = true;
            }
            continue;
        }
        let buf = buf_at(d.buf as usize);
        let mps = d.ep_mps.min(64) as usize;
        let cbp = r32(td_at(ta) + 4) as usize;
        let n = if cbp == 0 { mps } else { cbp.saturating_sub(buf).min(mps) };
        let mut rep = [0u8; 64];
        for i in 0..n {
            rep[i] = r8(buf + i);
        }
        // the tail becomes the active TD, the old active one the new tail
        td_write(tb, td_word0(2, 0, true), buf as u32, td_at(ta) as u32, (buf + mps - 1) as u32);
        td_write(ta, 0, 0, 0, 0);
        barrier();
        w32(ed + 4, td_at(ta) as u32);
        barrier();
        devs[s].td_a = tb as u8;
        devs[s].td_b = ta as u8;
        if d.kind == KIND_SERIAL {
            crate::serial::rx_push(&rep[..n]);
        } else {
            handle_report(s, &rep, n);
        }
    }
    // xHCI interrupt endpoints: their events, then the TRB re-armed
    if xhci::available() {
        while let Some((slot_id, dci, code, got)) = xhci::take_event() {
            let s = match devs.iter().position(|d| d.live && d.bus == BUS_XHCI && d.slot_id == slot_id && (d.kind == KIND_KEYBOARD || d.kind == KIND_MOUSE || d.kind == KIND_SERIAL) && d.ep * 2 + 1 == dci) {
                Some(s) => s,
                None => continue,
            };
            let ring = devs[s].ed as usize;
            if code == xhci::CC_SUCCESS || code == xhci::CC_SHORT {
                let mut rep = [0u8; 64];
                let n = (got as usize).min(64);
                xhci::interrupt_data(ring, &mut rep[..n]);
                if devs[s].kind == KIND_SERIAL {
                    crate::serial::rx_push(&rep[..n]);
                } else {
                    handle_report(s, &rep, n);
                }
            } else if code == xhci::CC_STALL || code == 4 {
                xhci::recover(slot_id, dci);
            } else {
                puts("    usb: address ");
                put_dec(devs[s].addr as u32);
                puts(": stopped answering (");
                puts(xhci::cc_name(code));
                puts("; unplugged?)\n");
                devs[s].dead = true;
                continue;
            }
            xhci::arm_interrupt(ring);
        }
    }
    let now = time::uptime_ms_raw();
    let next = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NEXT_SCAN_MS)) };
    if now < next {
        return;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NEXT_SCAN_MS), now + 500) };
    let nhc = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NHC)) };
    // the black ports' EHCIs first: what they keep is high speed, what they
    // release their OHCI companions find just below
    for i in 0..ehci::count() {
        for p in 0..ehci::ports(i) {
            ehci_port_check(i, p);
        }
    }
    for i in 0..nhc {
        let hc = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HCS[i])) };
        if hc.up {
            for p in 0..hc.ports as usize {
                root_port_check(i, p);
            }
        }
    }
    if xhci::available() {
        for p in 1..=xhci::ports() {
            xhci_port_check(p);
        }
    }
    for s in 0..MAX_DEVS {
        let d = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEVS[s])) };
        if d.live && d.kind == KIND_HUB {
            for p in 1..=d.hub_ports {
                hub_port_check(s, p);
            }
        }
    }
}

/// A report from the device in slot `s`: the report id stripped when the
/// device uses one, then keyboard or mouse handling.
fn handle_report(s: usize, rep: &[u8; 64], n: usize) {
    let devs = unsafe { &mut *core::ptr::addr_of_mut!(DEVS) };
    let d = devs[s];
    let body: &[u8] = if d.report_id != 0 {
        if n == 0 || rep[0] != d.report_id {
            return;
        }
        &rep[1..n]
    } else {
        &rep[..n]
    };
    if d.kind == KIND_KEYBOARD && body.len() >= 8 {
        let mut r8b = [0u8; 8];
        r8b.copy_from_slice(&body[..8]);
        keyboard_report(&mut devs[s], &r8b);
    } else if d.kind == KIND_MOUSE {
        mouse_report(&d, body);
    }
}

// ---------------------------------------------------------------- bring-up
fn status_ok(d: &Dt, i: usize) -> bool {
    match d.prop(i, b"status") {
        Some((o, l)) if l >= 1 => d.be32(o) >> 24 != b'd' as u32,
        _ => true,
    }
}

/// The PHY behind a host port, up.
fn phy_up(d: &Dt, phy: usize) -> bool {
    let grf = match d.parent(phy).and_then(|p| d.reg_addr(p)) {
        Some(a) => a as usize,
        None => return false,
    };
    // the PHY's resets by its address, the chip's own numbers (rk3588.rs):
    // a tree's numbers mean one thing in Rockchip's encoding and another in
    // mainline's, and HOM3OS starts on both
    let (rst_phy, rst_apb) = soc::usb2phy_resets(grf).unwrap_or((0, 0));
    puts("    usb: PHY grf @");
    put_hex(grf as u64);
    if rst_phy == 0 {
        puts(" (not one of the chip's four USB 2 PHYs: its resets left alone)");
    } else {
        puts(" (resets ");
        put_hex(rst_phy as u64);
        puts(" ");
        put_hex(rst_apb as u64);
        puts(", the chip's own for this PHY)");
    }
    soc::usb2phy_up(grf, false);
    puts(", port powered");
    true
}

/// The 5 V switch named by the port's phy-supply: a fixed regulator with a
/// GPIO; its pins muxed, the GPIO driven to its enable level.
fn vbus_on(d: &Dt, port_node: usize) -> bool {
    match d.u32_of(port_node, b"phy-supply").and_then(|ph| d.by_phandle(ph)) {
        Some(r) => regulator_gpio_on(d, r),
        None => false,
    }
}

/// The 5 V switch by its regulator-name, for a port whose PHY names none in
/// the boot tree (the USB 3.0 port: the vendor tree gives it vcc5v0_host,
/// the USB 2 ports' switch).
pub fn vbus_on_named(d: &Dt, name: &[u8]) -> bool {
    match d.find_str(b"regulator-name", name) {
        Some(r) => regulator_gpio_on(d, r),
        None => false,
    }
}

/// A fixed regulator's enable GPIO driven to its active level.
fn regulator_gpio_on(d: &Dt, reg: usize) -> bool {
    let (o, l) = match d.prop(reg, b"gpio") {
        Some(x) => x,
        None => return false,
    };
    if l < 12 {
        return false;
    }
    let (gph, pin, flags) = (d.be32(o), d.be32(o + 4), d.be32(o + 8));
    let base = match d.by_phandle(gph).and_then(|g| d.reg_addr(g)) {
        Some(b) => b as usize,
        None => return false,
    };
    // only a line of the chip's own five GPIO banks is driven here: a board
    // can put its 5 V switch behind an I2C expander, whose node's address is
    // a bus address, not a register block, and writing there would land in
    // memory. Such a switch is left as the boot loader set it.
    if !soc::GPIO_BANKS.contains(&base) || pin > 31 {
        puts(", 5 V switch on a line HOM3OS does not drive (gpio @");
        put_hex(base as u64);
        puts(" is not one of the chip's GPIO banks): left as the boot loader set it");
        return false;
    }
    cpufreq::pins_up(d, reg);
    let high = d.has(reg, b"enable-active-high") || flags & 1 == 0;
    soc::gpio_output(base, pin);
    soc::gpio_set(base, pin, high);
    puts(", 5 V on gpio @");
    put_hex(base as u64);
    puts(" pin ");
    put_dec(pin);
    true
}

/// At boot: EHCIs halted, PHYs and 5 V up, OHCIs started, ports scanned.
pub fn init(dtb: *const u8, dma: (usize, usize), off: bool, ehci_off: bool) {
    if off {
        puts("    usb: off (hom3os.usb=off)\n");
        return;
    }
    if dma.1.saturating_sub(dma.0) < DMA_NEED || dma.0 & 0xFFF != 0 {
        puts("    usb: no device DMA window: off\n");
        return;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(DMA), dma.0) };
    for i in (0..DMA_NEED).step_by(4) {
        w32(dma.0 + i, 0);
    }
    let d = match Dt::open(dtb) {
        Some(d) if d.index() => d,
        _ => {
            puts("    usb: no device tree: off\n");
            return;
        }
    };
    // EHCIs first: halted, ports to the companions
    for i in 0..cpufreq::nn() {
        if d.compatible(i, b"generic-ehci") && status_ok(&d, i) {
            if let Some(b) = d.reg_addr(i) {
                puts("    usb: touching EHCI @");
                put_hex(b);
                puts(" (log stops here = bus stall)\n");
                ehci_halt(b as usize);
                ehci::note(b as usize);
            }
        }
    }
    let mut n = 0usize;
    for i in 0..cpufreq::nn() {
        if n >= 2 || !d.compatible(i, b"generic-ohci") || !status_ok(&d, i) {
            continue;
        }
        let base = match d.reg_addr(i) {
            Some(b) => b as usize,
            None => continue,
        };
        // its PHY port -> the PHY -> up; the port's supply -> 5 V
        if let Some(port_node) = d.u32_of(i, b"phys").and_then(|ph| d.by_phandle(ph)) {
            if let Some(phy) = d.parent(port_node) {
                if !phy_up(&d, phy) {
                    puts("    usb: PHY not found for the controller: skipped\n");
                    continue;
                }
                if !vbus_on(&d, port_node) {
                    puts(", no 5 V switch in the tree");
                }
                puts("\n");
            }
        }
        puts("    usb: touching OHCI @");
        put_hex(base as u64);
        puts(" (log stops here = bus stall)");
        let rev = rd(base + HC_REVISION) & 0xFF;
        let ports = rd(base + HC_RH_A) & 0xFF;
        puts(": revision ");
        put_dec(rev >> 4);
        puts(".");
        put_dec(rev & 0xF);
        puts(", ");
        put_dec(ports);
        puts(if ports == 1 { " port" } else { " ports" });
        let hc = Hc { base, hcca: dma.0 + HCCA_OFF + n * 0x100, ports: ports.min(4), up: false };
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(HCS[n]), hc) };
        let ok = hc_reset(&hc);
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(HCS[n].up), ok) };
        puts(if ok { ": running\n" } else { ": did not come up\n" });
        n += 1;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NHC), n) };
    if n > 0 {
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(UP), true) };
    } else {
        puts("    usb: no OHCI controller in the tree\n");
    }
    // the EHCIs once their companions run (a port an EHCI does not keep goes
    // to its companion): high speed on the black ports. Before any port is
    // scanned, so nothing found at boot moves twice.
    if ehci_off {
        puts("    usb: EHCI off (hom3os.ehci=off): the black ports at full speed\n");
    } else if dma.1.saturating_sub(dma.0) >= ehci::EHCI_OFF + ehci::EHCI_NEED {
        for i in 0..ehci::count().min(n) {
            let up = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HCS[i].up)) };
            if up {
                ehci::start(i, dma.0 + ehci::EHCI_OFF + i * 0x1000);
            }
        }
    }
    // the USB 3.0 ports: the DWC3 xHCI at usb_host1 (fc400000), USB 2 speeds
    // for now; its node is the one with the usb3-phy name that is not the
    // Type-C controller
    let xhci_room = dma.1.saturating_sub(dma.0) >= xhci::XHCI_OFF + xhci::XHCI_NEED;
    if xhci_room {
        for i in 0..cpufreq::nn() {
            if !d.compatible(i, b"snps,dwc3") || !status_ok(&d, i) {
                continue;
            }
            let base = match d.reg_addr(i) {
                Some(b) => b as usize,
                None => continue,
            };
            if base != 0xFC40_0000 {
                continue; // fc000000 is the Type-C OTG controller: later
            }
            xhci::init(&d, i, base, dma.0);
            xhci::raw_room(dma.1.saturating_sub(dma.0) >= xhci::RAW_NEED);
        }
    }
    if n == 0 && !xhci::available() {
        puts("    usb: no controller came up: off\n");
        return;
    }
    // a device plugged at boot: found now rather than at the first scan
    time::delay_ms(150);
    for i in 0..n {
        let hc = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HCS[i])) };
        if hc.up {
            for p in 0..hc.ports as usize {
                root_port_check(i, p);
            }
        }
    }
    if xhci::available() {
        for p in 1..=xhci::ports() {
            xhci_port_check(p);
        }
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NEXT_SCAN_MS), time::uptime_ms_raw() + 500) };
    puts("    usb: ready; keyboards type at the prompt (and reach the program on the screen), a mouse moves an arrow and taps with its left button\n");
}
