//! A disk for the guest: the whole card as a virtio block
//! device on virtio-mmio (version 2) at 0x0a000000, interrupt SPI 2 (INTID
//! 34). The guest finds the card's partitions on it (its root by UUID, as the
//! boot menu's command line names it) and runs the real HOM3 Linux system.
//!
//! The guest's queue notify (a trapped write on core 7) only sets a flag. Core
//! 0 moves the sectors through the card driver in its main loop (`tick`), the
//! way the overlay saves go, then marks the interrupt pending and kicks core
//! 7, where the virtual GIC offers it (hv.rs `sync`). Guest buffers are
//! reached through HOM3OS's own mapping of the guest's memory (both cacheable,
//! so copies by the CPU are coherent; the node says dma-coherent).
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::sd::{self, Card};

pub const IPA: u64 = 0x0A00_0000;
pub const SIZE: u64 = 0x200;
pub const INTID: u32 = 34;
const QNUM_MAX: u32 = 128;
const MAX_CHAIN: usize = 64;
/// Buffers one request may carry (VIRTIO_BLK_F_SEG_MAX): the chain's other two
/// descriptors are its header and its status. With one buffer a request (the
/// default without it) the guest's pages, rarely next to each other in its RAM,
/// made 33,000 reads of 19 KiB on average for one start, each its own card
/// call; the card's own time per call, not the data, took most of it.
pub const SEG_MAX: u32 = (MAX_CHAIN - 2) as u32;
/// One card transfer for the guest's disk: up to 256 blocks (128 KiB, the
/// card driver's most per call) taken from or spread over all of a request's
/// buffers at once. At a place of its own in proc.rs's map, outside .bss
/// (the kernel's data must not grow: the framebuffers follow it).
const XFER: usize = 0xAE40_0000;
pub const XFER_BLOCKS: usize = 256;

fn xfer() -> &'static mut [u32] {
    unsafe { core::slice::from_raw_parts_mut(XFER as *mut u32, XFER_BLOCKS * 128) }
}
const PER_TICK: usize = 8; // requests per main-loop pass: the loop stays responsive

/// The guest's memory as HOM3OS sees it (hv.rs's layout).
const GUEST_PA: u64 = 0xC040_0000;
const GUEST_IPA: u64 = 0x4000_0000;
const GUEST_SIZE: u64 = 0x2000_0000;

struct Vb {
    status: u32,
    dev_feat_sel: u32,
    drv_feat: [u32; 2],
    drv_feat_sel: u32,
    qsel: u32,
    qnum: u32,
    qready: u32,
    desc: u64,
    avail: u64,
    used: u64,
    last_avail: u16,
    capacity: u64, // in 512-byte sectors
}

const VB0: Vb = Vb {
    status: 0,
    dev_feat_sel: 0,
    drv_feat: [0; 2],
    drv_feat_sel: 0,
    qsel: 0,
    qnum: 0,
    qready: 0,
    desc: 0,
    avail: 0,
    used: 0,
    last_avail: 0,
    capacity: 0,
};
static mut VB: Vb = VB0;
static KICK: AtomicBool = AtomicBool::new(false);
static IRQ: AtomicBool = AtomicBool::new(false);
static ISR: AtomicU32 = AtomicU32::new(0);
static REQS: AtomicU32 = AtomicU32::new(0);
/// When the guest last wrote to its disk (uptime, ms): hv.rs's stop waits
/// for its writes to go quiet between its steps.
static LAST_WRITE_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn last_write_ms() -> u64 {
    LAST_WRITE_MS.load(Ordering::Relaxed)
}
static ERRS: AtomicU32 = AtomicU32::new(0);
// This start's traffic (zeroed by `reset`): requests served, sectors read
// and written, and the time spent serving them (the counter's ticks). Said
// with the login (hv.rs): whether the guest's start waits on its disk.
static T_REQS: AtomicU32 = AtomicU32::new(0);
static T_RD: AtomicU64 = AtomicU64::new(0);
static T_RDN: AtomicU32 = AtomicU32::new(0);
static T_WR: AtomicU64 = AtomicU64::new(0);
static T_BUSY: AtomicU64 = AtomicU64::new(0);
static T_CALLS: AtomicU32 = AtomicU32::new(0);

/// This start's card calls for the guest's disk (each read or write command).
pub fn calls() -> u32 {
    T_CALLS.load(Ordering::Relaxed)
}

/// This start's disk traffic: (requests, reads among them, sectors read, sectors written, ms spent serving them).
pub fn traffic() -> (u32, u32, u64, u64, u64) {
    (
        T_REQS.load(Ordering::Relaxed),
        T_RDN.load(Ordering::Relaxed),
        T_RD.load(Ordering::Relaxed),
        T_WR.load(Ordering::Relaxed),
        crate::time::ms_between(0, T_BUSY.load(Ordering::Relaxed)),
    )
}

fn vb() -> &'static mut Vb {
    unsafe { &mut *core::ptr::addr_of_mut!(VB) }
}

/// Before a guest starts: fresh state, the card's size, and no window on the
/// card at all until `confine` opens the guest's own.
pub fn reset(capacity_sectors: u64) {
    let v = vb();
    *v = VB0;
    v.capacity = capacity_sectors;
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NWIN), 0) };
    HIDDEN.store(0, Ordering::Relaxed);
    DENIED.store(0, Ordering::Relaxed);
    KICK.store(false, Ordering::Relaxed);
    IRQ.store(false, Ordering::Relaxed);
    ISR.store(0, Ordering::Relaxed);
    T_REQS.store(0, Ordering::Relaxed);
    T_RD.store(0, Ordering::Relaxed);
    T_RDN.store(0, Ordering::Relaxed);
    T_WR.store(0, Ordering::Relaxed);
    T_BUSY.store(0, Ordering::Relaxed);
    T_CALLS.store(0, Ordering::Relaxed);
}

fn queue_reset() {
    let v = vb();
    v.qnum = 0;
    v.qready = 0;
    v.desc = 0;
    v.avail = 0;
    v.used = 0;
    v.last_avail = 0;
}

/// One trapped access to the device's registers (hv.rs mmio): offsets of
/// the virtio-mmio version 2 layout; the config space from 0x100 is the
/// block device's: its capacity as a little-endian u64.
pub fn mmio(off: u64, write: bool, val: u64, size: u32) -> u64 {
    let v = vb();
    if off >= 0x100 {
        // config, read in 1, 2 or 4-byte pieces: capacity (8 bytes at 0x100),
        // size_max (4 at 0x108, not offered: 0), seg_max (4 at 0x10c)
        if write {
            return 0;
        }
        let o = (off - 0x100) as usize;
        if o >= 16 {
            return 0;
        }
        let mut cfg = [0u8; 16];
        cfg[..8].copy_from_slice(&v.capacity.to_le_bytes());
        cfg[12..16].copy_from_slice(&SEG_MAX.to_le_bytes());
        let mut r = 0u64;
        let mut k = 0usize;
        while k < size as usize && o + k < 16 {
            r |= (cfg[o + k] as u64) << (8 * k);
            k += 1;
        }
        return r;
    }
    let w = val as u32;
    match (off, write) {
        (0x000, false) => 0x7472_6976, // "virt"
        (0x004, false) => 2,           // version 2
        (0x008, false) => 2,           // block device
        (0x00C, false) => 0x484F_4D33, // vendor "HOM3"
        (0x010, false) => {
            if v.dev_feat_sel == 1 {
                1 // bit 32: VIRTIO_F_VERSION_1
            } else {
                1 << 2 // bit 2: VIRTIO_BLK_F_SEG_MAX (several buffers a request, seg_max at 0x10c)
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
            if v.qsel == 0 {
                QNUM_MAX as u64
            } else {
                0 // one queue
            }
        }
        (0x038, true) => {
            if v.qsel == 0 {
                v.qnum = w.min(QNUM_MAX);
            }
            0
        }
        (0x044, false) => {
            if v.qsel == 0 {
                v.qready as u64
            } else {
                0
            }
        }
        (0x044, true) => {
            if v.qsel == 0 {
                v.qready = w & 1;
                if v.qready == 0 {
                    v.last_avail = 0;
                }
            }
            0
        }
        (0x050, true) => {
            // queue notify: the disk's thread does the work (woken now)
            KICK.store(true, Ordering::Release);
            crate::sched::wake(chan(), 1);
            0
        }
        (0x060, false) => ISR.load(Ordering::Acquire) as u64,
        (0x064, true) => {
            ISR.fetch_and(!w, Ordering::AcqRel);
            0
        }
        (0x070, false) => v.status as u64,
        (0x070, true) => {
            v.status = w;
            if w == 0 {
                // reset
                queue_reset();
                v.drv_feat = [0; 2];
                ISR.store(0, Ordering::Relaxed);
                IRQ.store(false, Ordering::Relaxed);
            }
            0
        }
        (0x080, true) => {
            v.desc = (v.desc & !0xFFFF_FFFF) | w as u64;
            0
        }
        (0x084, true) => {
            v.desc = (v.desc & 0xFFFF_FFFF) | ((w as u64) << 32);
            0
        }
        (0x090, true) => {
            v.avail = (v.avail & !0xFFFF_FFFF) | w as u64;
            0
        }
        (0x094, true) => {
            v.avail = (v.avail & 0xFFFF_FFFF) | ((w as u64) << 32);
            0
        }
        (0x0A0, true) => {
            v.used = (v.used & !0xFFFF_FFFF) | w as u64;
            0
        }
        (0x0A4, true) => {
            v.used = (v.used & 0xFFFF_FFFF) | ((w as u64) << 32);
            0
        }
        (0x0FC, false) => 0, // config generation
        _ => 0,
    }
}

// ---------------------------------------------------------------- the disk's thread
// The guest's card transfers run on a thread of their own (cores 1-3), not in
// HOM3OS's main loop: there they held the band, touch and the USB keyboard for
// seconds while the guest booted or logged in, and keys typed meanwhile were
// lost. The card's own lock still orders the
// guest's transfers against HOM3OS's (the app's files, the overlay's saves).
static WORKER: AtomicBool = AtomicBool::new(false);
static WORKER_SLOT: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Between two chunks of a guest's transfer: the disk's thread lets a thread
/// waiting for the card (the app's file reads) in first. Only the disk's own
/// thread steps aside, never the main loop's fallback.
fn step_aside() {
    if crate::sched::current() == WORKER_SLOT.load(Ordering::Acquire) && sd::contended() {
        crate::sched::pause();
    }
}

fn chan() -> u64 {
    core::ptr::addr_of!(KICK) as u64
}

/// At a guest's start (hv.rs): the disk's thread, if there is none yet.
pub fn start_worker() {
    if WORKER.swap(true, Ordering::AcqRel) {
        return;
    }
    match crate::sched::spawn("vdisk", 1, worker) {
        Some(slot) => {
            WORKER_SLOT.store(slot, Ordering::Release);
            crate::sched::set_affinity(slot, 0b1110); // cores 1-3: core 0's loop stays free
        }
        None => {
            WORKER.store(false, Ordering::Release);
            crate::puts("vm: no kernel thread free for the guest's disk: the main loop serves it\n");
        }
    }
}

/// True while the disk's thread serves the guest (the main loop leaves it alone).
pub fn has_worker() -> bool {
    WORKER.load(Ordering::Acquire)
}

extern "C" fn worker() {
    let mut idle_ms = 0u64;
    loop {
        if KICK.load(Ordering::Acquire) {
            idle_ms = 0;
            match crate::syscall::card() {
                Some(c) => {
                    tick(&c);
                }
                None => KICK.store(false, Ordering::Release),
            }
            continue;
        }
        if !crate::hv::running() && !crate::hv::loading() {
            idle_ms += 20;
            if idle_ms >= 2000 {
                break; // the guest is gone: the thread ends; the next start makes another
            }
        }
        // a notify wakes it at once; the timeout only covers a wake that came
        // between the check above and this wait
        let _ = crate::sched::block(chan(), Some(20));
    }
    WORKER_SLOT.store(usize::MAX, Ordering::Release);
    WORKER.store(false, Ordering::Release);
}

/// The guest's interrupt waits to be offered: taken once, by whichever of
/// the guest's CPUs looks first (hv.rs sync), in one atomic step so two
/// CPUs looking at once cannot both take it.
pub fn irq_take() -> bool {
    IRQ.swap(false, Ordering::AcqRel)
}

/// Requests done and failed since the guest started (`vm info`).
pub fn counts() -> (u32, u32) {
    (REQS.load(Ordering::Relaxed), ERRS.load(Ordering::Relaxed))
}

// ---------------------------------------------------------------- guest memory
/// A guest address with `len` bytes behind it, as HOM3OS's own address.
pub(crate) fn host(ipa: u64, len: u64) -> Option<usize> {
    let end = ipa.checked_add(len)?;
    if ipa >= GUEST_IPA && end <= GUEST_IPA + GUEST_SIZE {
        return Some((ipa - GUEST_IPA + GUEST_PA) as usize);
    }
    // the guest's memory above the low window (hv.rs): DRAM above 4 GiB, which
    // HOM3OS maps for this (mmu.rs). The low window's top is the guest's
    // screen, out of its allocator, so no buffer spans the two; one that would
    // is refused like any address outside the guest's memory.
    let hb = GUEST_IPA + GUEST_SIZE;
    if crate::hv::high_ram() && ipa >= hb && end <= hb + crate::hv::GUEST_HIGH_SIZE {
        return Some((ipa - hb + crate::hv::GUEST_HIGH_PA) as usize);
    }
    None
}

pub(crate) fn r16(a: usize) -> u16 {
    unsafe { core::ptr::read_volatile(a as *const u16) }
}
pub(crate) fn r32(a: usize) -> u32 {
    unsafe { core::ptr::read_volatile(a as *const u32) }
}
pub(crate) fn r64(a: usize) -> u64 {
    unsafe { core::ptr::read_volatile(a as *const u64) }
}
fn w8(a: usize, v: u8) {
    unsafe { core::ptr::write_volatile(a as *mut u8, v) }
}
pub(crate) fn w16(a: usize, v: u16) {
    unsafe { core::ptr::write_volatile(a as *mut u16, v) }
}
pub(crate) fn w32(a: usize, v: u32) {
    unsafe { core::ptr::write_volatile(a as *mut u32, v) }
}

pub(crate) fn fence() {
    core::sync::atomic::fence(Ordering::SeqCst);
}

// ---------------------------------------------------------------- the work
/// A descriptor as the guest wrote it: address, length, flags.
#[derive(Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
}

const F_NEXT: u16 = 1;
const F_WRITE: u16 = 2; // device-writable

const T_IN: u32 = 0; // read from the disk
const T_OUT: u32 = 1; // write to the disk
const T_FLUSH: u32 = 4;
const T_GET_ID: u32 = 8;

const S_OK: u8 = 0;
const S_IOERR: u8 = 1;
const S_UNSUPP: u8 = 2;

/// Core 0, each main-loop pass: the guest's pending requests, a few per
/// pass. Returns whether anything was done.
pub fn tick(c: &Card) -> bool {
    if !KICK.swap(false, Ordering::AcqRel) {
        return false;
    }
    let v = vb();
    let num = v.qnum as usize;
    if v.qready == 0 || num == 0 || num > QNUM_MAX as usize || v.status & 4 == 0 {
        return false; // no live queue (DRIVER_OK not set)
    }
    let (desc_t, avail, used) = match (host(v.desc, 16 * num as u64), host(v.avail, 4 + 2 * num as u64), host(v.used, 4 + 8 * num as u64)) {
        (Some(d), Some(a), Some(u)) => (d, a, u),
        _ => return false,
    };
    let mut done = 0usize;
    let mut any = false;
    while done < PER_TICK {
        fence();
        let avail_idx = r16(avail + 2);
        if v.last_avail == avail_idx {
            break;
        }
        let head = r16(avail + 4 + 2 * (v.last_avail as usize % num));
        v.last_avail = v.last_avail.wrapping_add(1);
        // the chain
        let mut chain = [Desc { addr: 0, len: 0, flags: 0 }; MAX_CHAIN];
        let mut n = 0usize;
        let mut idx = head as usize;
        let mut ok = true;
        loop {
            if idx >= num || n >= MAX_CHAIN {
                ok = false;
                break;
            }
            let d = desc_t + 16 * idx;
            chain[n] = Desc { addr: r64(d), len: r32(d + 8), flags: r16(d + 12) };
            let next = r16(d + 14) as usize;
            n += 1;
            if chain[n - 1].flags & F_NEXT == 0 {
                break;
            }
            idx = next;
        }
        let mut written = 0u32;
        if ok && n >= 2 {
            let hdr = chain[0];
            let st = chain[n - 1];
            let data = &chain[1..n - 1];
            let t0 = crate::time::cntpct();
            let status = if hdr.len < 16 || st.flags & F_WRITE == 0 || st.len < 1 {
                S_UNSUPP
            } else {
                match host(hdr.addr, 16) {
                    None => S_IOERR,
                    Some(h) => {
                        let typ = r32(h);
                        let sector = r64(h + 8);
                        let bytes: u64 = data.iter().map(|d| d.len as u64).sum();
                        match typ {
                            T_IN => {
                                T_RD.fetch_add(bytes / 512, Ordering::Relaxed);
                                T_RDN.fetch_add(1, Ordering::Relaxed);
                                read_into(c, sector, data, &mut written)
                            }
                            T_OUT => {
                                T_WR.fetch_add(bytes / 512, Ordering::Relaxed);
                                write_from(c, sector, data)
                            }
                            T_FLUSH => S_OK, // writes are through already
                            T_GET_ID => get_id(data, &mut written),
                            _ => S_UNSUPP,
                        }
                    }
                }
            };
            if let Some(a) = host(st.addr, 1) {
                w8(a, status);
                written += 1;
            }
            REQS.fetch_add(1, Ordering::Relaxed);
            T_REQS.fetch_add(1, Ordering::Relaxed);
            T_BUSY.fetch_add(crate::time::cntpct().wrapping_sub(t0), Ordering::Relaxed);
            if status != S_OK {
                ERRS.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            ERRS.fetch_add(1, Ordering::Relaxed);
        }
        // used ring: the entry, then the index the guest polls
        let uidx = r16(used + 2);
        let e = used + 4 + 8 * (uidx as usize % num);
        w32(e, head as u32);
        w32(e + 4, written);
        fence();
        w16(used + 2, uidx.wrapping_add(1));
        fence();
        done += 1;
        any = true;
    }
    if any {
        ISR.fetch_or(1, Ordering::AcqRel);
        IRQ.store(true, Ordering::Release);
        crate::hv::irq_poke(INTID); // the guest CPU this interrupt is routed to looks now
    }
    if done == PER_TICK {
        KICK.store(true, Ordering::Release); // more may wait: next pass
    }
    any
}

// ---------------------------------------------------------------- confinement
// The guest's disk is the card, but the guest touches only what is its own:
// the partition table (read only) and the partition holding the root
// filesystem its command line boots (root=UUID=). Everything else on the card
// (HOM3OS's region with the vault record and the overlay, the boot partition
// with hom3os.bin, the boot loader before the first partition) reads as zeros
// and refuses writes. A guest compromised through its network or otherwise
// cannot reach HOM3OS through the disk.
#[derive(Clone, Copy)]
struct Win {
    start: u64,
    end: u64,
    write: bool,
}

const NOWIN: Win = Win { start: 0, end: 0, write: false };
static mut WINS: [Win; 3] = [NOWIN; 3];
static mut NWIN: usize = 0;
static HIDDEN: AtomicU32 = AtomicU32::new(0);
static DENIED: AtomicU32 = AtomicU32::new(0);
static mut SEC: [u32; 128] = [0; 128];

/// The window holding all of [s, s + n), and whether it may be written.
fn window(s: u64, n: u64) -> Option<bool> {
    let e = s.checked_add(n)?;
    let k = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NWIN)) }.min(3);
    let w = unsafe { &*core::ptr::addr_of!(WINS) };
    w[..k].iter().find(|x| s >= x.start && e <= x.end).map(|x| x.write)
}

/// Sectors read as zeros (outside the guest's own) and writes refused.
pub fn confined_counts() -> (u32, u32) {
    (HIDDEN.load(Ordering::Relaxed), DENIED.load(Ordering::Relaxed))
}

fn le(b: &[u8], o: usize, n: usize) -> u64 {
    let mut v = 0u64;
    for i in 0..n {
        v |= (b[o + i] as u64) << (8 * i);
    }
    v
}

fn read_sector(c: &Card, lba: u64) -> Option<[u8; 512]> {
    let w = unsafe { &mut *core::ptr::addr_of_mut!(SEC) };
    sd::read_blocks(c, lba, 1, &mut w[..]).ok()?;
    let mut b = [0u8; 512];
    for i in 0..128 {
        b[4 * i..4 * i + 4].copy_from_slice(&w[i].to_le_bytes());
    }
    Some(b)
}

/// root=UUID=xxxxxxxx-xxxx-... on a command line: the ext4 filesystem's 16 bytes.
fn root_uuid(cmdline: &str) -> Option<[u8; 16]> {
    let b = cmdline.as_bytes();
    let key = b"root=UUID=";
    if b.len() < key.len() {
        return None;
    }
    let i = (0..=b.len() - key.len()).find(|&i| &b[i..i + key.len()] == key)? + key.len();
    let mut out = [0u8; 16];
    let mut n = 0usize;
    let mut hi: Option<u8> = None;
    let mut j = i;
    while j < b.len() && n < 16 {
        let ch = b[j];
        j += 1;
        let v = match ch {
            b'0'..=b'9' => ch - b'0',
            b'a'..=b'f' => ch - b'a' + 10,
            b'A'..=b'F' => ch - b'A' + 10,
            b'-' => continue,
            _ => break,
        };
        match hi {
            None => hi = Some(v),
            Some(h) => {
                out[n] = (h << 4) | v;
                n += 1;
                hi = None;
            }
        }
    }
    if n == 16 {
        Some(out)
    } else {
        None
    }
}

/// Open the guest's windows on the card (after `reset`, before the guest
/// runs): the GPT (primary and backup) read only, and the partition whose ext4
/// superblock carries the command line's root=UUID read and write. No such
/// partition, or one that overlaps HOM3OS's region: the guest does not start.
pub fn confine(c: &Card, cmdline: &str) -> Result<(), &'static str> {
    let hdr = read_sector(c, 1).ok_or("the card's partition table could not be read: the guest is not started")?;
    if &hdr[..8] != b"EFI PART" {
        return Err("the card has no GPT: the guest is not started (its disk would be the whole card)");
    }
    let ent_lba = le(&hdr, 72, 8);
    let nent = le(&hdr, 80, 4).min(256);
    let esz = le(&hdr, 84, 4);
    if esz < 128 || esz > 512 || 512 % esz != 0 || ent_lba < 2 || ent_lba > 64 {
        return Err("the card's GPT has an unexpected layout: the guest is not started");
    }
    let per = 512 / esz;
    let ents = (nent + per - 1) / per;
    let cap = c.blocks;
    let mut w = [NOWIN; 3];
    let mut n = 0usize;
    w[n] = Win { start: 0, end: ent_lba + ents, write: false };
    n += 1;
    if cap > 2 * (ent_lba + ents) {
        w[n] = Win { start: cap - ents - 1, end: cap, write: false };
        n += 1;
    }
    let mut root: Option<(u64, u64)> = None;
    if let Some(uuid) = root_uuid(cmdline) {
        let mut s = 0u64;
        while s < ents && root.is_none() {
            let sec = read_sector(c, ent_lba + s).ok_or("the card's partition entries could not be read: the guest is not started")?;
            let mut k = 0u64;
            while k < per && root.is_none() {
                let o = (k * esz) as usize;
                let (first, last) = (le(&sec, o + 32, 8), le(&sec, o + 40, 8));
                if sec[o..o + 16].iter().any(|&x| x != 0) && first >= ent_lba + ents && last >= first && last < cap {
                    if let Some(sb) = read_sector(c, first + 2) {
                        if le(&sb, 0x38, 2) == 0xEF53 && sb[0x68..0x78] == uuid[..] {
                            root = Some((first, last + 1));
                        }
                    }
                }
                k += 1;
            }
            s += 1;
        }
        let (first, end) = root.ok_or("the guest's root partition (root=UUID= on its command line) is not on the card: the guest is not started")?;
        // never HOM3OS's region, wherever the card puts it
        let mut s0 = [0u32; 128];
        if sd::read_blocks(c, 0, 1, &mut s0[..]).is_ok() {
            if let Ok(r) = crate::vault::region_lba(c, &s0) {
                let rend = r + crate::overlay::OFFSET_SECTORS + 2 * crate::overlay::SLOT_SECTORS;
                if first < rend && r < end {
                    return Err("the guest's root partition overlaps HOM3OS's region: the guest is not started");
                }
            }
        }
        w[n] = Win { start: first, end, write: true };
        n += 1;
    }
    unsafe {
        *core::ptr::addr_of_mut!(WINS) = w;
        core::ptr::write_volatile(core::ptr::addr_of_mut!(NWIN), n);
    }
    crate::puts("vm: the guest's disk: the partition table (read only)");
    if let Some((first, end)) = root {
        crate::puts(" and its root partition, sectors ");
        crate::put_dec(first as u32);
        crate::puts(" to ");
        crate::put_dec((end - 1) as u32);
    }
    crate::puts("; the rest of the card reads as zeros and refuses writes\n");
    Ok(())
}

/// A request's buffers checked and found in guest RAM: (their host
/// addresses, their total in blocks), or the status to answer with.
fn buffers(data: &[Desc], to_guest: bool) -> Result<([usize; MAX_CHAIN], usize), u8> {
    let mut at = [0usize; MAX_CHAIN];
    let mut blocks = 0usize;
    for (i, d) in data.iter().enumerate() {
        if (d.flags & F_WRITE != 0) != to_guest || d.len % 512 != 0 {
            return Err(S_UNSUPP);
        }
        at[i] = match host(d.addr, d.len as u64) {
            Some(a) => a,
            None => return Err(S_IOERR),
        };
        blocks += (d.len / 512) as usize;
    }
    Ok((at, blocks))
}

/// Copies `n` bytes between the transfer buffer (`x`, its start) and the
/// request's buffers, walking them from (`*di`, `*doff`): into them for a
/// read (`to_guest`), out of them for a write.
fn spread(data: &[Desc], at: &[usize; MAX_CHAIN], di: &mut usize, doff: &mut usize, mut x: *mut u8, mut n: usize, to_guest: bool) {
    while n > 0 && *di < data.len() {
        let room = data[*di].len as usize - *doff;
        let k = room.min(n);
        let g = (at[*di] + *doff) as *mut u8;
        unsafe {
            if to_guest {
                core::ptr::copy_nonoverlapping(x as *const u8, g, k);
            } else {
                core::ptr::copy_nonoverlapping(g as *const u8, x, k);
            }
            x = x.add(k);
        }
        n -= k;
        *doff += k;
        if *doff == data[*di].len as usize {
            *di += 1;
            *doff = 0;
        }
    }
}

/// A read: the request's sectors are consecutive whatever its buffers, so
/// each card call takes as many of them as one transfer holds and spreads
/// them over the buffers in order.
fn read_into(c: &Card, mut sector: u64, data: &[Desc], written: &mut u32) -> u8 {
    let (at, total) = match buffers(data, true) {
        Ok(v) => v,
        Err(st) => return st,
    };
    let buf = xfer();
    let (mut di, mut doff, mut done) = (0usize, 0usize, 0usize);
    while done < total {
        step_aside();
        let k = (total - done).min(XFER_BLOCKS);
        if window(sector, k as u64).is_some() {
            T_CALLS.fetch_add(1, Ordering::Relaxed);
            if sd::read_blocks(c, sector, k, &mut buf[..k * 128]).is_err() {
                return S_IOERR;
            }
        } else {
            // outside the guest's own (or straddling its edge): sector by
            // sector, zeros where it is not the guest's
            for j in 0..k {
                let lba = sector.saturating_add(j as u64);
                if window(lba, 1).is_some() {
                    T_CALLS.fetch_add(1, Ordering::Relaxed);
                    if sd::read_blocks(c, lba, 1, &mut buf[j * 128..(j + 1) * 128]).is_err() {
                        return S_IOERR;
                    }
                } else {
                    for x in buf[j * 128..(j + 1) * 128].iter_mut() {
                        *x = 0;
                    }
                    HIDDEN.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        spread(data, &at, &mut di, &mut doff, buf.as_mut_ptr() as *mut u8, k * 512, true);
        sector = sector.saturating_add(k as u64);
        done += k;
    }
    *written += (total * 512) as u32;
    S_OK
}

/// A write: all of it inside the guest's own partition or none of it is
/// written; each card call writes as many sectors as one transfer holds,
/// gathered from the buffers in order.
fn write_from(c: &Card, mut sector: u64, data: &[Desc]) -> u8 {
    LAST_WRITE_MS.store(crate::time::uptime_ms_raw(), Ordering::Relaxed);
    let (at, total) = match buffers(data, false) {
        Ok(v) => v,
        Err(st) => return st,
    };
    if window(sector, total as u64) != Some(true) {
        DENIED.fetch_add(1, Ordering::Relaxed);
        return S_IOERR; // not the guest's own partition: refused
    }
    let buf = xfer();
    let (mut di, mut doff, mut done) = (0usize, 0usize, 0usize);
    while done < total {
        step_aside();
        let k = (total - done).min(XFER_BLOCKS);
        spread(data, &at, &mut di, &mut doff, buf.as_mut_ptr() as *mut u8, k * 512, false);
        T_CALLS.fetch_add(1, Ordering::Relaxed);
        if sd::write_blocks(c, sector, k, &buf[..k * 128]).is_err() {
            return S_IOERR;
        }
        LAST_WRITE_MS.store(crate::time::uptime_ms_raw(), Ordering::Relaxed);
        sector = sector.saturating_add(k as u64);
        done += k;
    }
    S_OK
}

/// VIRTIO_BLK_T_GET_ID: a 20-byte name.
fn get_id(data: &[Desc], written: &mut u32) -> u8 {
    let id = b"hom3os-card\0\0\0\0\0\0\0\0\0";
    for d in data {
        if d.flags & F_WRITE == 0 {
            return S_UNSUPP;
        }
        if let Some(a) = host(d.addr, d.len as u64) {
            let n = (d.len as usize).min(id.len());
            unsafe { core::ptr::copy_nonoverlapping(id.as_ptr(), a as *mut u8, n) };
            *written += n as u32;
        }
    }
    S_OK
}
