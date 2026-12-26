//! xHCI host controller (USB 3.0 ports). The RK3588's USB 3.0 ports sit on
//! DesignWare DWC3 cores whose host half is an xHCI; this drives the one at
//! `usb_host1_xhci` (fc400000) with its USB 2 PHY (u2phy1, OTG port) and the
//! controller's USB 3 port switched off in the USB GRF, the setting for when
//! that port's own PHY is not in USB mode. Everything on
//! the port then runs over the USB 2 pins: high speed, hubs native, low and
//! full speed behind them through the hubs' transaction translators. The
//! USBDP PHY (SuperSpeed) is not driven yet.
//!
//! Polled, no interrupts: commands, control and bulk transfers wait on the
//! event ring; interrupt endpoints keep one TRB in flight and usb::poll()
//! drains their events. One synchronous transfer at a time, under usb.rs's
//! transfer lock. Source: xHCI 1.2 (register map 5.3-5.5, data structures
//! 6.2-6.5, command set 4.6, hub slots 4.3.5 / 6.2.2.2).

use crate::cpufreq::Dt;
use crate::mmio::{hiword, rd, wr};
use crate::{put_dec, put_hex, puts, time};

pub const BUS_XHCI: u8 = 1;

/// Layout inside the device DMA window, above OHCI's part (usb.rs ends at
/// 0x20000). Every structure 64-byte aligned, none crossing a 64 KiB line.
pub const XHCI_OFF: usize = 0x40000;
const DCBAA_OFF: usize = 0x0000; // 256 x 8 B
const ERST_OFF: usize = 0x0800; // 1 entry
const EVT_OFF: usize = 0x1000; // 256 TRBs
const CMD_OFF: usize = 0x2000; // 64 TRBs
const INPUT_OFF: usize = 0x3000; // input context, 4 KiB
const DEVCTX_OFF: usize = 0x4000; // 16 slots x 2 KiB
const RINGS_OFF: usize = 0xC000; // 48 rings x 16 TRBs x 16 B
const SCRATCH_ARR_OFF: usize = 0xF000; // 32 x 8 B
const SCRATCH_OFF: usize = 0x10000; // up to 16 x 4 KiB
const INTBUF_OFF: usize = 0x20000; // 32 x 64 B
const CTRL_BUF_OFF: usize = 0x21000; // 4 KiB control data
/// Devices handed to HOM3 Linux (vusb.rs): a buffer for each of their IN
/// endpoints and one staging buffer for OUT data, at 1 MiB into the DMA
/// window, clear of everything else there (OHCI ends at 0x20000 of the
/// window, this controller's own part at 0x62000, EHCI's at 0x68000). Each
/// buffer sits inside one 64 KiB line, as a transfer's data must.
pub const RAW_BUF_SZ: usize = 16 * 1024;
const N_RAWBUF: usize = 8;
const RAW_OFF: usize = 0xC_0000; // 8 x 16 KiB: 0x100000..0x120000 of the window
const RAW_STAGE_OFF: usize = 0xE_0000; // 64 KiB: 0x120000..0x130000 of the window
pub const RAW_OUT_MAX: usize = 0x8000;
/// How much of the DMA window the hand-over needs to exist.
pub const RAW_NEED: usize = XHCI_OFF + RAW_STAGE_OFF + 0x1_0000;
pub const XHCI_NEED: usize = 0x22000;
const N_EVT: usize = 256;
const N_CMD: usize = 64;
const MAX_SLOTS: usize = 16;
const N_RINGS: usize = 48;
const RING_TRBS: usize = 16; // 15 usable + the link
const N_INTBUF: usize = 32;
const INTBUF_SZ: usize = 64;
const CTRL_BUF_SZ: usize = 4096;
const MAX_SCRATCH: usize = 16;

// capability registers
const CAPLENGTH: usize = 0x00;
const HCSPARAMS1: usize = 0x04;
const HCSPARAMS2: usize = 0x08;
const HCCPARAMS1: usize = 0x10;
const DBOFF: usize = 0x14;
const RTSOFF: usize = 0x18;
// operational registers (from op base)
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
const CONFIG: usize = 0x38;
const PORTSC: usize = 0x400;
const CMD_RS: u32 = 1 << 0;
const CMD_HCRST: u32 = 1 << 1;
const STS_HCH: u32 = 1 << 0;
const STS_CNR: u32 = 1 << 11;
// runtime: interrupter 0
const IMAN: usize = 0x20;
const ERSTSZ: usize = 0x28;
const ERSTBA: usize = 0x30;
const ERDP: usize = 0x38;
// PORTSC bits
const PORT_CCS: u32 = 1 << 0;
const PORT_PED: u32 = 1 << 1;
const PORT_PR: u32 = 1 << 4;
const PORT_PP: u32 = 1 << 9;
const PORT_CSC: u32 = 1 << 17;
const PORT_PRC: u32 = 1 << 21;
/// write-1-to-clear and reset bits, never written back by accident
const PORT_RW1C: u32 = PORT_PED | (0x7F << 17);
// TRB types
const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_DISABLE_SLOT: u32 = 10;
const TRB_ADDRESS_DEV: u32 = 11;
const TRB_CONFIG_EP: u32 = 12;
const TRB_EVAL_CTX: u32 = 13;
const TRB_RESET_EP: u32 = 14;
const TRB_STOP_EP: u32 = 15;
const TRB_SET_DEQ: u32 = 16;
const EVT_TRANSFER: u32 = 32;
const EVT_CMD_DONE: u32 = 33;
// completion codes
pub const CC_SUCCESS: u32 = 1;
pub const CC_STALL: u32 = 6;
pub const CC_SHORT: u32 = 13;
// DWC3 global registers
const GCTL: usize = 0xc110;
const GUCTL1: usize = 0xc11c;
const GSNPSID: usize = 0xc120;
const GUSB2PHYCFG: usize = 0xc200;
const GUSB3PIPECTL: usize = 0xc2c0;
// the USB GRF: the controller's USB 3 port off / on
const USB_GRF: usize = 0xFD5A_C000;
const USB3OTG1_CON1: usize = 0x0034;
const U3_PORT_OFF: u32 = 0x0188;
// CRU: the USB clock gates
const CRU: usize = 0xFD7C_0000;
const CLKGATE_CON42: usize = 0x0800 + 42 * 4;

#[derive(Clone, Copy)]
struct Xh {
    up: bool,
    op: usize,
    rt: usize,
    db: usize,
    ports: u8,
    ctx_sz: usize,
    cmd_enq: usize,
    cmd_cycle: u32,
    evt_deq: usize,
    evt_cycle: u32,
}
const NO_XH: Xh = Xh { up: false, op: 0, rt: 0, db: 0, ports: 0, ctx_sz: 32, cmd_enq: 0, cmd_cycle: 1, evt_deq: 0, evt_cycle: 1 };

#[derive(Clone, Copy)]
struct Ring {
    used: bool,
    slot: u8,
    dci: u8,
    enq: usize,
    cycle: u32,
    mps: u16,
    intbuf: u8,
    /// an interrupt endpoint with a TRB in flight
    armed: bool,
    has_intbuf: bool,
    /// an endpoint of a device handed to HOM3 Linux: its events go to
    /// raw_event(), never to take_event(); an IN one has its own buffer and
    /// remembers how much the transfer in flight asked for
    raw: bool,
    rawbuf: u8,
    has_rawbuf: bool,
    armed_len: u32,
}
const NO_RING: Ring = Ring { used: false, slot: 0, dci: 0, enq: 0, cycle: 1, mps: 8, intbuf: 0, armed: false, has_intbuf: false, raw: false, rawbuf: 0, has_rawbuf: false, armed_len: 0 };

static mut XH: Xh = NO_XH;
static mut DMA: usize = 0;
static mut RINGS: [Ring; N_RINGS] = [NO_RING; N_RINGS];
/// transfer events for interrupt endpoints seen while waiting for something else
const N_PENDING: usize = 64;
static mut PENDING: [[u32; 4]; N_PENDING] = [[0; 4]; N_PENDING];
static mut RAWBUF_USED: [bool; N_RAWBUF] = [false; N_RAWBUF];
static RAW_OK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

// ---------------------------------------------------------------- one user at a time
/// The controller's rings, its input context and its event ring serve one
/// thread at a time: the main loop (plug-ins, keyboards), a program reading
/// a stick, and the thread that serves the devices handed to HOM3 Linux.
/// Held by thread, so a function here may call another that takes it too.
static XL_OWNER: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(usize::MAX);
static XL_DEPTH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub struct Guard;
pub fn guard() -> Guard {
    use core::sync::atomic::Ordering;
    let me = crate::sched::current();
    if XL_OWNER.load(Ordering::Acquire) != me {
        while XL_OWNER.compare_exchange(usize::MAX, me, Ordering::Acquire, Ordering::Relaxed).is_err() {
            crate::sched::pause();
        }
    }
    XL_DEPTH.fetch_add(1, Ordering::Relaxed); // only the owner counts
    Guard
}
impl Drop for Guard {
    fn drop(&mut self) {
        use core::sync::atomic::Ordering;
        if XL_DEPTH.fetch_sub(1, Ordering::Relaxed) == 1 {
            XL_OWNER.store(usize::MAX, Ordering::Release);
        }
    }
}
static mut NPENDING: usize = 0;
static mut INTBUF_USED: [bool; N_INTBUF] = [false; N_INTBUF];

fn xh() -> Xh {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(XH)) }
}
fn xh_mut() -> &'static mut Xh {
    unsafe { &mut *core::ptr::addr_of_mut!(XH) }
}
fn rings() -> &'static mut [Ring; N_RINGS] {
    unsafe { &mut *core::ptr::addr_of_mut!(RINGS) }
}
fn dma() -> usize {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DMA)) }
}
fn at(off: usize) -> usize {
    dma() + XHCI_OFF + off
}
fn w32(a: usize, v: u32) {
    unsafe { core::ptr::write_volatile(a as *mut u32, v) }
}
fn r32(a: usize) -> u32 {
    unsafe { core::ptr::read_volatile(a as *const u32) }
}
fn w64(a: usize, v: u64) {
    w32(a, v as u32);
    w32(a + 4, (v >> 32) as u32);
}
fn barrier() {
    unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) }
}
fn zero(a: usize, n: usize) {
    for i in (0..n).step_by(4) {
        w32(a + i, 0);
    }
}

pub fn available() -> bool {
    xh().up
}
/// True on a board with no controller (the Forlinx: its USB is the two
/// USB 2 controllers), after a start that failed, and after stop(). Then
/// the register and ring addresses here are zero or no longer ours, and a
/// read there is a bus fault that stops HOM3OS. Every entry
/// point asks this first and answers "nothing".
fn down() -> bool {
    !xh().up
}

/// Before HOM3OS hands the board to Linux (usb.rs stop_all): run/stop off,
/// halted, then the controller reset (xHCI 1.1 §4.2, §5.4.1), so its rings
/// in HOM3OS's memory, which becomes Linux's, are no longer read or written.
pub fn stop() {
    let _g = guard();
    let x = xh();
    if !x.up {
        return;
    }
    wr(x.op, rd(x.op) & !1);
    let t0 = crate::time::uptime_ms_raw();
    while rd(x.op + 0x04) & 1 == 0 {
        if crate::time::uptime_ms_raw().saturating_sub(t0) > 20 {
            break;
        }
    }
    wr(x.op, rd(x.op) | (1 << 1));
    let t1 = crate::time::uptime_ms_raw();
    while rd(x.op) & (1 << 1) != 0 {
        if crate::time::uptime_ms_raw().saturating_sub(t1) > 100 {
            break;
        }
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(XH.up), false) };
}
pub fn ports() -> u8 {
    xh().ports
}

// ---------------------------------------------------------------- rings
fn ring_at(i: usize) -> usize {
    at(RINGS_OFF + i * RING_TRBS * 16)
}
fn ring_init(i: usize) {
    let r = &mut rings()[i];
    let base = ring_at(i);
    zero(base, RING_TRBS * 16);
    // the link TRB back to the start, toggle cycle, cycle bit 0 for now
    let link = base + (RING_TRBS - 1) * 16;
    w64(link, base as u64);
    w32(link + 8, 0);
    w32(link + 12, (TRB_LINK << 10) | (1 << 1));
    r.enq = 0;
    r.cycle = 1;
    r.armed = false;
}
fn ring_alloc(slot: u8, dci: u8, mps: u16) -> Option<usize> {
    let rs = rings();
    let i = (MAX_SLOTS..N_RINGS).find(|&k| !rs[k].used)?;
    rs[i] = Ring { used: true, slot, dci, enq: 0, cycle: 1, mps, intbuf: 0, armed: false, has_intbuf: false, raw: false, rawbuf: 0, has_rawbuf: false, armed_len: 0 };
    ring_init(i);
    Some(i)
}
/// The address the next TRB goes to, with the ring's cycle bit (a dequeue pointer).
fn ring_enqueue_ptr(i: usize) -> u64 {
    let r = rings()[i];
    (ring_at(i) + r.enq * 16) as u64 | r.cycle as u64
}
/// One TRB on ring `i`; returns its address. `d3` without the cycle bit.
fn enqueue(i: usize, d0: u32, d1: u32, d2: u32, d3: u32) -> usize {
    let base = ring_at(i);
    let r = &mut rings()[i];
    let trb = base + r.enq * 16;
    w32(trb, d0);
    w32(trb + 4, d1);
    w32(trb + 8, d2);
    barrier();
    w32(trb + 12, (d3 & !1) | r.cycle);
    barrier();
    r.enq += 1;
    if r.enq == RING_TRBS - 1 {
        // hand the link TRB the current cycle, then start over with the other one
        let link = base + (RING_TRBS - 1) * 16;
        w32(link + 12, (TRB_LINK << 10) | (1 << 1) | r.cycle);
        barrier();
        r.enq = 0;
        r.cycle ^= 1;
    }
    trb
}
fn doorbell(slot: u8, target: u32) {
    barrier();
    w32(xh().db + slot as usize * 4, target);
}

// ---------------------------------------------------------------- events
/// The next event TRB, consumed, or None when the ring is empty.
fn next_event() -> Option<[u32; 4]> {
    if down() {
        return None;
    }
    let x = xh_mut();
    let trb = at(EVT_OFF) + x.evt_deq * 16;
    let d3 = r32(trb + 12);
    if d3 & 1 != x.evt_cycle {
        return None;
    }
    let e = [r32(trb), r32(trb + 4), r32(trb + 8), d3];
    x.evt_deq += 1;
    if x.evt_deq == N_EVT {
        x.evt_deq = 0;
        x.evt_cycle ^= 1;
    }
    let deq = at(EVT_OFF) + x.evt_deq * 16;
    w64(x.rt + ERDP, deq as u64 | (1 << 3)); // EHB cleared by writing it
    Some(e)
}
fn evt_type(e: &[u32; 4]) -> u32 {
    (e[3] >> 10) & 0x3F
}
fn evt_slot(e: &[u32; 4]) -> u8 {
    (e[3] >> 24) as u8
}
fn evt_dci(e: &[u32; 4]) -> u8 {
    ((e[3] >> 16) & 0x1F) as u8
}
fn evt_code(e: &[u32; 4]) -> u32 {
    e[2] >> 24
}
fn evt_len(e: &[u32; 4]) -> u32 {
    e[2] & 0xFF_FFFF
}
fn evt_ptr(e: &[u32; 4]) -> u64 {
    e[0] as u64 | ((e[1] as u64) << 32)
}
fn stash(e: [u32; 4]) {
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NPENDING)) };
    if n < N_PENDING {
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(PENDING[n]), e);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(NPENDING), n + 1);
        }
    }
}
/// Is this transfer event for an endpoint handed to HOM3 Linux?
fn is_raw_evt(e: &[u32; 4]) -> bool {
    let (slot, dci) = (evt_slot(e), evt_dci(e));
    rings().iter().any(|r| r.used && r.raw && r.slot == slot && r.dci == dci)
}
/// The oldest transfer event of one kind (HOM3 Linux's endpoints, or
/// HOM3OS's own), kept or fresh; events of the other kind stay kept, in
/// order, for their own taker.
fn take_kind(want_raw: bool) -> Option<[u32; 4]> {
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NPENDING)) };
    for k in 0..n {
        let e = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(PENDING[k])) };
        if is_raw_evt(&e) == want_raw {
            for j in k + 1..n {
                let v = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(PENDING[j])) };
                unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(PENDING[j - 1]), v) };
            }
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NPENDING), n - 1) };
            return Some(e);
        }
    }
    loop {
        let e = next_event()?;
        if evt_type(&e) != EVT_TRANSFER {
            continue;
        }
        if is_raw_evt(&e) == want_raw {
            return Some(e);
        }
        stash(e);
    }
}
/// Wait up to `ms` for an event that `want` accepts; other transfer events
/// are kept for poll(), everything else dropped.
fn wait_event(ms: u32, want: &dyn Fn(&[u32; 4]) -> bool) -> Option<[u32; 4]> {
    let t0 = time::uptime_ms_raw();
    loop {
        while let Some(e) = next_event() {
            if want(&e) {
                return Some(e);
            }
            if evt_type(&e) == EVT_TRANSFER {
                stash(e);
            }
        }
        if time::uptime_ms_raw().saturating_sub(t0) > ms as u64 {
            return None;
        }
    }
}
/// A pending or fresh transfer event for one of HOM3OS's own interrupt endpoints: (slot, dci, code, bytes received).
pub fn take_event() -> Option<(u8, u8, u32, u32)> {
    let _g = guard();
    if down() {
        return None;
    }
    let e = take_kind(false)?;
    let slot = evt_slot(&e);
    let dci = evt_dci(&e);
    let code = evt_code(&e);
    let rs = rings();
    let got = match rs.iter().position(|r| r.used && r.slot == slot && r.dci == dci) {
        Some(i) => {
            rs[i].armed = false;
            (rs[i].mps as u32).min(INTBUF_SZ as u32).saturating_sub(evt_len(&e))
        }
        None => 0,
    };
    Some((slot, dci, code, got))
}

// ---------------------------------------------------------------- commands
/// A command on the command ring; Ok((completion code, slot id from the event)).
fn command(d0: u32, d1: u32, d2: u32, d3: u32) -> Result<(u32, u8), &'static str> {
    if down() {
        return Err("no USB 3.0 controller is up");
    }
    let x = xh_mut();
    let base = at(CMD_OFF);
    let trb = base + x.cmd_enq * 16;
    w32(trb, d0);
    w32(trb + 4, d1);
    w32(trb + 8, d2);
    barrier();
    w32(trb + 12, (d3 & !1) | x.cmd_cycle);
    barrier();
    x.cmd_enq += 1;
    if x.cmd_enq == N_CMD - 1 {
        let link = base + (N_CMD - 1) * 16;
        w32(link + 12, (TRB_LINK << 10) | (1 << 1) | x.cmd_cycle);
        barrier();
        x.cmd_enq = 0;
        x.cmd_cycle ^= 1;
    }
    doorbell(0, 0);
    let want = trb as u64;
    match wait_event(2000, &|e| evt_type(e) == EVT_CMD_DONE && evt_ptr(e) == want) {
        Some(e) => Ok((evt_code(&e), evt_slot(&e))),
        None => Err("command timed out"),
    }
}

// ---------------------------------------------------------------- contexts
fn out_ctx(slot: u8) -> usize {
    at(DEVCTX_OFF + (slot as usize - 1) * 2048)
}
fn in_ctx() -> usize {
    at(INPUT_OFF)
}
fn in_slot_ctx() -> usize {
    in_ctx() + xh().ctx_sz
}
fn in_ep_ctx(dci: u8) -> usize {
    in_ctx() + (dci as usize + 1) * xh().ctx_sz
}
/// The input context started from the device's current slot context.
fn begin_input(slot: u8, add: u32) {
    zero(in_ctx(), 4096);
    w32(in_ctx() + 4, add);
    let o = out_ctx(slot);
    for k in 0..8 {
        w32(in_slot_ctx() + k * 4, r32(o + k * 4));
    }
}

/// Enable a slot and address the device on `root_port` (1-based) with
/// `route` (the hub port nibbles) at `speed` (1 FS, 2 LS, 3 HS, 4 SS);
/// `tt` is the (slot, port) of the high-speed hub a low/full-speed device
/// sits behind. Returns the slot id.
pub fn new_device(root_port: u8, route: u32, speed: u8, tt: Option<(u8, u8)>) -> Option<u8> {
    let _g = guard();
    if down() {
        return None;
    }
    let (code, slot) = command(0, 0, 0, TRB_ENABLE_SLOT << 10).ok()?;
    if code != CC_SUCCESS || slot == 0 || slot as usize > MAX_SLOTS {
        puts(" (no slot)");
        return None;
    }
    let ctx = out_ctx(slot);
    zero(ctx, 2048);
    let ring = slot as usize - 1;
    rings()[ring] = Ring { used: true, slot, dci: 1, enq: 0, cycle: 1, mps: 8, intbuf: 0, armed: false, has_intbuf: false, raw: false, rawbuf: 0, has_rawbuf: false, armed_len: 0 };
    ring_init(ring);
    w64(at(DCBAA_OFF) + slot as usize * 8, ctx as u64);
    let mps0: u32 = match speed {
        2 => 8,
        3 => 64,
        4 => 512,
        _ => 8,
    };
    zero(in_ctx(), 4096);
    w32(in_ctx() + 4, 0x3); // A0 slot, A1 endpoint 0
    let sc = in_slot_ctx();
    w32(sc, (route & 0xF_FFFF) | ((speed as u32) << 20) | (1 << 27));
    w32(sc + 4, (root_port as u32) << 16);
    if let Some((ts, tp)) = tt {
        w32(sc + 8, ts as u32 | ((tp as u32) << 8));
    }
    let ep0 = in_ep_ctx(1);
    w32(ep0 + 4, (4 << 3) | (3 << 1) | (mps0 << 16));
    w64(ep0 + 8, ring_at(ring) as u64 | 1);
    w32(ep0 + 16, 8);
    rings()[ring].mps = mps0 as u16;
    match command(in_ctx() as u32, (in_ctx() as u64 >> 32) as u32, 0, (TRB_ADDRESS_DEV << 10) | ((slot as u32) << 24)) {
        Ok((CC_SUCCESS, _)) => {}
        Ok((c, _)) => {
            puts(" (address device: code ");
            put_dec(c);
            puts(")");
            free_slot(slot);
            return None;
        }
        Err(e) => {
            puts(" (");
            puts(e);
            puts(")");
            free_slot(slot);
            return None;
        }
    }
    time::delay_ms(2);
    Some(slot)
}

/// The USB address the controller gave the slot's device.
pub fn address_of(slot: u8) -> u8 {
    if down() {
        return 0;
    }
    (r32(out_ctx(slot) + 12) & 0xFF) as u8
}

/// Endpoint 0's real maximum packet size (Evaluate Context).
pub fn set_mps0(slot: u8, mps: u16) -> bool {
    let _g = guard();
    if down() {
        return false;
    }
    begin_input(slot, 0x2); // A1
    let ep0 = in_ep_ctx(1);
    let o = out_ctx(slot) + xh().ctx_sz;
    for k in 0..8 {
        w32(ep0 + k * 4, r32(o + k * 4));
    }
    w32(ep0, r32(ep0) & !7); // the state field is not ours to set
    w32(ep0 + 4, (r32(ep0 + 4) & 0xFFFF) | ((mps as u32) << 16));
    rings()[slot as usize - 1].mps = mps;
    matches!(command(in_ctx() as u32, (in_ctx() as u64 >> 32) as u32, 0, (TRB_EVAL_CTX << 10) | ((slot as u32) << 24)), Ok((CC_SUCCESS, _)))
}

/// Context Entries of the slot raised to cover `dci`.
fn raise_entries(dci: u8) {
    let sc = in_slot_ctx();
    let d0 = r32(sc);
    let cur = d0 >> 27;
    if (dci as u32) > cur {
        w32(sc, (d0 & 0x07FF_FFFF) | ((dci as u32) << 27));
    }
}

/// An endpoint added to the device: `ep_addr` as the descriptor gives it
/// (bit 7 IN), `kind` 2 bulk / 3 interrupt, `binterval` as the descriptor
/// gives it, `speed` as new_device had it. Returns the ring index. An
/// interrupt IN endpoint gets its buffer and its first TRB queued.
pub fn add_endpoint(slot: u8, ep_addr: u8, kind: u8, mps: u16, binterval: u8, speed: u8) -> Option<usize> {
    endpoint(slot, ep_addr, kind, mps, binterval, speed, true)
}

fn endpoint(slot: u8, ep_addr: u8, kind: u8, mps: u16, binterval: u8, speed: u8, own_buffer: bool) -> Option<usize> {
    let _g = guard();
    if down() {
        return None;
    }
    let input = ep_addr & 0x80 != 0;
    let dci = ((ep_addr & 0xF) * 2 + input as u8) as u8;
    let ring = ring_alloc(slot, dci, mps)?;
    let ep_type: u32 = match (kind, input) {
        (2, false) => 2,
        (2, true) => 6,
        (3, false) => 3,
        (3, true) => 7,
        _ => 2,
    };
    let interval: u32 = if kind == 3 {
        if speed == 3 || speed == 4 {
            (binterval.max(1) as u32 - 1).min(15)
        } else {
            // full/low speed: bInterval in ms -> log2 of 125 us frames, 3..10
            let frames = binterval.max(1) as u32 * 8;
            let mut l = 0u32;
            while (1u32 << (l + 1)) <= frames {
                l += 1;
            }
            l.max(3).min(10)
        }
    } else {
        0
    };
    begin_input(slot, 1 | (1 << dci));
    raise_entries(dci);
    let ep = in_ep_ctx(dci);
    let esit: u32 = if kind == 3 { mps as u32 } else { 0 };
    w32(ep, interval << 16);
    w32(ep + 4, (ep_type << 3) | (3 << 1) | ((mps as u32) << 16));
    w64(ep + 8, ring_at(ring) as u64 | 1);
    let avg: u32 = if kind == 3 { mps as u32 } else { 1024 };
    w32(ep + 16, avg | (esit << 16));
    match command(in_ctx() as u32, (in_ctx() as u64 >> 32) as u32, 0, (TRB_CONFIG_EP << 10) | ((slot as u32) << 24)) {
        Ok((CC_SUCCESS, _)) => {}
        _ => {
            rings()[ring].used = false;
            return None;
        }
    }
    if own_buffer && kind == 3 && input {
        let used = unsafe { &mut *core::ptr::addr_of_mut!(INTBUF_USED) };
        let ib = match (0..N_INTBUF).find(|&b| !used[b]) {
            Some(b) => b,
            None => {
                rings()[ring].used = false;
                return None;
            }
        };
        used[ib] = true;
        rings()[ring].intbuf = ib as u8;
        rings()[ring].has_intbuf = true;
        arm_interrupt(ring);
    }
    Some(ring)
}

fn intbuf_at(i: usize) -> usize {
    at(INTBUF_OFF + i * INTBUF_SZ)
}

/// One TRB in flight on an interrupt IN ring.
pub fn arm_interrupt(ring: usize) {
    let _g = guard();
    if down() {
        return;
    }
    let r = rings()[ring];
    if r.armed {
        return;
    }
    let buf = intbuf_at(r.intbuf as usize);
    let len = (r.mps as u32).min(INTBUF_SZ as u32);
    enqueue(ring, buf as u32, (buf as u64 >> 32) as u32, len, (TRB_NORMAL << 10) | (1 << 2) | (1 << 5));
    rings()[ring].armed = true;
    doorbell(r.slot, r.dci as u32);
}

/// The bytes the last interrupt transfer on `ring` brought (after take_event).
pub fn interrupt_data(ring: usize, out: &mut [u8]) {
    if down() {
        return;
    }
    let r = rings()[ring];
    let buf = intbuf_at(r.intbuf as usize);
    for (i, b) in out.iter_mut().enumerate() {
        *b = unsafe { core::ptr::read_volatile((buf + i) as *const u8) };
    }
}

pub fn ring_of(slot: u8, dci: u8) -> Option<usize> {
    rings().iter().position(|r| r.used && r.slot == slot && r.dci == dci)
}

/// The slot's device is a hub with `nports`; a high-speed hub carries the
/// transaction translator (`hs`) for low/full-speed devices below it.
pub fn hub_slot(slot: u8, nports: u8, hs: bool, mtt: bool, ttt: u8) -> bool {
    let _g = guard();
    if down() {
        return false;
    }
    begin_input(slot, 1);
    let sc = in_slot_ctx();
    let mut d0 = r32(sc) | (1 << 26);
    if hs && mtt {
        d0 |= 1 << 25;
    }
    w32(sc, d0);
    w32(sc + 4, (r32(sc + 4) & 0x00FF_FFFF) | ((nports as u32) << 24));
    if hs {
        w32(sc + 8, (r32(sc + 8) & !(3 << 16)) | (((ttt & 3) as u32) << 16));
    }
    matches!(command(in_ctx() as u32, (in_ctx() as u64 >> 32) as u32, 0, (TRB_CONFIG_EP << 10) | ((slot as u32) << 24)), Ok((CC_SUCCESS, _)))
}

/// The slot released (device gone): Disable Slot, its rings freed.
pub fn free_slot(slot: u8) {
    let _g = guard();
    if down() {
        return;
    }
    let _ = command(0, 0, 0, (TRB_DISABLE_SLOT << 10) | ((slot as u32) << 24));
    let used = unsafe { &mut *core::ptr::addr_of_mut!(INTBUF_USED) };
    for r in rings().iter_mut() {
        if r.used && r.slot == slot {
            if r.has_intbuf {
                used[r.intbuf as usize] = false;
            }
            if r.has_rawbuf {
                unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(RAWBUF_USED[r.rawbuf as usize]), false) };
            }
            *r = NO_RING;
        }
    }
    w64(at(DCBAA_OFF) + slot as usize * 8, 0);
}

/// A halted endpoint back in service: Reset Endpoint, then its dequeue
/// pointer set to where we will enqueue next (the stalled TD dropped).
pub fn recover(slot: u8, dci: u8) {
    let _g = guard();
    if down() {
        return;
    }
    let _ = command(0, 0, 0, (TRB_RESET_EP << 10) | ((dci as u32) << 16) | ((slot as u32) << 24));
    if let Some(ring) = ring_of(slot, dci) {
        let p = ring_enqueue_ptr(ring);
        let _ = command(p as u32, (p >> 32) as u32, 0, (TRB_SET_DEQ << 10) | ((dci as u32) << 16) | ((slot as u32) << 24));
        rings()[ring].armed = false;
    }
}

// ---------------------------------------------------------------- endpoints handed to HOM3 Linux
// vusb.rs serves HOM3 Linux's own USB drivers on a device HOM3OS addressed
// and then left alone. Its transfers are HOM3 Linux's, endpoint by endpoint:
// OUT ones are sent and waited for; IN ones are queued here and collected
// when the device answers (raw_event), because a network adapter's IN
// endpoint may stay silent for minutes and nothing may wait on it.

/// The DMA window has room for the hand-over's buffers (usb::init says).
pub fn raw_room(ok: bool) {
    RAW_OK.store(ok, core::sync::atomic::Ordering::Relaxed);
}
pub fn raw_possible() -> bool {
    RAW_OK.load(core::sync::atomic::Ordering::Relaxed) && xh().up
}
fn rawbuf_at(i: usize) -> usize {
    at(RAW_OFF + i * RAW_BUF_SZ)
}
/// (slot, dci) of a ring.
pub fn ring_ids(ring: usize) -> (u8, u8) {
    let r = rings()[ring];
    (r.slot, r.dci)
}

/// The ring of endpoint `ep_addr` of a handed-over device, made on first
/// use: `kind` 2 bulk / 3 interrupt as its descriptor says. None when the
/// controller refuses it or the IN buffers are all taken.
pub fn raw_endpoint(slot: u8, ep_addr: u8, kind: u8, mps: u16, binterval: u8, speed: u8) -> Option<usize> {
    let _g = guard();
    if !raw_possible() || (kind != 2 && kind != 3) {
        return None;
    }
    let input = ep_addr & 0x80 != 0;
    let dci = (ep_addr & 0xF) * 2 + input as u8;
    if dci < 2 {
        return None;
    }
    if let Some(r) = ring_of(slot, dci) {
        return if rings()[r].raw { Some(r) } else { None };
    }
    let used = unsafe { &mut *core::ptr::addr_of_mut!(RAWBUF_USED) };
    let buf = if input { Some((0..N_RAWBUF).find(|&b| !used[b])?) } else { None };
    let ring = endpoint(slot, ep_addr, kind, mps, binterval, speed, false)?;
    rings()[ring].raw = true;
    if let Some(b) = buf {
        used[b] = true;
        rings()[ring].rawbuf = b as u8;
        rings()[ring].has_rawbuf = true;
    }
    Some(ring)
}

/// An IN transfer of up to `len` bytes queued on a raw IN ring (one at a
/// time per ring). False when one is already in flight or the ring is not
/// a raw IN ring.
pub fn raw_in_arm(ring: usize, len: usize) -> bool {
    let _g = guard();
    if down() {
        return false;
    }
    let r = rings()[ring];
    if !r.used || !r.raw || !r.has_rawbuf || r.armed || len == 0 {
        return false;
    }
    let n = len.min(RAW_BUF_SZ) as u32;
    let buf = rawbuf_at(r.rawbuf as usize);
    enqueue(ring, buf as u32, (buf as u64 >> 32) as u32, n, (TRB_NORMAL << 10) | (1 << 2) | (1 << 5));
    rings()[ring].armed = true;
    rings()[ring].armed_len = n;
    doorbell(r.slot, r.dci as u32);
    true
}
pub fn raw_armed(ring: usize) -> bool {
    let r = rings()[ring];
    r.used && r.raw && r.armed
}

/// The next finished IN transfer of a handed-over device: (ring, completion
/// code, bytes received into the ring's buffer).
pub fn raw_event() -> Option<(usize, u32, usize)> {
    let _g = guard();
    if down() {
        return None;
    }
    loop {
        let e = take_kind(true)?;
        let (slot, dci) = (evt_slot(&e), evt_dci(&e));
        let i = match rings().iter().position(|r| r.used && r.raw && r.slot == slot && r.dci == dci) {
            Some(i) => i,
            None => continue,
        };
        if !rings()[i].has_rawbuf || !rings()[i].armed {
            continue; // an OUT ring's late event, or one already given up on
        }
        rings()[i].armed = false;
        let moved = (rings()[i].armed_len as usize).saturating_sub(evt_len(&e) as usize);
        return Some((i, evt_code(&e), moved));
    }
}
/// The bytes the last IN transfer on `ring` brought.
pub fn raw_in_data(ring: usize, out: &mut [u8]) {
    if down() {
        return;
    }
    let r = rings()[ring];
    if !r.has_rawbuf {
        return;
    }
    let buf = rawbuf_at(r.rawbuf as usize);
    for (i, b) in out.iter_mut().enumerate().take(RAW_BUF_SZ) {
        *b = unsafe { core::ptr::read_volatile((buf + i) as *const u8) };
    }
}

/// An OUT transfer on a raw ring, waited for: up to RAW_OUT_MAX bytes, or
/// none (a zero-length packet). Ok(bytes sent), Err(completion code; 0 = no
/// answer in three seconds, after which the transfer is taken off the ring).
pub fn raw_out(ring: usize, data: &[u8]) -> Result<usize, u32> {
    let _g = guard();
    if down() {
        return Err(0);
    }
    let r = rings()[ring];
    if !r.used || !r.raw || r.has_rawbuf || data.len() > RAW_OUT_MAX {
        return Err(0);
    }
    let stage = at(RAW_STAGE_OFF);
    for (i, b) in data.iter().enumerate() {
        unsafe { core::ptr::write_volatile((stage + i) as *mut u8, *b) };
    }
    let trb = enqueue(ring, stage as u32, (stage as u64 >> 32) as u32, data.len() as u32, (TRB_NORMAL << 10) | (1 << 5));
    doorbell(r.slot, r.dci as u32);
    let want = trb as u64;
    match wait_event(3000, &|e| evt_type(e) == EVT_TRANSFER && evt_slot(e) == r.slot && evt_dci(e) == r.dci && (evt_ptr(e) == want || evt_code(e) != CC_SUCCESS)) {
        Some(e) => match evt_code(&e) {
            CC_SUCCESS | CC_SHORT => Ok(data.len().saturating_sub(evt_len(&e) as usize)),
            c => Err(c),
        },
        None => {
            // stop the endpoint and step over the transfer that never finished
            let _ = command(0, 0, 0, (TRB_STOP_EP << 10) | ((r.dci as u32) << 16) | ((r.slot as u32) << 24));
            let p = ring_enqueue_ptr(ring);
            let _ = command(p as u32, (p >> 32) as u32, 0, (TRB_SET_DEQ << 10) | ((r.dci as u32) << 16) | ((r.slot as u32) << 24));
            Err(0)
        }
    }
}

/// The slot's raw endpoints taken away again (Configure Endpoint with
/// their drop flags), all of them or just `only` (a dci; 0 = all): what was
/// in flight there is gone, and the next use makes the endpoint new, its
/// data toggle at zero, as the device's own is after SET_CONFIGURATION,
/// SET_INTERFACE or CLEAR_FEATURE(HALT).
pub fn raw_drop(slot: u8, only: u8) {
    let _g = guard();
    if down() {
        return;
    }
    let mut drop = 0u32;
    let mut last = 1u32;
    for r in rings().iter() {
        if r.used && r.slot == slot && r.dci >= 2 {
            if r.raw && (only == 0 || r.dci == only) {
                drop |= 1 << r.dci;
            } else if r.dci as u32 > last {
                last = r.dci as u32;
            }
        }
    }
    if drop == 0 {
        return;
    }
    begin_input(slot, 1);
    w32(in_ctx(), drop);
    let sc = in_slot_ctx();
    w32(sc, (r32(sc) & 0x07FF_FFFF) | (last << 27));
    let _ = command(in_ctx() as u32, (in_ctx() as u64 >> 32) as u32, 0, (TRB_CONFIG_EP << 10) | ((slot as u32) << 24));
    for r in rings().iter_mut() {
        if r.used && r.raw && r.slot == slot && (drop >> r.dci) & 1 != 0 {
            if r.has_rawbuf {
                unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(RAWBUF_USED[r.rawbuf as usize]), false) };
            }
            *r = NO_RING;
        }
    }
}

// ---------------------------------------------------------------- transfers
/// A control transfer on the slot's endpoint 0 (xHCI 4.11.2.2): setup,
/// data (if any) and status stage TRBs. Ok(bytes moved).
pub fn control(slot: u8, setup: &[u8; 8], data: &mut [u8], out: bool) -> Result<usize, &'static str> {
    let _g = guard();
    if down() {
        return Err("no USB 3.0 controller is up");
    }
    let ring = slot as usize - 1;
    let len = data.len().min(CTRL_BUF_SZ);
    let buf = at(CTRL_BUF_OFF);
    if out {
        for (i, b) in data[..len].iter().enumerate() {
            unsafe { core::ptr::write_volatile((buf + i) as *mut u8, *b) };
        }
    }
    let trt: u32 = if len == 0 { 0 } else if out { 2 } else { 3 };
    let d0 = u32::from_le_bytes([setup[0], setup[1], setup[2], setup[3]]);
    let d1 = u32::from_le_bytes([setup[4], setup[5], setup[6], setup[7]]);
    enqueue(ring, d0, d1, 8, (TRB_SETUP << 10) | (1 << 6) | (trt << 16));
    let mut data_trb = 0usize;
    if len > 0 {
        data_trb = enqueue(ring, buf as u32, (buf as u64 >> 32) as u32, len as u32, (TRB_DATA << 10) | ((!out as u32) << 16) | (1 << 2) | (1 << 5));
    }
    let status_in = len == 0 || out;
    let status_trb = enqueue(ring, 0, 0, 0, (TRB_STATUS << 10) | ((status_in as u32) << 16) | (1 << 5));
    doorbell(slot, 1);
    let mut moved = 0usize;
    if len > 0 {
        let want = data_trb as u64;
        let e = wait_event(2000, &|e| evt_type(e) == EVT_TRANSFER && evt_slot(e) == slot && evt_dci(e) == 1 && (evt_ptr(e) == want || evt_code(e) != CC_SUCCESS)).ok_or("timed out")?;
        match evt_code(&e) {
            CC_SUCCESS | CC_SHORT => moved = len.saturating_sub(evt_len(&e) as usize),
            CC_STALL => {
                recover(slot, 1);
                return Err("stall");
            }
            c => {
                recover(slot, 1);
                return Err(cc_name(c));
            }
        }
        if evt_ptr(&e) != want {
            // the status stage's event came first with an error
            return Err(cc_name(evt_code(&e)));
        }
    }
    let want = status_trb as u64;
    let e = wait_event(2000, &|e| evt_type(e) == EVT_TRANSFER && evt_slot(e) == slot && evt_dci(e) == 1 && evt_ptr(e) == want).ok_or("timed out")?;
    match evt_code(&e) {
        CC_SUCCESS | CC_SHORT => {}
        CC_STALL => {
            recover(slot, 1);
            return Err("stall");
        }
        c => {
            recover(slot, 1);
            return Err(cc_name(c));
        }
    }
    if !out {
        for i in 0..moved {
            data[i] = unsafe { core::ptr::read_volatile((buf + i) as *const u8) };
        }
    }
    Ok(moved)
}

/// A bulk transfer on `ring` (its endpoint's dci known to the ring); the
/// data staged in `stage` (a DMA-window buffer of at least data.len()).
pub fn bulk(ring: usize, stage: usize, data: &mut [u8], out: bool) -> Result<usize, &'static str> {
    let _g = guard();
    if down() {
        return Err("no USB 3.0 controller is up");
    }
    let r = rings()[ring];
    let len = data.len();
    if len == 0 || len > 0xFFFF {
        return Err("bad length");
    }
    if out {
        for (i, b) in data.iter().enumerate() {
            unsafe { core::ptr::write_volatile((stage + i) as *mut u8, *b) };
        }
    }
    let trb = enqueue(ring, stage as u32, (stage as u64 >> 32) as u32, len as u32, (TRB_NORMAL << 10) | (1 << 2) | (1 << 5));
    doorbell(r.slot, r.dci as u32);
    let want = trb as u64;
    let e = wait_event(3000, &|e| evt_type(e) == EVT_TRANSFER && evt_slot(e) == r.slot && evt_dci(e) == r.dci && (evt_ptr(e) == want || evt_code(e) != CC_SUCCESS)).ok_or("timed out")?;
    let moved = match evt_code(&e) {
        CC_SUCCESS | CC_SHORT => len.saturating_sub(evt_len(&e) as usize),
        CC_STALL => return Err("stall"),
        c => return Err(cc_name(c)),
    };
    if !out {
        for i in 0..moved {
            data[i] = unsafe { core::ptr::read_volatile((stage + i) as *const u8) };
        }
    }
    Ok(moved)
}

pub fn cc_name(c: u32) -> &'static str {
    match c {
        1 => "success",
        3 => "babble",
        4 => "transaction error",
        5 => "TRB error",
        6 => "stall",
        9 => "no slots",
        13 => "short packet",
        19 => "context state",
        _ => "transfer error",
    }
}

// ---------------------------------------------------------------- root ports
/// (connected, speed) of root port `p` (1-based); speed as the PORTSC field.
pub fn port_state(p: u8) -> (bool, u8) {
    if down() {
        return (false, 0);
    }
    let v = r32(xh().op + PORTSC + (p as usize - 1) * 0x10);
    (v & PORT_CCS != 0, ((v >> 10) & 0xF) as u8)
}
/// A connect-status change on `p`, cleared when present.
pub fn port_changed(p: u8) -> bool {
    if down() {
        return false;
    }
    let a = xh().op + PORTSC + (p as usize - 1) * 0x10;
    let v = r32(a);
    if v & PORT_CSC != 0 {
        w32(a, (v & !PORT_RW1C) | PORT_CSC);
        true
    } else {
        false
    }
}
/// Reset port `p`; Some(speed) when it comes back enabled.
pub fn port_reset(p: u8) -> Option<u8> {
    if down() {
        return None;
    }
    let a = xh().op + PORTSC + (p as usize - 1) * 0x10;
    let v = r32(a);
    w32(a, (v & !PORT_RW1C) | PORT_PR);
    let t0 = time::uptime_ms_raw();
    loop {
        let v = r32(a);
        if v & PORT_PRC != 0 {
            w32(a, (v & !PORT_RW1C) | PORT_PRC);
            break;
        }
        if time::uptime_ms_raw().saturating_sub(t0) > 500 {
            return None;
        }
    }
    time::delay_ms(10);
    let v = r32(a);
    if v & PORT_PED == 0 || v & PORT_CCS == 0 {
        return None;
    }
    Some(((v >> 10) & 0xF) as u8)
}

// ---------------------------------------------------------------- bring-up
/// What the DWC3 around the xHCI is told: be a host, over the USB 2 pins.
fn dwc3_setup(base: usize) -> bool {
    let id = rd(base + GSNPSID);
    puts("dwc3 id ");
    put_hex(id as u64);
    if id >> 16 != 0x5533 {
        puts(": not a DWC3, skipped\n");
        return false;
    }
    let change = |at: usize, off: u32, on: u32| wr(base + at, rd(base + at) & !off | on);
    change(GCTL, 3 << 12, 1 << 12); // a host
    // the USB 2 PHY: a UTMI bus 16 bits wide (bits 4 and 3) with the turnaround
    // time that width asks for (13:10 = 5), and never put to sleep (8, 6)
    change(GUSB2PHYCFG, 0xF << 10 | 1 << 8 | 1 << 6 | 1 << 4, 5 << 10 | 1 << 3);
    change(GUSB3PIPECTL, 1 << 17, 0); // nor the USB 3 one
    // two habits off at high speed: parking on one endpoint (16), and holding a
    // packet back for the line's state (28)
    change(GUCTL1, 0, 1 << 16 | 1 << 28);
    true
}

/// The DMA window, the clocks, and the USB 3 port switched off.
fn prepare(dma_base: usize) {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(DMA), dma_base) };
    zero(at(0), XHCI_NEED);
    // clocks: every gate of the USB group open (journaled; Linux gets them back)
    hiword(CRU + CLKGATE_CON42, 0xFFFF, 0);
    // the controller's USB 3 port off: USB 2 only until the USBDP PHY is written
    hiword(USB_GRF + USB3OTG1_CON1, 0xFFFF, U3_PORT_OFF);
}

/// Bring up the DWC3 xHCI at `base` with its USB 2 PHY (`phy`, its GRF and
/// resets); the DMA window base in `dma_base`. Logs; true when running.
pub fn init(d: &Dt, node: usize, base: usize, dma_base: usize) -> bool {
    prepare(dma_base);
    // the USB 2 PHY: the first phys entry is the u2phy port
    if let Some(port_node) = d.u32_of(node, b"phys").and_then(|ph| d.by_phandle(ph)) {
        if let Some(phy) = d.parent(port_node) {
            let grf = d.parent(phy).and_then(|p| d.reg_addr(p)).unwrap_or(0) as usize;
            if grf != 0 {
                puts("    usb: USB 3.0 port's USB 2 PHY grf @");
                put_hex(grf as u64);
                crate::rk3588::usb2phy_up(grf, true);
                puts(", up");
                if !crate::usb::vbus_on_pub(d, port_node) {
                    // the boot tree names no supply for this PHY port; the
                    // vendor tree gives it vcc5v0_host, the USB 2 ports' switch
                    // (or names one without a switch: an always-on rail)
                    let named = d.u32_of(port_node, b"phy-supply").is_some();
                    if crate::usb::vbus_on_named(d, b"vcc5v0_host") {
                        puts(if named {
                            " (vcc5v0_host, the USB 2 ports' switch; this port's own supply here has no switch)"
                        } else {
                            " (vcc5v0_host, the USB 2 ports' switch; this tree names no supply for this port)"
                        });
                    } else {
                        puts(if named { ", 5 V from a supply with no switch (always on)" } else { ", no 5 V supply named for this port in the tree" });
                    }
                }
                puts("\n");
            }
        }
    }
    run(base)
}

/// The controller itself, its PHY up: host mode, reset, rings, running.
fn run(base: usize) -> bool {
    puts("    usb: touching xHCI @");
    put_hex(base as u64);
    puts(" (log stops here = bus stall): ");
    if !dwc3_setup(base) {
        return false;
    }
    let caplen = (rd(base + CAPLENGTH) & 0xFF) as usize;
    let hcs1 = rd(base + HCSPARAMS1);
    let hcs2 = rd(base + HCSPARAMS2);
    let hcc1 = rd(base + HCCPARAMS1);
    let x = xh_mut();
    x.op = base + caplen;
    x.rt = base + (rd(base + RTSOFF) as usize & !0x1F);
    x.db = base + (rd(base + DBOFF) as usize & !0x3);
    x.ports = (hcs1 >> 24) as u8;
    x.ctx_sz = if hcc1 & (1 << 2) != 0 { 64 } else { 32 };
    let max_slots = (hcs1 & 0xFF) as usize;
    puts(", xHCI ");
    put_dec((rd(base) >> 16) >> 8);
    puts(".");
    put_dec(((rd(base) >> 16) >> 4) & 0xF);
    puts(", ");
    put_dec(x.ports as u32);
    puts(" ports, ");
    put_dec(max_slots as u32);
    puts(" slots");
    // halt and reset
    let t0 = time::uptime_ms_raw();
    while rd(x.op + USBSTS) & STS_CNR != 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 1000 {
            puts(": controller not ready\n");
            return false;
        }
    }
    wr(x.op + USBCMD, rd(x.op + USBCMD) & !CMD_RS);
    let t0 = time::uptime_ms_raw();
    while rd(x.op + USBSTS) & STS_HCH == 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 100 {
            break;
        }
    }
    wr(x.op + USBCMD, CMD_HCRST);
    let t0 = time::uptime_ms_raw();
    while rd(x.op + USBCMD) & CMD_HCRST != 0 || rd(x.op + USBSTS) & STS_CNR != 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 1000 {
            puts(": reset did not complete\n");
            return false;
        }
    }
    // slots, contexts, rings
    wr(x.op + CONFIG, max_slots.min(MAX_SLOTS) as u32);
    w64(x.op + DCBAAP, at(DCBAA_OFF) as u64);
    let cmd = at(CMD_OFF);
    let link = cmd + (N_CMD - 1) * 16;
    w64(link, cmd as u64);
    w32(link + 12, (TRB_LINK << 10) | (1 << 1));
    w64(x.op + CRCR, cmd as u64 | 1);
    x.cmd_enq = 0;
    x.cmd_cycle = 1;
    w64(at(ERST_OFF), at(EVT_OFF) as u64);
    w32(at(ERST_OFF) + 8, N_EVT as u32);
    w32(at(ERST_OFF) + 12, 0);
    wr(x.rt + ERSTSZ, 1);
    w64(x.rt + ERDP, at(EVT_OFF) as u64);
    w64(x.rt + ERSTBA, at(ERST_OFF) as u64);
    x.evt_deq = 0;
    x.evt_cycle = 1;
    wr(x.rt + IMAN, 0); // no interrupts: polled
    // scratchpad pages the controller asks for
    let nscratch = (((hcs2 >> 21) & 0x1F) << 5) | (hcs2 >> 27);
    if nscratch > 0 {
        let n = (nscratch as usize).min(MAX_SCRATCH);
        for i in 0..n {
            w64(at(SCRATCH_ARR_OFF) + i * 8, at(SCRATCH_OFF + i * 4096) as u64);
        }
        w64(at(DCBAA_OFF), at(SCRATCH_ARR_OFF) as u64);
        puts(", ");
        put_dec(n as u32);
        puts(" scratch pages");
    }
    barrier();
    wr(x.op + USBCMD, rd(x.op + USBCMD) | CMD_RS);
    let t0 = time::uptime_ms_raw();
    while rd(x.op + USBSTS) & STS_HCH != 0 {
        if time::uptime_ms_raw().saturating_sub(t0) > 100 {
            puts(": did not start\n");
            return false;
        }
    }
    // port power
    for p in 0..x.ports as usize {
        let a = x.op + PORTSC + p * 0x10;
        let v = r32(a);
        if v & PORT_PP == 0 {
            w32(a, (v & !PORT_RW1C) | PORT_PP);
        }
    }
    x.up = true;
    puts(": running (USB 2 speeds; SuperSpeed waits for the USBDP PHY)\n");
    time::delay_ms(20);
    true
}
