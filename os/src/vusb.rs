//! USB for HOM3 Linux in its window.
//!
//! HOM3OS keeps the real controllers and its own USB stack; HOM3 Linux never
//! touches either. A device the user hands over (BOOT > USB, `vm usb give`)
//! is let go by HOM3OS, addressed again and left unconfigured (usb.rs
//! KIND_GIVEN); from then on HOM3 Linux's own, stock drivers use it: its
//! kernel's USB/IP client (vhci-hcd) shows the device on a virtual host
//! controller at its true speed, and a small helper of HOM3 Linux's
//! (hom3-usb, installed by its setup) passes each transfer its kernel wants
//! to HOM3OS over one byte stream (vcon.rs, /dev/virtio-ports/hom3.usb).
//! HOM3OS carries the transfer out on the real device and sends the result
//! back. Hubs are never handed over; a device plugged in is HOM3OS's first.
//!
//! What crosses the stream is HOM3's own framing, not USB/IP's: the helper
//! translates, so HOM3OS reads nothing but a fixed 16-byte header and a
//! bounded payload, and a frame it cannot follow closes the link.
//!
//!   byte 0 type, 1 port (0..3), 2 endpoint address, 3 flags,
//!   4..8 seq, 8..12 payload length, 12..16 value        (little-endian)
//!
//!   from HOM3 Linux:  HELLO                     the helper is up
//!                     CTRL  seq, setup[8]+data  a control transfer
//!                     OUT   seq, ep, data       bulk/interrupt OUT (flags: more pieces follow; a zero-length packet after a full last one)
//!                     IN    seq, ep, value=len  bulk/interrupt IN wanted
//!                     UNLINK seq                that IN is not wanted any more
//!                     GONE  port                its side of a device closed
//!   to HOM3 Linux:    ATTACH port, value=speed, vendor:product
//!                     DETACH port
//!                     DATA  seq, bytes          a piece of an IN transfer
//!                     DONE  seq, value=status   0 or a negative errno
//!                     UNLINKED seq, value       1 it was waiting and is cancelled, 0 it was not
//!
//! Control and OUT transfers are carried out as they arrive. IN transfers
//! wait, endpoint by endpoint, in the order asked; HOM3OS keeps one real IN
//! transfer queued per endpoint and never waits on it (a network adapter may
//! stay silent for minutes).
//!
//! Its buffers and records live at 0xAE00_0000 (proc.rs's map), outside
//! HOM3OS's own data, and no program can reach them.

use crate::{put_dec, puts, sched, usb, vcon, xhci};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

const BASE: usize = 0xAE00_0000;
const RX_AT: usize = BASE; // frames from HOM3 Linux being put together
const RX_CAP: usize = 0x2_0000;
const TX_AT: usize = BASE + 0x2_0000; // frames for HOM3 Linux it has not taken yet
const TX_CAP: usize = 0x2_0000;
const SCRATCH_AT: usize = BASE + 0x4_0000; // one transfer's bytes
const SCRATCH_CAP: usize = 0x1_0000;
const STATE_AT: usize = BASE + 0x8_0000; // the device records
pub const REGION_END: usize = BASE + 0x10_0000;
// the areas above stand in that megabyte, in order and without overlap (proc.rs maps exactly it)
const _: () = assert!(TX_AT + TX_CAP <= SCRATCH_AT && SCRATCH_AT + SCRATCH_CAP <= STATE_AT && STATE_AT < REGION_END);

pub const MAXD: usize = 4;
const NEP: usize = 6;
const EPQ: usize = 64;
const CFG_MAX: usize = 1024;
pub const HDR: usize = 16;
/// The longest payload: one piece of OUT data, or a setup packet and its data.
pub const PAYLOAD_MAX: usize = xhci::RAW_OUT_MAX + 8;
const CTRL_MAX: usize = 4096;
/// Room kept in the outgoing buffer before a request is read (its answer
/// must fit) and before a finished IN transfer is collected.
const REPLY_ROOM: usize = CTRL_MAX + 2 * HDR;
const IN_ROOM: usize = xhci::RAW_BUF_SZ + 2 * HDR;
/// and before a kept transfer is shared out among the requests that wait
const HELD_ROOM: usize = IN_ROOM + 2 * HDR * EPQ;

pub const T_HELLO: u8 = 1;
pub const T_CTRL: u8 = 2;
pub const T_OUT: u8 = 3;
pub const T_IN: u8 = 4;
pub const T_UNLINK: u8 = 5;
pub const T_GONE: u8 = 6;
pub const T_ATTACH: u8 = 16;
pub const T_DETACH: u8 = 17;
pub const T_DATA: u8 = 18;
pub const T_DONE: u8 = 19;
pub const T_UNLINKED: u8 = 20;
const F_MORE: u8 = 1;
const F_ZLP: u8 = 2;
const ENODEV: i32 = -19;
const EINVAL: i32 = -22;
const ENOMEM: i32 = -12;
const EPROTO: i32 = -71;

#[derive(Clone, Copy)]
struct Req {
    seq: u32,
    len: u32,
    got: u32,
}
const R0: Req = Req { seq: 0, len: 0, got: 0 };

#[derive(Clone, Copy)]
struct InEp {
    live: bool,
    ep: u8,
    ring_ok: bool,
    ring: usize,
    asked: u32,
    /// a finished transfer nobody waited for (its request was unlinked):
    /// kept in the endpoint's own buffer for the next request, `held_off`
    /// bytes of its `held_len` already passed on
    held: bool,
    held_short: bool,
    held_len: u32,
    held_off: u32,
    n: usize,
    q: [Req; EPQ],
}
const E0: InEp = InEp { live: false, ep: 0, ring_ok: false, ring: 0, asked: 0, held: false, held_short: false, held_len: 0, held_off: 0, n: 0, q: [R0; EPQ] };

struct Vd {
    live: bool,
    tag: u32,
    dev: usize,
    told: bool,
    cfg_n: usize,
    cfg: [u8; CFG_MAX],
    eps: [InEp; NEP],
    /// an OUT transfer in pieces that already failed: its later pieces are skipped
    bad_seq: u32,
    bad_err: i32,
}

struct St {
    rx_n: usize,
    tx_n: usize,
}
static mut ST: St = St { rx_n: 0, tx_n: 0 };

/// One entry per port of HOM3 Linux's: 0 free, else (generation << 8) | (the
/// device's record in usb.rs + 1). Written on the main loop (a device given,
/// taken, unplugged), followed by the thread.
static SLOT: [AtomicU32; MAXD] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
static GEN: AtomicU32 = AtomicU32::new(0);
/// HOM3 Linux's helper said hello in this guest's life.
static HELPER: AtomicBool = AtomicBool::new(false);
static WORKER: AtomicBool = AtomicBool::new(false);
static WAKE: AtomicBool = AtomicBool::new(false);
/// The link was closed over a frame that is not the protocol.
static BROKEN: AtomicBool = AtomicBool::new(false);
/// The helper lost its side of these ports: the main loop takes them back.
static TAKE: AtomicU32 = AtomicU32::new(0);
static CARRIED: AtomicUsize = AtomicUsize::new(0);

fn st() -> &'static mut St {
    unsafe { &mut *core::ptr::addr_of_mut!(ST) }
}
fn rx() -> &'static mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(RX_AT as *mut u8, RX_CAP) }
}
fn tx() -> &'static mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(TX_AT as *mut u8, TX_CAP) }
}
fn scratch() -> &'static mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(SCRATCH_AT as *mut u8, SCRATCH_CAP) }
}
fn vds() -> &'static mut [Vd; MAXD] {
    unsafe { &mut *(STATE_AT as *mut [Vd; MAXD]) }
}
fn clear(vd: &mut Vd) {
    vd.live = false;
    vd.tag = 0;
    vd.dev = 0;
    vd.told = false;
    vd.cfg_n = 0;
    vd.eps = [E0; NEP];
    vd.bad_seq = 0;
    vd.bad_err = 0;
}
fn chan() -> u64 {
    core::ptr::addr_of!(WAKE) as u64
}
/// HOM3 Linux notified the link, or a device changed hands: the thread looks now.
pub fn wake() {
    WAKE.store(true, Ordering::Release);
    sched::wake(chan(), 1);
}

// ---------------------------------------------------------------- the main loop's side
/// usb.rs addressed a device for HOM3 Linux: a port of its own for it.
pub fn arrived(dev: usize) {
    let tag = (GEN.fetch_add(1, Ordering::Relaxed).wrapping_add(1) << 8) | (dev as u32 + 1);
    for s in SLOT.iter() {
        if s.compare_exchange(0, tag, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            wake();
            return;
        }
    }
    puts("    vusb: HOM3 Linux already has four devices: this one waits (take one back first)\n");
}
/// usb.rs let go of a handed-over device (taken back, or unplugged).
pub fn gone(dev: usize) {
    for s in SLOT.iter() {
        let v = s.load(Ordering::Acquire);
        if v != 0 && (v & 0xFF) as usize == dev + 1 {
            s.store(0, Ordering::Release);
        }
    }
    wake();
}
/// HOM3 Linux's helper is up: devices can be handed over.
pub fn helper_up() -> bool {
    crate::hv::running() && HELPER.load(Ordering::Acquire) && vcon::open()
}
/// How many devices HOM3 Linux has now.
pub fn held() -> usize {
    SLOT.iter().filter(|s| s.load(Ordering::Acquire) != 0).count()
}

/// The main loop, every pass: devices come back to HOM3OS when HOM3 Linux
/// has stopped, when its helper closed its side of one, or when the link
/// was closed.
pub fn tick() {
    let ended = !crate::hv::running() && !crate::hv::loading();
    if ended {
        HELPER.store(false, Ordering::Release);
    }
    if (ended || BROKEN.swap(false, Ordering::AcqRel)) && usb::take_all() > 0 {
        puts("    vusb: HOM3 Linux's USB devices are HOM3OS's again\n");
    }
    let mut take = TAKE.swap(0, Ordering::AcqRel);
    while take != 0 {
        let port = take.trailing_zeros() as usize;
        take &= take - 1;
        let v = SLOT[port.min(MAXD - 1)].load(Ordering::Acquire);
        if v != 0 {
            if let Some((hub, p)) = usb::raw_where((v & 0xFF) as usize - 1) {
                usb::take(hub, p);
            }
        }
    }
}

pub fn kind_name(kind: u8) -> &'static str {
    match kind {
        usb::KIND_KEYBOARD => "keyboard",
        usb::KIND_MOUSE => "mouse",
        usb::KIND_STORAGE => "storage",
        usb::KIND_SERIAL => "serial",
        _ => "device",
    }
}

/// `vm usb`: what can change hands, numbered.
pub fn say() {
    let mut c = [usb::NO_CAND; 8];
    let n = usb::candidates(&mut c);
    if !xhci::raw_possible() {
        puts("vm usb: the USB 3.0 controller is not up here: nothing can be handed over\n");
        return;
    }
    if n == 0 {
        puts("vm usb: nothing on the blue port or its hub (a device on a black port stays HOM3OS's: plug it into the blue port's hub)\n");
    }
    for (i, d) in c[..n].iter().enumerate() {
        puts("  ");
        put_dec(i as u32 + 1);
        puts(": ");
        puts(if d.given { "HOM3 Linux's" } else { kind_name(d.kind) });
        puts(" ");
        for v in [d.vid, d.pid] {
            crate::put_hex8((v >> 8) as u8);
            crate::put_hex8(v as u8);
            if v == d.vid {
                puts(":");
            }
        }
        puts(if d.given { "  (vm usb take " } else { "  HOM3OS's  (vm usb give " });
        put_dec(i as u32 + 1);
        puts(")\n");
    }
    if !helper_up() {
        puts(if !crate::hv::running() {
            "  HOM3 Linux's USB link is not open: it is not running (BOOT > HOM3 Linux in a window)\n"
        } else if !crate::hv::usb_kernel() {
            "  HOM3 Linux's USB link is not open: its kernel was built without USB in the window\n"
        } else {
            "  HOM3 Linux's USB link is not open: its kernel has it, its helper is not up yet (it starts with HOM3 Linux once its setup has run; `vm` shows its console)\n"
        });
    }
}

/// Device `n` (as `vm usb` numbers them) changes hands. What happened, in words.
pub fn toggle(n: usize, give: Option<bool>) -> &'static str {
    let mut c = [usb::NO_CAND; 8];
    let cnt = usb::candidates(&mut c);
    if n == 0 || n > cnt {
        return "no such device (vm usb lists them)";
    }
    let d = c[n - 1];
    let give = give.unwrap_or(!d.given);
    if give == d.given {
        return if give { "it is HOM3 Linux's already" } else { "it is HOM3OS's already" };
    }
    if !give {
        usb::take(d.hub, d.port);
        return "taken back: HOM3OS sets it up again";
    }
    if !helper_up() {
        return if !crate::hv::running() {
            "HOM3 Linux is not running (BOOT > HOM3 Linux in a window)"
        } else if !crate::hv::usb_kernel() {
            "HOM3 Linux's kernel was built without USB in the window"
        } else {
            "HOM3 Linux's USB helper is not up yet (it starts with HOM3 Linux once its setup has run)"
        };
    }
    if held() >= MAXD {
        return "HOM3 Linux has four devices already";
    }
    if usb::give(d.hub, d.port) {
        "handed to HOM3 Linux: its own drivers take it from here"
    } else {
        "it cannot be handed over"
    }
}

/// `vm info`: the USB line.
pub fn info() {
    puts("  usb: link ");
    puts(if vcon::open() { "open" } else { "closed" });
    puts(if HELPER.load(Ordering::Acquire) { ", its helper up, " } else { ", no helper yet, " });
    put_dec(held() as u32);
    puts(" device(s) HOM3 Linux's, ");
    put_dec(CARRIED.load(Ordering::Relaxed) as u32);
    puts(" transfers carried\n");
}

// ---------------------------------------------------------------- frames out
fn tx_room() -> usize {
    TX_CAP - st().tx_n
}
/// One frame for HOM3 Linux, queued. False (and nothing queued) without room.
fn push(ty: u8, port: u8, ep: u8, seq: u32, value: i32, payload: &[u8]) -> bool {
    let s = st();
    if TX_CAP - s.tx_n < HDR + payload.len() {
        return false;
    }
    let t = tx();
    let o = s.tx_n;
    t[o] = ty;
    t[o + 1] = port;
    t[o + 2] = ep;
    t[o + 3] = 0;
    t[o + 4..o + 8].copy_from_slice(&seq.to_le_bytes());
    t[o + 8..o + 12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    t[o + 12..o + 16].copy_from_slice(&value.to_le_bytes());
    t[o + HDR..o + HDR + payload.len()].copy_from_slice(payload);
    s.tx_n = o + HDR + payload.len();
    true
}
fn done(port: u8, seq: u32, status: i32) {
    CARRIED.fetch_add(1, Ordering::Relaxed);
    let _ = push(T_DONE, port, 0, seq, status, &[]);
}
fn tx_flush() -> bool {
    let s = st();
    if s.tx_n == 0 {
        return false;
    }
    let w = vcon::write(&tx()[..s.tx_n]);
    if w > 0 {
        tx().copy_within(w..s.tx_n, 0);
        s.tx_n -= w;
    }
    w > 0
}

// ---------------------------------------------------------------- descriptors
/// (kind, max packet, interval) of endpoint `ep` in a configuration descriptor.
pub fn ep_desc(cfg: &[u8], ep: u8) -> Option<(u8, u16, u8)> {
    let mut i = 0usize;
    while i + 2 <= cfg.len() {
        let len = cfg[i] as usize;
        if len < 2 || i + len > cfg.len() {
            break;
        }
        if cfg[i + 1] == 5 && len >= 7 && cfg[i + 2] == ep {
            let mps = u16::from_le_bytes([cfg[i + 4], cfg[i + 5]]) & 0x7FF;
            return Some((cfg[i + 3] & 3, mps, cfg[i + 6]));
        }
        i += len;
    }
    None
}
/// The endpoint addresses under interface `iface` (any alternate setting).
pub fn iface_eps(cfg: &[u8], iface: u8, out: &mut [u8; 16]) -> usize {
    let (mut i, mut n, mut cur) = (0usize, 0usize, 0xFFu8);
    while i + 2 <= cfg.len() {
        let len = cfg[i] as usize;
        if len < 2 || i + len > cfg.len() {
            break;
        }
        if cfg[i + 1] == 4 && len >= 9 {
            cur = cfg[i + 2];
        } else if cfg[i + 1] == 5 && len >= 7 && cur == iface && n < out.len() && !out[..n].contains(&cfg[i + 2]) {
            out[n] = cfg[i + 2];
            n += 1;
        }
        i += len;
    }
    n
}
fn load_cfg(vd: &mut Vd, value: u8) {
    vd.cfg_n = 0;
    if value == 0 {
        return;
    }
    for idx in 0..8u8 {
        let mut nine = [0u8; 9];
        let setup = [0x80, 6, idx, 2, 0, 0, 9, 0];
        match usb::raw_control(vd.dev, &setup, &mut nine, false) {
            Ok(n) if n >= 9 => {}
            _ => return,
        }
        let total = (u16::from_le_bytes([nine[2], nine[3]]) as usize).min(CFG_MAX);
        let setup = [0x80, 6, idx, 2, 0, 0, total as u8, (total >> 8) as u8];
        let got = usb::raw_control(vd.dev, &setup, &mut vd.cfg[..total], false).unwrap_or(0);
        if got >= 9 && vd.cfg[5] == value {
            vd.cfg_n = got;
            return;
        }
    }
}
/// An endpoint made new: its ring goes; what waits on it stays and is asked for again.
fn forget_ep(vd: &mut Vd, ep: u8) {
    for e in vd.eps.iter_mut() {
        if e.live && e.ep == ep {
            e.ring_ok = false;
            e.asked = 0;
            e.held = false;
        }
    }
}

// ---------------------------------------------------------------- frames in
fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn ctrl(port: u8, seq: u32, off: usize, len: usize) {
    let vd = &mut vds()[port as usize];
    if len < 8 {
        return done(port, seq, EINVAL);
    }
    let mut setup = [0u8; 8];
    setup.copy_from_slice(&rx()[off..off + 8]);
    let wlen = u16::from_le_bytes([setup[6], setup[7]]) as usize;
    if setup[0] & 0x80 != 0 {
        let n = wlen.min(CTRL_MAX);
        match usb::raw_control(vd.dev, &setup, &mut scratch()[..n], false) {
            Ok(got) => {
                if got > 0 {
                    let _ = push(T_DATA, port, 0, seq, 0, &scratch()[..got.min(n)]);
                }
                done(port, seq, 0);
            }
            Err(e) => done(port, seq, e),
        }
        return;
    }
    if wlen > CTRL_MAX || len != 8 + wlen {
        return done(port, seq, EINVAL);
    }
    scratch()[..wlen].copy_from_slice(&rx()[off + 8..off + 8 + wlen]);
    match usb::raw_control(vd.dev, &setup, &mut scratch()[..wlen], true) {
        Ok(_) => {
            // the three requests that put endpoints' data toggles back to zero
            // on the device: HOM3OS's side of those endpoints starts new too
            match (setup[0], setup[1]) {
                (0x00, 9) => {
                    usb::raw_reset_eps(vd.dev);
                    for e in vd.eps.iter_mut() {
                        e.ring_ok = false;
                        e.asked = 0;
                        e.held = false;
                    }
                    load_cfg(vd, setup[2]);
                }
                (0x01, 11) => {
                    let mut eps = [0u8; 16];
                    let n = iface_eps(&vd.cfg[..vd.cfg_n], setup[4], &mut eps);
                    for &ep in eps[..n].iter() {
                        usb::raw_reset_ep(vd.dev, ep);
                        forget_ep(vd, ep);
                    }
                }
                (0x02, 1) if setup[2] == 0 && setup[3] == 0 => {
                    usb::raw_reset_ep(vd.dev, setup[4]);
                    forget_ep(vd, setup[4]);
                }
                _ => {}
            }
            done(port, seq, 0);
        }
        Err(e) => done(port, seq, e),
    }
}

fn out(port: u8, ep: u8, flags: u8, seq: u32, off: usize, len: usize) {
    let vd = &mut vds()[port as usize];
    let last = flags & F_MORE == 0;
    if vd.bad_err != 0 && vd.bad_seq == seq {
        // a later piece of a transfer that already failed
        if last {
            let e = vd.bad_err;
            vd.bad_err = 0;
            done(port, seq, e);
        }
        return;
    }
    let fail = |vd: &mut Vd, e: i32| {
        if last {
            done(port, seq, e);
        } else {
            vd.bad_seq = seq;
            vd.bad_err = e;
        }
    };
    if ep & 0x80 != 0 || ep & 0xF == 0 || len > xhci::RAW_OUT_MAX {
        return fail(vd, EINVAL);
    }
    let (kind, mps, interval) = match ep_desc(&vd.cfg[..vd.cfg_n], ep) {
        Some(d) if d.0 >= 2 => d,
        _ => return fail(vd, EPROTO), // no such endpoint in its configuration, or an isochronous one
    };
    let ring = match usb::raw_ep(vd.dev, ep, kind, mps, interval) {
        Some(r) => r,
        None => return fail(vd, ENOMEM),
    };
    match usb::raw_out(ring, &rx()[off..off + len]) {
        Ok(_) => {
            if last {
                if flags & F_ZLP != 0 && len > 0 && mps > 0 && len % mps as usize == 0 {
                    let _ = usb::raw_out(ring, &[]);
                }
                done(port, seq, 0);
            }
        }
        Err(e) => fail(vd, e),
    }
}

fn in_wanted(port: u8, ep: u8, seq: u32, want: u32) {
    let vd = &mut vds()[port as usize];
    if ep & 0x80 == 0 || ep & 0xF == 0 {
        return done(port, seq, EINVAL);
    }
    if want == 0 {
        return done(port, seq, 0);
    }
    let i = match vd.eps.iter().position(|e| e.live && e.ep == ep) {
        Some(i) => i,
        None => match vd.eps.iter().position(|e| !e.live) {
            Some(i) => {
                vd.eps[i] = E0;
                vd.eps[i].live = true;
                vd.eps[i].ep = ep;
                i
            }
            None => return done(port, seq, ENOMEM),
        },
    };
    let e = &mut vd.eps[i];
    if e.n >= EPQ {
        return done(port, seq, ENOMEM);
    }
    e.q[e.n] = Req { seq, len: want.min(1 << 20), got: 0 };
    e.n += 1;
}

fn pop(e: &mut InEp) {
    for k in 1..e.n {
        e.q[k - 1] = e.q[k];
    }
    e.n -= 1;
}

fn unlink(port: u8, target: u32) {
    let vd = &mut vds()[port as usize];
    for e in vd.eps.iter_mut() {
        if !e.live {
            continue;
        }
        if let Some(k) = e.q[..e.n].iter().position(|r| r.seq == target) {
            for j in k + 1..e.n {
                e.q[j - 1] = e.q[j];
            }
            e.n -= 1;
            let _ = push(T_UNLINKED, port, 0, target, 1, &[]);
            return;
        }
    }
    let _ = push(T_UNLINKED, port, 0, target, 0, &[]);
}

/// One whole frame from HOM3 Linux. False when it is not the protocol.
fn handle(ty: u8, port: u8, ep: u8, flags: u8, seq: u32, value: u32, off: usize, len: usize) -> bool {
    if ty == T_HELLO {
        HELPER.store(true, Ordering::Release);
        for vd in vds().iter_mut() {
            vd.told = false; // each device it has is announced (again)
        }
        return true;
    }
    if !matches!(ty, T_CTRL | T_OUT | T_IN | T_UNLINK | T_GONE) || port as usize >= MAXD {
        return false;
    }
    if ty == T_GONE {
        TAKE.fetch_or(1 << port, Ordering::AcqRel);
        return true;
    }
    if !vds()[port as usize].live {
        if ty == T_UNLINK {
            let _ = push(T_UNLINKED, port, 0, seq, 0, &[]);
        } else if ty != T_OUT || flags & F_MORE == 0 {
            done(port, seq, ENODEV);
        }
        return true;
    }
    match ty {
        T_CTRL => ctrl(port, seq, off, len),
        T_OUT => out(port, ep, flags, seq, off, len),
        T_IN => in_wanted(port, ep, seq, value),
        _ => unlink(port, seq),
    }
    true
}

/// The whole frames in the incoming buffer, while there is room to answer.
fn frames() -> bool {
    let mut used = 0usize;
    let mut any = false;
    loop {
        let have = st().rx_n - used;
        if have < HDR || tx_room() < REPLY_ROOM {
            break;
        }
        let (ty, port, ep, flags, seq, len, value) = {
            let h = &rx()[used..used + HDR];
            (h[0], h[1], h[2], h[3], le32(&h[4..8]), le32(&h[8..12]) as usize, le32(&h[12..16]))
        };
        if len > PAYLOAD_MAX {
            used = st().rx_n;
            broken();
            break;
        }
        if have < HDR + len {
            break;
        }
        if !handle(ty, port, ep, flags, seq, value, used + HDR, len) {
            used = st().rx_n;
            broken();
            break;
        }
        used += HDR + len;
        any = true;
    }
    if used > 0 {
        let n = st().rx_n;
        rx().copy_within(used..n, 0);
        st().rx_n = n - used;
    }
    any
}

fn broken() {
    if !BROKEN.swap(true, Ordering::AcqRel) {
        puts("\n    vusb: HOM3 Linux sent something that is not its USB helper's protocol: the link is closed until HOM3 Linux restarts; its devices come back to HOM3OS\n");
    }
    HELPER.store(false, Ordering::Release);
}

// ---------------------------------------------------------------- the devices' side
/// Ports follow what the main loop gave and took: DETACH for one that left,
/// a fresh record and ATTACH for one that came.
fn follow() -> bool {
    let mut any = false;
    for (i, vd) in vds().iter_mut().enumerate() {
        let tag = SLOT[i].load(Ordering::Acquire);
        if vd.live && vd.tag != tag {
            if vd.told && !push(T_DETACH, i as u8, 0, 0, 0, &[]) {
                continue; // no room to say so yet: next pass
            }
            clear(vd);
            any = true;
        }
        if !vd.live && tag != 0 {
            clear(vd);
            vd.live = true;
            vd.tag = tag;
            vd.dev = (tag & 0xFF) as usize - 1;
            any = true;
        }
        if vd.live && !vd.told && HELPER.load(Ordering::Acquire) && vcon::open() {
            if let Some((speed, vid, pid)) = usb::raw_info(vd.dev) {
                let id = [vid as u8, (vid >> 8) as u8, pid as u8, (pid >> 8) as u8];
                if push(T_ATTACH, i as u8, 0, 0, speed as i32, &id) {
                    vd.told = true;
                    any = true;
                }
            }
        }
    }
    any
}

/// A finished IN transfer: its bytes go to the request at the head of its
/// endpoint's line, which is done when it has all it asked for or the
/// device sent less than was asked of it.
fn collected(ring: usize, code: u32, n: usize) {
    for (i, vd) in vds().iter_mut().enumerate() {
        if !vd.live {
            continue;
        }
        let e = match vd.eps.iter_mut().find(|e| e.live && e.ring_ok && e.ring == ring) {
            Some(e) => e,
            None => continue,
        };
        let asked = e.asked as usize;
        e.asked = 0;
        if code != xhci::CC_SUCCESS && code != xhci::CC_SHORT {
            // a stall or a bus error leaves the endpoint halted in the controller: back in service
            let (slot, dci) = xhci::ring_ids(ring);
            xhci::recover(slot, dci);
            if e.n > 0 {
                done(i as u8, e.q[0].seq, usb::raw_errno(code));
                pop(e);
            }
            return;
        }
        let n = n.min(asked).min(SCRATCH_CAP);
        if e.n == 0 {
            // nobody waits any more (its request was unlinked): the transfer
            // stays in the endpoint's buffer for the next request, as the
            // device itself would have kept it had nobody been asking
            e.held = true;
            e.held_short = n < asked;
            e.held_len = n as u32;
            e.held_off = 0;
            return;
        }
        if n > 0 {
            xhci::raw_in_data(ring, &mut scratch()[..n]);
            let _ = push(T_DATA, i as u8, e.ep, e.q[0].seq, 0, &scratch()[..n]);
            e.q[0].got += n as u32;
        }
        if e.q[0].got >= e.q[0].len || n < asked {
            done(i as u8, e.q[0].seq, 0);
            pop(e);
        }
        return;
    }
}

/// A kept transfer shared out, in order, among the requests that came
/// after it: each takes what it asked for; one that wants more than was
/// kept waits for the device unless the kept transfer had ended short.
fn held_out(port: u8, e: &mut InEp) {
    let total = (e.held_len as usize).min(SCRATCH_CAP);
    if total > 0 {
        xhci::raw_in_data(e.ring, &mut scratch()[..total]);
    }
    while e.held && e.n > 0 {
        let o = (e.held_off as usize).min(total);
        let take = (total - o).min((e.q[0].len - e.q[0].got) as usize);
        if take > 0 {
            let _ = push(T_DATA, port, e.ep, e.q[0].seq, 0, &scratch()[o..o + take]);
            e.q[0].got += take as u32;
            e.held_off += take as u32;
        }
        let spent = e.held_off as usize >= total;
        if spent {
            e.held = false;
        }
        if e.q[0].got >= e.q[0].len || (spent && e.held_short) {
            done(port, e.q[0].seq, 0);
            pop(e);
        } else {
            break; // it wants more than was kept: the device is asked for the rest
        }
    }
}

/// Every endpoint with a request waiting has one real IN transfer queued.
fn arm() -> bool {
    let mut any = false;
    for (i, vd) in vds().iter_mut().enumerate() {
        if !vd.live {
            continue;
        }
        for k in 0..NEP {
            if !vd.eps[k].live || vd.eps[k].n == 0 {
                continue;
            }
            if vd.eps[k].held {
                if tx_room() < HELD_ROOM {
                    continue;
                }
                held_out(i as u8, &mut vd.eps[k]);
                any = true;
                if vd.eps[k].n == 0 || vd.eps[k].held {
                    continue;
                }
            }
            if !vd.eps[k].ring_ok {
                let ep = vd.eps[k].ep;
                let ring = match ep_desc(&vd.cfg[..vd.cfg_n], ep) {
                    Some((kind, mps, interval)) if kind >= 2 => usb::raw_ep(vd.dev, ep, kind, mps, interval),
                    _ => None,
                };
                match ring {
                    Some(r) => {
                        vd.eps[k].ring = r;
                        vd.eps[k].ring_ok = true;
                    }
                    None => {
                        // no such endpoint, or no room for it: what waits on it fails
                        if tx_room() < 2 * HDR {
                            continue;
                        }
                        done(i as u8, vd.eps[k].q[0].seq, EPROTO);
                        pop(&mut vd.eps[k]);
                        any = true;
                        continue;
                    }
                }
            }
            let e = &mut vd.eps[k];
            if e.asked == 0 && !xhci::raw_armed(e.ring) {
                let want = ((e.q[0].len - e.q[0].got) as usize).min(xhci::RAW_BUF_SZ);
                if xhci::raw_in_arm(e.ring, want) {
                    e.asked = want as u32;
                    any = true;
                }
            }
        }
    }
    any
}

fn waiting() -> bool {
    vds().iter().any(|vd| vd.live && vd.eps.iter().any(|e| e.live && e.n > 0))
}

// ---------------------------------------------------------------- the thread
/// At a guest's start (hv.rs): the USB thread, if there is none yet.
pub fn start_worker() {
    if WORKER.swap(true, Ordering::AcqRel) {
        return;
    }
    match sched::spawn("vusb", 1, worker) {
        Some(slot) => {
            sched::set_affinity(slot, 0b1110); // cores 1-3: core 0's loop stays free
        }
        None => {
            WORKER.store(false, Ordering::Release);
            puts("vm: no kernel thread free for HOM3 Linux's USB: no device can be handed over this time\n");
        }
    }
}

extern "C" fn worker() {
    for vd in vds().iter_mut() {
        clear(vd);
    }
    st().rx_n = 0;
    st().tx_n = 0;
    BROKEN.store(false, Ordering::Release);
    HELPER.store(false, Ordering::Release);
    let mut idle_ms = 0u64;
    let mut hot_until = 0u64;
    let mut was_open = false;
    loop {
        WAKE.store(false, Ordering::Release);
        if !crate::hv::running() && !crate::hv::loading() {
            idle_ms += 20;
            if idle_ms >= 2000 {
                break; // the guest is gone: the thread ends; the next start makes another
            }
            let _ = sched::block(chan(), Some(20));
            continue;
        }
        idle_ms = 0;
        vcon::step();
        let open = vcon::open();
        if was_open && !open {
            // its helper closed the port (or HOM3 Linux restarted its driver):
            // nothing half-said survives; a new hello announces the devices again
            HELPER.store(false, Ordering::Release);
            st().rx_n = 0;
            st().tx_n = 0;
            for vd in vds().iter_mut() {
                vd.told = false;
                vd.eps = [E0; NEP];
                vd.bad_err = 0;
            }
        }
        was_open = open;
        let mut busy = follow();
        if open && !BROKEN.load(Ordering::Acquire) {
            // what HOM3 Linux sent, chain by chain, then frame by frame
            loop {
                let n = st().rx_n;
                match vcon::read_into(&mut rx()[n..]) {
                    Some(got) => {
                        st().rx_n = n + got;
                        busy = true;
                    }
                    None => break,
                }
                busy |= frames();
            }
            busy |= frames();
            // what its devices sent, while there is room to pass it on. Only
            // with the USB 3.0 controller up: a board without one (the
            // Forlinx) has handed nothing over, and its rings are not there
            // to read (xhci.rs answers "nothing" then; this spares the call)
            while xhci::raw_possible() && tx_room() >= IN_ROOM {
                match xhci::raw_event() {
                    Some((ring, code, n)) => {
                        collected(ring, code, n);
                        busy = true;
                    }
                    None => break,
                }
            }
            busy |= arm();
            busy |= tx_flush();
        } else if open {
            // a closed link: what arrives is taken and dropped
            st().rx_n = 0;
            st().tx_n = 0;
            while vcon::read_into(&mut rx()[..vcon::CHAIN_MAX]).is_some() {}
        }
        vcon::flush_irq();
        let now = crate::time::uptime_ms_raw();
        if busy {
            hot_until = now + 3;
            continue;
        }
        if now < hot_until && waiting() {
            core::hint::spin_loop(); // an answer is likely within the millisecond: look again at once
            continue;
        }
        // a notify from HOM3 Linux wakes it at once; while its devices owe an
        // answer it looks every tick, else it sleeps until something happens
        let _ = sched::block(chan(), Some(if waiting() { 1 } else { 20 }));
    }
    WORKER.store(false, Ordering::Release);
}
