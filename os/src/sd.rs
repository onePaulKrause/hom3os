//! SD card on the DesignWare mobile-storage host (RK3588 sdmmc@fe2c0000,
//! "rockchip,rk3588-dw-mshc", FIFO 256 words, 4-bit bus). Polled, through
//! the host's buffer. The host's input clock (ciu) is the firmware's (SCMI):
//! U-Boot set it to start from this card, and the boot's speed stage asks
//! the firmware for the rate the card's mode allows (see "the card's clock"
//! below); the host's own divider, sized to be safe for any ciu up to
//! 200 MHz, does the rest. Register map: Synopsys DWC_mobile_storage;
//! command flags as drivers/mmc/host/dw_mmc.c.
//!
//! The disk HOM3OS runs from is a `Card` whichever it is: a start from the
//! module's eMMC (hom3os.disk=emmc) opens that one (`open_emmc`), and every
//! read and write below goes to emmc.rs, under the same lock, for the same
//! callers. The SD host is then not touched at all. A virtual machine's disk
//! (virtio.rs) is a `Card` in the same way.

use crate::mmio::{poll_us, rd, wr};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const BASE: usize = 0xFE2C_0000;

const CTRL: usize = 0x00;
const PWREN: usize = 0x04;
const CLKDIV: usize = 0x08;
const CLKENA: usize = 0x10;
const TMOUT: usize = 0x14;
const CTYPE: usize = 0x18;
const BLKSIZ: usize = 0x1C;
const BYTCNT: usize = 0x20;
const INTMASK: usize = 0x24;
const CMDARG: usize = 0x28;
const CMD: usize = 0x2C;
const RESP0: usize = 0x30;
const RINTSTS: usize = 0x44;
const STATUS: usize = 0x48;
const FIFOTH: usize = 0x4C;
const CDETECT: usize = 0x50;
const FIFO: usize = 0x200;

const CTRL_RESET_ALL: u32 = 0x7; // controller | fifo | dma reset

/// Before Linux: no controller interrupt enabled or pending, the global
/// interrupt enable off (bit 4); its driver resets the controller, and before
/// that nothing is left for it to find.
pub fn quiesce() {
    if ON_EMMC.load(Ordering::Acquire) {
        return; // never touched at this start
    }
    crate::mmio::wr(BASE + INTMASK, 0);
    crate::mmio::wr(BASE + RINTSTS, 0xFFFF_FFFF);
    let c = crate::mmio::rd(BASE + CTRL);
    crate::mmio::wr(BASE + CTRL, c & !(1 << 4));
}
const CTRL_INT_ENABLE: u32 = 1 << 4;
const CTRL_USE_IDMAC: u32 = 1 << 25;
const BMOD: usize = 0x80;

const CMD_START: u32 = 1 << 31;
const CMD_USE_HOLD: u32 = 1 << 29;
const CMD_UPDATE_CLK: u32 = 1 << 21;
const CMD_SEND_INIT: u32 = 1 << 15;
const CMD_STOP_ABORT: u32 = 1 << 14;
const CMD_AUTO_STOP: u32 = 1 << 12;
const CMD_WAIT_PRVDATA: u32 = 1 << 13;
const CMD_WRITE: u32 = 1 << 10;
const CMD_DATA: u32 = 1 << 9;
const CMD_CHECK_CRC: u32 = 1 << 8;
const CMD_RESP_LONG: u32 = 1 << 7;
const CMD_RESP: u32 = 1 << 6;

const INT_RE: u32 = 1 << 1;
const INT_CMD: u32 = 1 << 2;
const INT_DTO: u32 = 1 << 3;
const INT_RCRC: u32 = 1 << 6;
const INT_DCRC: u32 = 1 << 7;
const INT_RTO: u32 = 1 << 8;
const INT_DRTO: u32 = 1 << 9;
const INT_HTO: u32 = 1 << 10;
const INT_FRUN: u32 = 1 << 11;
const INT_HLE: u32 = 1 << 12;
const INT_SBE: u32 = 1 << 13;
const INT_EBE: u32 = 1 << 15;
const INT_CMD_ERR: u32 = INT_RE | INT_RCRC | INT_RTO | INT_HLE;
const INT_DATA_ERR: u32 = INT_DCRC | INT_DRTO | INT_HTO | INT_FRUN | INT_SBE | INT_EBE;

const STATUS_DATA_BUSY: u32 = 1 << 9;

/// Host divider values: clock = ciu / (2 * div). Safe for ciu <= 200 MHz.
const DIV_INIT: u32 = 250; // <= 400 kHz identification clock
const DIV_DATA: u32 = 4; // <= 25 MHz
static mut DIV_NOW: u32 = DIV_DATA;

#[derive(Clone, Copy, PartialEq)]
pub enum SdErr {
    NoCard,
    CmdTimeout,
    CmdError(u32),
    DataError(u32),
    Busy,
    NoResponse,
    Unsupported,
    /// the module's eMMC, or a virtual machine's disk, in its driver's words
    Emmc(&'static str),
}

impl SdErr {
    pub fn as_str(self) -> &'static str {
        match self {
            SdErr::NoCard => "no card detected",
            SdErr::CmdTimeout => "command timed out",
            SdErr::CmdError(_) => "command error (RE/RCRC/RTO/HLE)",
            SdErr::DataError(_) => "data error (CRC/timeout/FIFO)",
            SdErr::Busy => "card busy",
            SdErr::NoResponse => "no response",
            SdErr::Unsupported => "unsupported card",
            SdErr::Emmc(why) => why,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Card {
    pub rca: u32,
    pub high_capacity: bool, // SDHC/SDXC: block addressing
    pub blocks: u64,
    pub cid: [u32; 4],
    #[allow(dead_code)] // kept for the card report
    pub csd: [u32; 4],
    /// not a card in the slot: the module's eMMC, the disk of this start
    pub emmc: bool,
}

/// The disk of this start is the module's eMMC: nothing below touches the SD host.
static ON_EMMC: AtomicBool = AtomicBool::new(false);
/// This start's disk is the module's eMMC (for the few texts that name it).
pub fn on_emmc() -> bool {
    ON_EMMC.load(Ordering::Acquire)
}

/// The module's eMMC as this start's disk (hom3os.disk=emmc; emmc.rs brings
/// it up). `window`: the device DMA window.
pub fn open_emmc(window: (usize, usize)) -> Result<Card, SdErr> {
    ON_EMMC.store(true, Ordering::Release);
    let (blocks, r) = crate::emmc::open_disk(window).map_err(SdErr::Emmc)?;
    // its identification in the words a card's comes in (that host's
    // response registers begin eight bits further up)
    let cid = [r[0] << 8, (r[1] << 8) | (r[0] >> 24), (r[2] << 8) | (r[1] >> 24), (r[3] << 8) | (r[2] >> 24)];
    Ok(Card { rca: 1, high_capacity: true, blocks, cid, csd: [0; 4], emmc: true })
}

/// A virtual machine's disk, laid out like a card (virt.rs).
pub fn open_virtual() -> Result<Card, SdErr> {
    let blocks = crate::virtio::open_disk().map_err(SdErr::Emmc)?;
    Ok(Card { rca: 1, high_capacity: true, blocks, cid: [0; 4], csd: [0; 4], emmc: false })
}

/// `f` with the disk held, if it comes free within `ms`: false when it did
/// not, and `f` did not run.
pub fn with_disk(ms: u64, f: impl FnOnce()) -> bool {
    let d = crate::time::Deadline::after_us(ms * 1000);
    while !take(me()) {
        if d.expired() {
            return false;
        }
        if crate::sched::enabled() {
            crate::sched::pause();
        }
    }
    f();
    unlock();
    true
}

fn fifo_count() -> u32 {
    (rd(BASE + STATUS) >> 17) & 0x1FFF
}

fn update_clock(div: u32, enable: bool) -> Result<(), SdErr> {
    // disable, set divider, enable: each step latched by a clock-update command
    for step in 0..2 {
        if step == 0 {
            wr(BASE + CLKENA, 0);
        } else {
            wr(BASE + CLKDIV, div);
            wr(BASE + CLKENA, if enable { 1 } else { 0 });
        }
        wr(BASE + CMD, CMD_START | CMD_UPDATE_CLK | CMD_WAIT_PRVDATA | CMD_USE_HOLD);
        if !poll_us(100_000, || rd(BASE + CMD) & CMD_START == 0) {
            return Err(SdErr::CmdTimeout);
        }
    }
    Ok(())
}

/// One command; returns RESP0 (or the long response when `long`).
fn cmd(idx: u32, arg: u32, flags: u32) -> Result<[u32; 4], SdErr> {
    if !poll_us(500_000, || rd(BASE + STATUS) & STATUS_DATA_BUSY == 0) {
        return Err(SdErr::Busy);
    }
    wr(BASE + RINTSTS, 0xFFFF_FFFF);
    wr(BASE + CMDARG, arg);
    wr(BASE + CMD, CMD_START | CMD_USE_HOLD | CMD_WAIT_PRVDATA | flags | (idx & 0x3F));
    if !poll_us(500_000, || rd(BASE + CMD) & CMD_START == 0) {
        return Err(SdErr::CmdTimeout);
    }
    if !poll_us(500_000, || rd(BASE + RINTSTS) & (INT_CMD | INT_CMD_ERR) != 0) {
        return Err(SdErr::CmdTimeout);
    }
    let st = rd(BASE + RINTSTS);
    wr(BASE + RINTSTS, INT_CMD | INT_CMD_ERR);
    if st & INT_CMD_ERR != 0 {
        return Err(SdErr::CmdError(st));
    }
    Ok([rd(BASE + RESP0), rd(BASE + RESP0 + 4), rd(BASE + RESP0 + 8), rd(BASE + RESP0 + 12)])
}

fn cmd_r1(idx: u32, arg: u32) -> Result<u32, SdErr> {
    Ok(cmd(idx, arg, CMD_RESP | CMD_CHECK_CRC)?[0])
}

fn acmd(rca: u32, idx: u32, arg: u32, flags: u32) -> Result<[u32; 4], SdErr> {
    cmd(55, rca << 16, CMD_RESP | CMD_CHECK_CRC)?;
    cmd(idx, arg, flags)
}

static mut LAST_ST: u32 = 0;

// ---- the host's lock (to "end lock")
static mut BUSY: bool = false;
/// The thread that holds the host (its slot); usize::MAX when nobody does,
/// or before threads run.
static mut OWNER: usize = usize::MAX;

/// Threads asleep waiting for the host, a bit a thread. A long run of
/// transfers (the guest's disk, vblk.rs) steps aside between its chunks while
/// any is set: without that, a waiter woke every tick to find the host taken
/// again, and the app's own file reads starved while HOM3 Linux booted.
static WAITING: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Someone is waiting for the host.
pub fn contended() -> bool {
    WAITING.load(core::sync::atomic::Ordering::Acquire) != 0
}

/// The thread asking (usize::MAX before threads run).
fn me() -> usize {
    if crate::sched::enabled() {
        crate::sched::current()
    } else {
        usize::MAX
    }
}

/// The host for `who`, if nobody has it.
fn take(who: usize) -> bool {
    crate::gic::critical(|| {
        let p = core::ptr::addr_of_mut!(BUSY);
        if unsafe { core::ptr::read_volatile(p) } {
            false
        } else {
            unsafe {
                core::ptr::write_volatile(p, true);
                core::ptr::write_volatile(core::ptr::addr_of_mut!(OWNER), who);
            }
            true
        }
    })
}

/// The host is used by several threads (the UI, a program, its threads):
/// one transfer at a time. Waiters yield, and are marked while they wait.
fn lock() {
    let who = me();
    let bit = if who < 64 { 1u64 << who } else { 0 };
    let mut counted = false;
    loop {
        if take(who) {
            if counted {
                WAITING.fetch_and(!bit, core::sync::atomic::Ordering::AcqRel);
            }
            return;
        }
        if !crate::sched::enabled() {
            return; // single context: nobody else can hold it
        }
        // a thread of a program that was ended while this thread ran (it is
        // inside a system call, finishing it) does not join the waiters: it
        // ends here, where its mark would otherwise stand for good
        if crate::sched::ended(who) {
            if counted {
                WAITING.fetch_and(!bit, core::sync::atomic::Ordering::AcqRel);
            }
            crate::sched::exit_user_thread();
        }
        if !counted {
            WAITING.fetch_or(bit, core::sync::atomic::Ordering::AcqRel);
            counted = true;
        }
        crate::sched::pause();
    }
}

fn unlock() {
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(OWNER), usize::MAX);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(BUSY), false);
    }
}

/// A program (and its threads) was ended. A thread of it that was asleep
/// waiting for the host will never take its mark back (left standing, it
/// would make the guest's disk step aside for nobody): struck off. A thread
/// of it that holds the host and stands on no core will never let go: the
/// host is free again. Anyone else's hold or wait stays: a kernel thread's
/// is its own, and a thread of the program that still runs its transfer (it
/// was inside a system call when the program ended, and finishes the
/// transfer with interrupts masked) lets go itself. Letting the host go
/// whoever holds it would let the next thread start a transfer on top of the
/// read-ahead's, a save's or the guest's disk's.
pub fn force_unlock() {
    let mut gone = 0u64;
    let w = WAITING.load(core::sync::atomic::Ordering::Acquire);
    for slot in 0..crate::sched::MAX.min(64) {
        if w & (1u64 << slot) != 0 && crate::sched::ended(slot) {
            gone |= 1u64 << slot;
        }
    }
    WAITING.fetch_and(!gone, core::sync::atomic::Ordering::AcqRel);
    let o = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(OWNER)) };
    if crate::sched::ended_and_off(o) {
        crate::gic::critical(|| {
            let still = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(OWNER)) } == o && unsafe { core::ptr::read_volatile(core::ptr::addr_of!(BUSY)) };
            if still {
                unlock();
            }
        });
    }
}
// ---- end lock

/// RINTSTS captured by the last failing data transfer.
pub fn last_status() -> u32 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(LAST_ST)) }
}

fn keep_status(st: u32) {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(LAST_ST), st) }
}

pub fn card_present() -> bool {
    rd(BASE + CDETECT) & 1 == 0 // 0 = inserted
}

/// SYS_GRF SOC_CON6 bit 14, force_jtag: set from the chip's reset, it can
/// give the card's D2 and D3 to the chip's JTAG by the card-detect line.
/// Mainline U-Boot and Linux clear it at their start for that reason; the
/// vendor kernel HOM3 Linux runs leaves it set (SOC_CON6 0x47c6 under Armbian),
/// and where a board has that line as a GPIO, that kernel then fails every
/// read of the card.
const SYS_GRF_SOC_CON6: usize = 0xFD58_C318;
const FORCE_JTAG: u32 = 1 << 14;

/// Full identification from CMD0, as U-Boot's state cannot be relied on.
pub fn init() -> Result<Card, SdErr> {
    // force_jtag off (the write mask in the top half), outside the handoff's
    // record of first writes, so it stays off for HOM3 Linux too
    crate::mmio::raw_wr(SYS_GRF_SOC_CON6, FORCE_JTAG << 16);
    if !card_present() {
        return Err(SdErr::NoCard);
    }
    wr(BASE + PWREN, 1);
    wr(BASE + CTRL, rd(BASE + CTRL) | CTRL_RESET_ALL);
    if !poll_us(100_000, || rd(BASE + CTRL) & CTRL_RESET_ALL == 0) {
        return Err(SdErr::CmdTimeout);
    }
    wr(BASE + INTMASK, 0);
    // PIO: U-Boot leaves the internal DMA controller selected; the FIFO is
    // not CPU-readable in that mode (m8c: data error on every read).
    wr(BASE + CTRL, rd(BASE + CTRL) & !(CTRL_INT_ENABLE | CTRL_USE_IDMAC));
    wr(BASE + BMOD, 0);
    wr(BASE + RINTSTS, 0xFFFF_FFFF);
    wr(BASE + TMOUT, 0xFFFF_FFFF);
    wr(BASE + FIFOTH, (2 << 28) | (127 << 16) | 128); // burst 8, rx watermark 127, tx 128 (depth 256)
    wr(BASE + CTYPE, 0); // 1-bit for identification
    update_clock(DIV_INIT, true)?;
    // CMD0 with the 80-clock initialisation
    cmd(0, 0, CMD_SEND_INIT)?;
    // CMD8: 2.7-3.6 V, check pattern 0xAA (SD 2.0+)
    let v2 = match cmd(8, 0x1AA, CMD_RESP | CMD_CHECK_CRC) {
        Ok(r) => (r[0] & 0xFFF) == 0x1AA,
        Err(_) => false,
    };
    // ACMD41 until the card leaves busy; HCS only for SD 2.0 cards
    let mut ocr = 0u32;
    let mut ready = false;
    for _ in 0..200 {
        let r = acmd(0, 41, if v2 { 0x40FF_8000 } else { 0x00FF_8000 }, CMD_RESP)?; // R3: no CRC
        ocr = r[0];
        if ocr & (1 << 31) != 0 {
            ready = true;
            break;
        }
        crate::time::delay_ms(5);
    }
    if !ready {
        return Err(SdErr::NoResponse);
    }
    let high_capacity = v2 && ocr & (1 << 30) != 0;
    let cid = cmd(2, 0, CMD_RESP | CMD_RESP_LONG | CMD_CHECK_CRC)?;
    let r6 = cmd(3, 0, CMD_RESP | CMD_CHECK_CRC)?[0];
    let rca = r6 >> 16;
    let csd = cmd(9, rca << 16, CMD_RESP | CMD_RESP_LONG | CMD_CHECK_CRC)?;
    // capacity from CSD (RESP3 holds bits 127..96)
    let blocks: u64 = if (csd[3] >> 30) & 0x3 == 1 {
        // CSD v2: C_SIZE bits 69..48 -> (C_SIZE + 1) * 1024 blocks
        let c_size = (((csd[2] & 0x3F) as u64) << 16) | ((csd[1] >> 16) as u64);
        (c_size + 1) * 1024
    } else {
        let c_size = (((csd[2] & 0x3FF) as u64) << 2) | ((csd[1] >> 30) as u64);
        let c_mult = ((csd[1] >> 15) & 0x7) as u64;
        let read_bl = ((csd[2] >> 16) & 0xF) as u64;
        (c_size + 1) * (1u64 << (c_mult + 2)) * (1u64 << read_bl) / 512
    };
    cmd_r1(7, rca << 16)?; // select
    let _ = acmd(rca, 6, 2, CMD_RESP | CMD_CHECK_CRC)?; // 4-bit bus
    wr(BASE + CTYPE, 1);
    if !high_capacity {
        cmd_r1(16, 512)?;
    }
    update_clock(DIV_DATA, true)?;
    Ok(Card { rca, high_capacity, blocks, cid, csd, emmc: false })
}

fn block_arg(c: &Card, lba: u64) -> u32 {
    if c.high_capacity {
        lba as u32
    } else {
        (lba * 512) as u32
    }
}

/// Current data divider (ciu / (2 * div)).
pub fn data_div() -> u32 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DIV_NOW)) }
}

/// Change the data clock divider (1 = fastest the host allows). The loader
/// steps this down when a fast read fails with CRC errors.
pub fn set_data_div(div: u32) -> Result<(), SdErr> {
    if crate::board::VM || ON_EMMC.load(Ordering::Acquire) {
        return Ok(()); // the eMMC has no such divider: its rate is its mode's
    }
    // 0 = bypass: the card clock is the host's input clock itself
    update_clock(div, true)?;
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(DIV_NOW), div) };
    Ok(())
}

/// After a failed transfer, before the same card is asked again: the card
/// told to stop sending (CMD12, whatever it answers: it may never have
/// started), then the host's own state machine and buffer reset and what is
/// pending cleared, as dw_mmc.c does after a data error. The host's settings
/// (bus width, divider, thresholds) are registers the reset leaves alone;
/// its clock is latched again by the next update_clock. Host held.
fn recover() {
    wr(BASE + RINTSTS, 0xFFFF_FFFF);
    wr(BASE + CMDARG, 0);
    wr(BASE + CMD, CMD_START | CMD_USE_HOLD | CMD_STOP_ABORT | CMD_RESP | CMD_CHECK_CRC | 12);
    let _ = poll_us(100_000, || rd(BASE + CMD) & CMD_START == 0);
    let _ = poll_us(100_000, || rd(BASE + RINTSTS) & (INT_CMD | INT_CMD_ERR) != 0);
    wr(BASE + CTRL, rd(BASE + CTRL) | 0x3); // controller and buffer
    let _ = poll_us(100_000, || rd(BASE + CTRL) & 0x3 == 0);
    wr(BASE + RINTSTS, 0xFFFF_FFFF);
    let _ = poll_us(500_000, || rd(BASE + STATUS) & STATUS_DATA_BUSY == 0);
}

/// The boot's speed stage raised the host's input clock (below): the card
/// runs at the full clock of its mode while the divider is bypassed.
static RAISED: AtomicBool = AtomicBool::new(false);
static HALVED: AtomicBool = AtomicBool::new(false);

/// A transfer failed with the card at the full clock the speed stage gave
/// it: the host's divider halves that clock (to the boot loader's own rate) for
/// the rest of this start, and the caller runs the transfer
/// once more. False when the clock was not the raised one, or was halved
/// already: nothing is changed and the failure is the caller's to report.
/// Host held.
fn halve_after(e: SdErr) -> bool {
    if !RAISED.load(Ordering::Acquire) || data_div() != 0 || e == SdErr::NoCard {
        return false;
    }
    let was = card_hz(0);
    recover();
    if update_clock(1, true).is_err() {
        return false;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(DIV_NOW), 1) };
    HALVED.store(true, Ordering::Release);
    crate::puts("card: a transfer failed at ");
    crate::put_u64(was / 1000);
    crate::puts(" kHz (");
    crate::puts(e.as_str());
    crate::puts(", the host's status ");
    crate::put_hex(match e {
        SdErr::CmdError(st) | SdErr::DataError(st) => st as u64,
        _ => 0,
    });
    crate::puts("): the card's clock is halved for the rest of this start (");
    crate::put_u64(card_hz(1) / 1000);
    crate::puts(" kHz) and the transfer run again\n");
    true
}

/// The card's clock was halved after a failed transfer at its full rate.
pub fn halved() -> bool {
    HALVED.load(Ordering::Acquire)
}

/// Read `n` consecutive blocks (CMD18, host auto-stop) into `buf`
/// (n * 128 words), polling the FIFO. n <= 256.
pub fn read_blocks(c: &Card, lba: u64, n: usize, buf: &mut [u32]) -> Result<(), SdErr> {
    let n = n.min(256).min(buf.len() / 128);
    if n == 0 {
        return Ok(());
    }
    lock();
    let mut r = read_blocks_locked(c, lba, n, buf);
    if let Err(e) = r {
        if halve_after(e) {
            r = read_blocks_locked(c, lba, n, buf);
        }
    }
    unlock();
    r
}

/// As `read_blocks`, for a reader that must look again once the host is its
/// own: `still()` says how many of the blocks, from the first, are still
/// wanted (another thread may have read some of the very same ones while
/// this one waited). That many are read, none when it says 0, and `keep`
/// sees them before the host is let go, so the next waiter's look finds
/// them. Returns the number read here.
pub fn read_blocks_once(c: &Card, lba: u64, n: usize, buf: &mut [u32], still: impl Fn() -> usize, keep: impl FnOnce(&[u32])) -> Result<usize, SdErr> {
    let n = n.min(256).min(buf.len() / 128);
    if n == 0 {
        return Ok(0);
    }
    lock();
    let m = still().min(n);
    if m == 0 {
        unlock();
        return Ok(0);
    }
    let mut r = read_blocks_locked(c, lba, m, &mut buf[..m * 128]);
    if let Err(e) = r {
        if halve_after(e) {
            r = read_blocks_locked(c, lba, m, &mut buf[..m * 128]);
        }
    }
    if r.is_ok() {
        keep(&buf[..m * 128]);
    }
    unlock();
    r.map(|_| m)
}

// Who sets the pace of a long read: each look at the host's buffer during a
// multi-block read is counted as empty (the card had not delivered: the card
// or its clock sets the pace), nearly full (the card had to wait for the
// host: the host's own reading sets it), or between.
static LOOKS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LOOKS_EMPTY: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LOOKS_FULL: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MOST_WORDS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static WORDS_READ: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// (looks, empty ones, nearly full ones, the most words one look found, MiB read) in multi-block reads so far.
pub fn pace() -> (u32, u32, u32, u32, u32) {
    use core::sync::atomic::Ordering::Relaxed;
    (LOOKS.load(Relaxed), LOOKS_EMPTY.load(Relaxed), LOOKS_FULL.load(Relaxed), MOST_WORDS.load(Relaxed), (WORDS_READ.load(Relaxed) / 262_144) as u32)
}

fn read_blocks_locked(c: &Card, lba: u64, n: usize, buf: &mut [u32]) -> Result<(), SdErr> {
    if crate::board::VM {
        return crate::virtio::read_sectors(lba, &mut buf[..n * 128]).map_err(SdErr::Emmc);
    }
    if c.emmc {
        return crate::emmc::read_sectors(lba, &mut buf[..n * 128]).map_err(SdErr::Emmc);
    }
    wr(BASE + CTRL, rd(BASE + CTRL) | 0x2);
    let _ = poll_us(10_000, || rd(BASE + CTRL) & 0x2 == 0);
    wr(BASE + BLKSIZ, 512);
    wr(BASE + BYTCNT, (512 * n) as u32);
    cmd(18, block_arg(c, lba), CMD_RESP | CMD_CHECK_CRC | CMD_DATA | CMD_AUTO_STOP)?;
    let total = n * 128;
    let mut got = 0usize;
    let mut ok = true;
    let d = crate::time::Deadline::after_us(2_000_000);
    let (mut looks, mut empty, mut full) = (0u32, 0u32, 0u32);
    let mut most = MOST_WORDS.load(core::sync::atomic::Ordering::Relaxed);
    while got < total {
        let avail = fifo_count() as usize;
        looks += 1;
        if avail == 0 {
            empty += 1;
            let st = rd(BASE + RINTSTS);
            if st & INT_DATA_ERR != 0 || d.expired() {
                ok = false;
                break;
            }
            continue;
        }
        if avail as u32 > most {
            most = avail as u32;
        }
        if avail as u32 * 8 >= most * 7 {
            full += 1;
        }
        for _ in 0..avail.min(total - got) {
            buf[got] = rd(BASE + FIFO);
            got += 1;
        }
    }
    {
        use core::sync::atomic::Ordering::Relaxed;
        LOOKS.fetch_add(looks, Relaxed);
        LOOKS_EMPTY.fetch_add(empty, Relaxed);
        LOOKS_FULL.fetch_add(full, Relaxed);
        MOST_WORDS.fetch_max(most, Relaxed);
        WORDS_READ.fetch_add(got as u64, Relaxed);
    }
    let done = poll_us(500_000, || rd(BASE + RINTSTS) & (INT_DTO | INT_DATA_ERR) != 0);
    // auto-stop: wait for the command (stop) to complete as well
    let _ = poll_us(500_000, || rd(BASE + RINTSTS) & (1 << 14) != 0 || rd(BASE + RINTSTS) & INT_DATA_ERR != 0);
    let st = rd(BASE + RINTSTS);
    wr(BASE + RINTSTS, 0xFFFF_FFFF);
    if !ok || !done || st & INT_DATA_ERR != 0 {
        keep_status(st | if !done { 1 << 31 } else { 0 } | if !ok { 1 << 30 } else { 0 });
        return Err(SdErr::DataError(st));
    }
    Ok(())
}

/// Read one 512-byte block into `buf` (128 words), polling the FIFO.
pub fn read_block(c: &Card, lba: u64, buf: &mut [u32; 128]) -> Result<(), SdErr> {
    lock();
    let mut r = read_block_locked(c, lba, buf);
    if let Err(e) = r {
        if halve_after(e) {
            r = read_block_locked(c, lba, buf);
        }
    }
    unlock();
    r
}

fn read_block_locked(c: &Card, lba: u64, buf: &mut [u32; 128]) -> Result<(), SdErr> {
    if crate::board::VM {
        return crate::virtio::read_sectors(lba, &mut buf[..]).map_err(SdErr::Emmc);
    }
    if c.emmc {
        return crate::emmc::read_sectors(lba, &mut buf[..]).map_err(SdErr::Emmc);
    }
    wr(BASE + CTRL, rd(BASE + CTRL) | 0x2); // FIFO reset
    let _ = poll_us(10_000, || rd(BASE + CTRL) & 0x2 == 0);
    wr(BASE + BLKSIZ, 512);
    wr(BASE + BYTCNT, 512);
    cmd(17, block_arg(c, lba), CMD_RESP | CMD_CHECK_CRC | CMD_DATA)?;
    let mut got = 0usize;
    let mut ok = true;
    let d = crate::time::Deadline::after_us(1_000_000);
    while got < 128 {
        let n = fifo_count() as usize;
        if n == 0 {
            let st = rd(BASE + RINTSTS);
            if st & INT_DATA_ERR != 0 {
                ok = false;
                break;
            }
            if d.expired() {
                ok = false;
                break;
            }
            continue;
        }
        for _ in 0..n.min(128 - got) {
            buf[got] = rd(BASE + FIFO);
            got += 1;
        }
    }
    let done = poll_us(500_000, || rd(BASE + RINTSTS) & (INT_DTO | INT_DATA_ERR) != 0);
    let st = rd(BASE + RINTSTS);
    wr(BASE + RINTSTS, INT_DTO | INT_DATA_ERR | (1 << 5) | (1 << 4));
    if !ok || !done || st & INT_DATA_ERR != 0 {
        keep_status(st | if !done { 1 << 31 } else { 0 } | if !ok { 1 << 30 } else { 0 });
        return Err(SdErr::DataError(st));
    }
    Ok(())
}

/// Write `n` consecutive blocks (CMD25, host auto-stop) from `buf`
/// (n * 128 words), feeding the FIFO as it drains. n <= 256. Mirrors
/// read_blocks; callers verify by reading back (overlay.rs).
pub fn write_blocks(c: &Card, lba: u64, n: usize, buf: &[u32]) -> Result<(), SdErr> {
    let n = n.min(256).min(buf.len() / 128);
    if n == 0 {
        return Ok(());
    }
    lock();
    let mut r = write_blocks_locked(c, lba, n, buf);
    if let Err(e) = r {
        if halve_after(e) {
            r = write_blocks_locked(c, lba, n, buf);
        }
    }
    unlock();
    r
}

fn write_blocks_locked(c: &Card, lba: u64, n: usize, buf: &[u32]) -> Result<(), SdErr> {
    if crate::board::VM {
        return crate::virtio::write_sectors(lba, &buf[..n * 128]).map_err(SdErr::Emmc);
    }
    if c.emmc {
        return crate::emmc::write_sectors(lba, &buf[..n * 128]).map_err(SdErr::Emmc);
    }
    wr(BASE + CTRL, rd(BASE + CTRL) | 0x2);
    let _ = poll_us(10_000, || rd(BASE + CTRL) & 0x2 == 0);
    wr(BASE + BLKSIZ, 512);
    wr(BASE + BYTCNT, (512 * n) as u32);
    let total = n * 128;
    let mut put = 0usize;
    // preload the FIFO (depth 256 words), then issue the write
    while put < total && put < 256 {
        wr(BASE + FIFO, buf[put]);
        put += 1;
    }
    cmd(25, block_arg(c, lba), CMD_RESP | CMD_CHECK_CRC | CMD_DATA | CMD_WRITE | CMD_AUTO_STOP)?;
    let mut ok = true;
    let d = crate::time::Deadline::after_us(4_000_000);
    while put < total {
        let room = 256usize.saturating_sub(fifo_count() as usize);
        if room == 0 {
            let st = rd(BASE + RINTSTS);
            if st & INT_DATA_ERR != 0 || d.expired() {
                ok = false;
                break;
            }
            continue;
        }
        for _ in 0..room.min(total - put) {
            wr(BASE + FIFO, buf[put]);
            put += 1;
        }
    }
    let done = poll_us(2_000_000, || rd(BASE + RINTSTS) & (INT_DTO | INT_DATA_ERR) != 0);
    // auto-stop: wait for the stop command to complete as well
    let _ = poll_us(500_000, || rd(BASE + RINTSTS) & (1 << 14) != 0 || rd(BASE + RINTSTS) & INT_DATA_ERR != 0);
    let st = rd(BASE + RINTSTS);
    wr(BASE + RINTSTS, 0xFFFF_FFFF);
    if !ok || !done || st & INT_DATA_ERR != 0 {
        keep_status(st | if !done { 1 << 31 } else { 0 } | if !ok { 1 << 30 } else { 0 });
        return Err(SdErr::DataError(st));
    }
    // wait for the card to finish programming
    if !poll_us(2_000_000, || rd(BASE + STATUS) & STATUS_DATA_BUSY == 0) {
        return Err(SdErr::Busy);
    }
    Ok(())
}

/// Write one 512-byte block from `buf`.
pub fn write_block(c: &Card, lba: u64, buf: &[u32; 128]) -> Result<(), SdErr> {
    lock();
    let mut r = write_block_locked(c, lba, buf);
    if let Err(e) = r {
        if halve_after(e) {
            r = write_block_locked(c, lba, buf);
        }
    }
    unlock();
    r
}

fn write_block_locked(c: &Card, lba: u64, buf: &[u32; 128]) -> Result<(), SdErr> {
    if crate::board::VM {
        return crate::virtio::write_sectors(lba, &buf[..]).map_err(SdErr::Emmc);
    }
    if c.emmc {
        return crate::emmc::write_sectors(lba, &buf[..]).map_err(SdErr::Emmc);
    }
    wr(BASE + CTRL, rd(BASE + CTRL) | 0x2);
    let _ = poll_us(10_000, || rd(BASE + CTRL) & 0x2 == 0);
    wr(BASE + BLKSIZ, 512);
    wr(BASE + BYTCNT, 512);
    // preload the FIFO (depth 256 words) then issue the write
    for w in buf.iter() {
        wr(BASE + FIFO, *w);
    }
    cmd(24, block_arg(c, lba), CMD_RESP | CMD_CHECK_CRC | CMD_DATA | CMD_WRITE)?;
    let done = poll_us(1_000_000, || rd(BASE + RINTSTS) & (INT_DTO | INT_DATA_ERR) != 0);
    let st = rd(BASE + RINTSTS);
    wr(BASE + RINTSTS, INT_DTO | INT_DATA_ERR | (1 << 5) | (1 << 4));
    if !done || st & INT_DATA_ERR != 0 {
        keep_status(st | if !done { 1 << 31 } else { 0 });
        return Err(SdErr::DataError(st));
    }
    // wait for the card to finish programming
    if !poll_us(1_000_000, || rd(BASE + STATUS) & STATUS_DATA_BUSY == 0) {
        return Err(SdErr::Busy);
    }
    Ok(())
}

static mut TUNE_REF: [u32; 8192] = [0; 8192];
static mut TUNE_TRY: [u32; 8192] = [0; 8192];

/// Pick the fastest data clock that reads correctly: a 32 KiB reference is
/// read at the safe divider, then re-read at faster ones (bypass first) and
/// compared; the one chosen must then carry the eight measuring reads as
/// well. Returns (divider, KiB/s measured at the chosen one).
pub fn tune(c: &Card, lba: u64) -> (u32, u64) {
    let r = unsafe { &mut *core::ptr::addr_of_mut!(TUNE_REF) };
    let t = unsafe { &mut *core::ptr::addr_of_mut!(TUNE_TRY) };
    if set_data_div(DIV_DATA).is_err() || read_blocks(c, lba, 64, r).is_err() {
        let _ = set_data_div(DIV_DATA);
        return (DIV_DATA, 0);
    }
    let mut best = DIV_DATA;
    // within the card's mode: 50 MHz in high speed, 25 MHz in default speed
    // (a clock that is not known, card_hz 0, is tried as it comes: the boot
    // loader's)
    let max_hz: u64 = if HIGH_SPEED.load(core::sync::atomic::Ordering::Relaxed) { 50_000_000 } else { 25_000_000 };
    for div in [0u32, 1, 2, 3].iter() {
        if card_hz(*div) > max_hz && card_hz(*div) != 0 {
            continue;
        }
        if set_data_div(*div).is_err() {
            continue;
        }
        let mut ok = true;
        for _ in 0..2 {
            match read_blocks(c, lba, 64, t) {
                Ok(()) if t[..] == r[..] => {}
                Ok(()) => {
                    ok = false;
                    break;
                }
                Err(_) => {
                    // the card may still be sending: stopped, and the host
                    // cleared, before the next divider is tried
                    lock();
                    recover();
                    unlock();
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            best = *div;
            break;
        }
    }
    if set_data_div(best).is_err() {
        let _ = set_data_div(DIV_DATA);
        best = DIV_DATA;
    }
    // measure: eight more reads at the divider chosen. One that fails after
    // all gives that divider up for the next slower one, measured afresh
    // (down to the safe divider, which the reference read was made at)
    loop {
        let t0 = crate::time::cntpct();
        let mut bytes = 0u64;
        let mut failed = false;
        for k in 0..8u64 {
            if read_blocks(c, lba + k * 64, 64, t).is_err() {
                failed = true;
                break;
            }
            bytes += 32768;
        }
        let us = crate::time::us_since(t0).max(1);
        if !failed || best >= DIV_DATA {
            return (best, bytes * 1000 / us);
        }
        lock();
        recover();
        unlock();
        best += 1;
        if set_data_div(best).is_err() {
            let _ = set_data_div(DIV_DATA);
            best = DIV_DATA;
        }
    }
}

/// MBR partition entry: (type, first LBA, sectors).
/// SWITCH_FUNC (CMD6): the card's 64-byte function status. The 64 bytes arrive most-significant
/// first and land little-endian in words: byte 13 bit 1 (SD spec bit 401,
/// group 1 function 1 = high speed, 50 MHz) is word 3 bit 9. Facts for the
/// switch.
/// SWITCH_FUNC (CMD6) mode 1: function group 1 to `f` (1 = high speed, up
/// to 50 MHz; 0 = default speed, up to 25 MHz). True when the card's status
/// says group 1 is now `f` (bits 379:376: the low nibble of status byte 16,
/// word 4 as the host delivers it). A refused or unconfirmed switch is false.
pub fn switch_set(c: &Card, f: u32) -> Result<bool, SdErr> {
    let w = switch_cmd(c, 0x80FF_FFF0 | (f & 0xF))?;
    // the card takes the new timing 8 clocks after the status: a few microseconds
    crate::time::delay_us(10);
    Ok(w[4] & 0xF == (f & 0xF))
}

/// High-speed mode on the card (set by the boot after switch_set): the card
/// clock may go to 50 MHz; in default speed it stays at or below 25 MHz.
static HIGH_SPEED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn set_high_speed(on: bool) {
    HIGH_SPEED.store(on, core::sync::atomic::Ordering::Relaxed);
}

// ---------------------------------------------------------------- the card's clock
// The host's input clock ("ciu") is the firmware's to set (SCMI; on the
// RK3588 its divider sits in the secure clock unit, SECURECRU_CLKSEL_CON03,
// where HOM3OS cannot write), and Rockchip's controller halves it ahead of
// its own divider (dw_mmc-rockchip.c: RK3288_CLKGEN_DIV 2): with that divider
// bypassed the card's clock is ciu / 2.
//
// U-Boot asks the firmware for the card's own rate (rockchip_dw_mmc.c:
// clk_set_rate(&priv->clk, freq); 50 MHz in high speed, of which the firmware
// gives 49.5), so it hands the card over at 24.75 MHz: 9 to 10 MiB/s, where
// 24.75 MHz carries 11.8 at the most. Linux asks for twice the card's rate,
// and the card then runs at 49.5 MHz in high speed (ciu 99 MHz, its drive
// phase 90 degrees, its sample phase 0). The boot's speed stage below asks the
// same of the firmware.
//
// CLKSEL_CON172 of the main clock unit is not this host's source: it is the
// SDIO host's.

/// The host's input clock in Hz as the firmware last gave it; 0 = not known
/// (a tree that does not name it as the firmware's).
static CCLK: AtomicU64 = AtomicU64::new(0);
/// CCLK is a rate the input clock is at or under, not its rate (the
/// firmware stopped answering after a change that was undone).
static BOUND: AtomicBool = AtomicBool::new(false);
/// The input clock's rate as the boot loader left it, when the speed stage
/// changed it (0 = it did not): asked for again before the whole machine
/// goes to HOM3 Linux (`clock_as_found`).
static FOUND: AtomicU64 = AtomicU64::new(0);

/// The card clock a divider gives: Rockchip's controller halves its input,
/// then CLKDIV n divides by 2n (0 = bypass). 0 when the input is not known.
pub fn card_hz(div: u32) -> u64 {
    let ciu = CCLK.load(Ordering::Acquire) / 2;
    if div == 0 { ciu } else { ciu / (2 * div as u64) }
}

// The card clock's two phases, in the main clock unit (clk-rk3588.c:
// MMC(SCLK_SDMMC_DRV, .., RK3588_SDMMC_CON0, 1) and MMC(SCLK_SDMMC_SAMPLE, ..,
// RK3588_SDMMC_CON1, 1); clk.h: 0xC30 and 0xC34; clk-mmc-phase.c: an 11-bit
// field from bit 1, written with its mask in the register's top half).
const CRU_SDMMC_CON0: usize = 0xFD7C_0C30; // when the host drives its lines
const CRU_SDMMC_CON1: usize = 0xFD7C_0C34; // when it samples the card's
const PHASE_SHIFT: u32 = 1;
const PHASE_FIELD: u32 = 0x7FF;

fn phase_field(reg: usize) -> u32 {
    (rd(reg) >> PHASE_SHIFT) & PHASE_FIELD
}

/// A phase field in degrees at a card clock of `hz` (clk-mmc-phase.c):
/// quarter turns in its low two bits; with bit 10 set, bits 9:2 count delay
/// elements of about 60 ps each on top.
pub fn phase_degrees(field: u32, hz: u64) -> u32 {
    let mut deg = (field & 3) * 90;
    if field & (1 << 10) != 0 {
        let n = ((field >> 2) & 0xFF) as u64;
        deg += ((n * 60 * 360 * hz + 500_000_000_000) / 1_000_000_000_000) as u32;
    }
    deg % 360
}

/// What one read of a register of the host costs, in nanoseconds (the mean
/// of 2048 reads of its status): a word of the host's buffer read by hand
/// costs this much, which bounds how fast a card can be read that way.
pub fn reg_read_ns() -> u32 {
    const N: u64 = 2048;
    let f = crate::time::cntfrq().max(1);
    let t0 = crate::time::cntpct();
    for _ in 0..N {
        let _ = rd(BASE + STATUS);
    }
    let dt = crate::time::cntpct().wrapping_sub(t0);
    (dt * 1_000_000_000 / f / N) as u32
}

/// What the speed stage did about the host's input clock.
#[derive(Clone, Copy, PartialEq)]
enum Clocked {
    /// not the firmware's in this board's tree: not known, nothing done
    NotFirmware,
    /// left as found, by the command line
    Kept,
    /// the card's mode in full already
    Full,
    /// asked for and given: the rate now
    Set(u64),
    /// asked for and not given: why, and the rate now if the firmware says
    Refused(&'static str, Option<u64>),
}

/// The host's input clock asked of the firmware, with the card's clock
/// stopped around the change and the host held (no transfer in flight), and
/// the two phases set to what Linux's driver gives every mode up to high
/// speed: the drive phase a quarter turn, the sample phase none
/// (dw_mci_rk3288_set_ios). Anything but a rate at or under the one asked
/// for is undone: the rate found is asked for again, and the phases stay as
/// they were found.
fn retime(found: u64, want: u64) -> Clocked {
    lock();
    let div = data_div();
    if update_clock(div, false).is_err() {
        let _ = update_clock(div, true);
        unlock();
        return Clocked::Refused("the card's clock could not be stopped for the change", Some(found));
    }
    let asked = crate::cpufreq::card_clock_set(want);
    let out = match (asked, crate::cpufreq::card_clock_hz()) {
        (Ok(()), Some(n)) if n <= want => {
            crate::mmio::hiword(CRU_SDMMC_CON0, PHASE_FIELD << PHASE_SHIFT, 1 << PHASE_SHIFT);
            crate::mmio::hiword(CRU_SDMMC_CON1, PHASE_FIELD << PHASE_SHIFT, 0);
            CCLK.store(n, Ordering::Release);
            FOUND.store(found, Ordering::Release);
            Clocked::Set(n)
        }
        (asked, given) => {
            let why = match (asked, given) {
                (Err(e), _) => e,
                (Ok(()), Some(_)) => "the firmware gave more than was asked for",
                (Ok(()), None) => "the firmware did not say what it gave",
            };
            let _ = crate::cpufreq::card_clock_set(found);
            // what the firmware says now. If it does not say, the higher of
            // the two rates is reckoned with, as a bound: no divider is then
            // chosen that could be above the card's mode
            let now = crate::cpufreq::card_clock_hz();
            CCLK.store(now.unwrap_or(found.max(want)), Ordering::Release);
            BOUND.store(now.is_none(), Ordering::Release);
            Clocked::Refused(why, now)
        }
    };
    let _ = update_clock(div, true);
    unlock();
    out
}

/// The host held for the handoff's last word to it, if it comes free within
/// 200 ms (nothing reads the card by then: the app is ended and the window
/// is not running; a thread that still held it must not stop the handoff).
fn lock_soon() -> bool {
    let d = crate::time::Deadline::after_us(200_000);
    loop {
        let got = take(me());
        if got || d.expired() {
            return got;
        }
        if crate::sched::enabled() {
            crate::sched::pause();
        }
    }
}

/// Before the whole machine goes to HOM3 Linux: the host's input clock asked
/// back to the rate the boot loader left it at, with the card's clock stopped
/// around the change and the safe divider set, so the kernel meets the
/// card's clocking as a boot loader leaves it (the two phases go back with the
/// journal's registers). HOM3OS reads nothing from the card after this.
/// (the rate asked back, the firmware's rate afterwards), in Hz; None when
/// the speed stage had not changed the clock, or the host did not come
/// free: nothing is asked then.
pub fn clock_as_found() -> Option<(u64, u64)> {
    let found = FOUND.swap(0, Ordering::AcqRel);
    if found == 0 || !lock_soon() {
        return None;
    }
    RAISED.store(false, Ordering::Release);
    if update_clock(DIV_DATA, false).is_ok() {
        let _ = crate::cpufreq::card_clock_set(found);
        if let Some(n) = crate::cpufreq::card_clock_hz() {
            CCLK.store(n, Ordering::Release);
        }
    }
    if update_clock(DIV_DATA, true).is_ok() {
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(DIV_NOW), DIV_DATA) };
    }
    unlock();
    Some((found, CCLK.load(Ordering::Acquire)))
}

/// The boot's card speed stage. The card's high-speed mode first; then the
/// host's input clock from the firmware at twice what that mode allows the
/// card (the controller halves it) with the phases Linux's driver sets;
/// then the fastest divider that reads back the same as a slow reference
/// read (`tune`); then the facts, into the log. `keep` leaves the clock and
/// the phases as the boot loader set them, without a call to the firmware
/// (hom3os.cardclock=off, and the recovery entries' hom3os.cpufreq=off: the
/// boot then does not look the host's clocks up either). A clock the firmware does not run,
/// or refuses to change, is left as found: the card then runs at the boot
/// loader's rate. Nothing here outlasts a restart: the firmware's rate is set
/// again by the boot loader, and the card's mode by its next start.
pub fn speed_stage(c: &Card, lba: u64, keep: bool) {
    let hs = matches!(switch_set(c, 1), Ok(true));
    set_high_speed(hs);
    let max_hz: u64 = if hs { 50_000_000 } else { 25_000_000 };
    // kept as the boot loader set it: the firmware is not even asked
    let found = if keep { None } else { crate::cpufreq::card_clock_hz() };
    let drive0 = phase_field(CRU_SDMMC_CON0);
    let sample0 = phase_field(CRU_SDMMC_CON1);
    let did = match found {
        None if keep => Clocked::Kept,
        None => Clocked::NotFirmware,
        Some(f) => {
            CCLK.store(f, Ordering::Release);
            if f / 2 <= max_hz && f / 2 * 10 >= max_hz * 9 {
                Clocked::Full
            } else {
                retime(f, 2 * max_hz)
            }
        }
    };
    let (div, kibs) = tune(c, lba);
    RAISED.store(matches!(did, Clocked::Set(n) if n > found.unwrap_or(0)), Ordering::Release);
    let khz = |hz: u64| crate::put_u64(hz / 1000);
    crate::puts("    card: ");
    crate::puts(if hs { "high-speed mode" } else { "default-speed mode (the switch to high speed did not take)" });
    if card_hz(div) != 0 {
        crate::puts(if BOUND.load(Ordering::Acquire) { ", clock at most " } else { ", clock " });
        khz(card_hz(div));
        crate::puts(" kHz");
    } else {
        crate::puts(", clock not known");
    }
    crate::puts(if hs { " (high speed allows 50000)" } else { " (default speed allows 25000)" });
    crate::puts("; ");
    if div == 0 {
        crate::puts("bypass (host input clock)");
    } else {
        crate::puts("divider ");
        crate::put_dec(div);
    }
    crate::puts(" (");
    crate::put_u64(kibs / 1024);
    crate::puts(" MiB/s)\n");
    crate::puts("    card clock: ");
    if let Some(f) = found {
        crate::puts("the firmware's (SCMI clock ");
        crate::put_dec(crate::cpufreq::card_clock_id().unwrap_or(0));
        crate::puts("), found at ");
        khz(f);
        crate::puts(" kHz (");
        khz(f / 2);
        crate::puts(" at the card)");
    }
    match did {
        Clocked::NotFirmware => crate::puts("not the firmware's in this board's tree: left as the boot loader set it, its rate not known here\n"),
        Clocked::Kept => crate::puts("left as the boot loader set it, and the firmware not asked what that is (hom3os.cardclock=off, or a recovery entry's hom3os.cpufreq=off)\n"),
        Clocked::Full => crate::puts(": the card's mode in full already, left as it is\n"),
        Clocked::Set(n) => {
            crate::puts("; asked for ");
            khz(2 * max_hz);
            crate::puts(", given ");
            khz(n);
            crate::puts(" (");
            khz(n / 2);
            crate::puts(" at the card); drive phase 90 and sample phase 0 degrees, as Linux sets them (found ");
            crate::put_dec(phase_degrees(drive0, found.unwrap_or(0) / 2));
            crate::puts(" and ");
            crate::put_dec(phase_degrees(sample0, found.unwrap_or(0) / 2));
            crate::puts(")");
            if div != 0 {
                crate::puts("; at ");
                khz(n / 2);
                crate::puts(" kHz the card's reads failed or did not come back the same: the host's divider keeps it at ");
                khz(card_hz(div));
            }
            crate::puts("\n");
        }
        Clocked::Refused(why, now) => {
            crate::puts("; ");
            khz(2 * max_hz);
            crate::puts(" asked for and not given (");
            crate::puts(why);
            crate::puts("): ");
            match now {
                Some(n) => {
                    crate::puts("the firmware's rate is ");
                    khz(n);
                    crate::puts(" now");
                }
                None => {
                    crate::puts("the rate found was asked for again, and the firmware does not say its rate now; it is reckoned at no more than ");
                    khz(CCLK.load(Ordering::Acquire));
                }
            }
            crate::puts(", the phases as found\n");
        }
    }
    let ns = reg_read_ns();
    crate::puts("    card host: one register read takes ");
    crate::put_dec(ns);
    crate::puts(" ns, so reading its buffer word by word tops out near ");
    crate::put_dec(if ns == 0 { 0 } else { 3815 / ns });
    crate::puts(" MiB/s");
    if let Some(b) = crate::cpufreq::card_bus_hz() {
        crate::puts("; its bus clock ");
        khz(b);
        crate::puts(" kHz (the firmware's)");
    }
    crate::puts("\n");
}

fn switch_cmd(c: &Card, arg: u32) -> Result<[u32; 16], SdErr> {
    let _ = c;
    lock();
    wr(BASE + CTRL, rd(BASE + CTRL) | 0x2);
    let _ = poll_us(10_000, || rd(BASE + CTRL) & 0x2 == 0);
    wr(BASE + BLKSIZ, 64);
    wr(BASE + BYTCNT, 64);
    let r = cmd(6, arg, CMD_RESP | CMD_CHECK_CRC | CMD_DATA);
    let mut out = [0u32; 16];
    let mut got = 0usize;
    let mut ok = r.is_ok();
    let d = crate::time::Deadline::after_us(500_000);
    while ok && got < 16 {
        let avail = fifo_count() as usize;
        if avail == 0 {
            if rd(BASE + RINTSTS) & INT_DATA_ERR != 0 || d.expired() {
                ok = false;
            }
            continue;
        }
        for _ in 0..avail.min(16 - got) {
            out[got] = rd(BASE + FIFO);
            got += 1;
        }
    }
    let done = poll_us(200_000, || rd(BASE + RINTSTS) & (INT_DTO | INT_DATA_ERR) != 0);
    let st = rd(BASE + RINTSTS);
    wr(BASE + RINTSTS, 0xFFFF_FFFF);
    wr(BASE + BLKSIZ, 512);
    unlock();
    if !ok || !done || st & INT_DATA_ERR != 0 {
        return Err(SdErr::DataError(st));
    }
    Ok(out)
}

pub fn mbr_partitions(sector0: &[u32; 128]) -> [(u8, u32, u32); 4] {
    let b = |i: usize| ((sector0[i / 4] >> ((i % 4) * 8)) & 0xFF) as u8;
    let le32 = |i: usize| (b(i) as u32) | ((b(i + 1) as u32) << 8) | ((b(i + 2) as u32) << 16) | ((b(i + 3) as u32) << 24);
    let mut out = [(0u8, 0u32, 0u32); 4];
    if b(510) != 0x55 || b(511) != 0xAA {
        return out;
    }
    for p in 0..4 {
        let e = 446 + p * 16;
        out[p] = (b(e + 4), le32(e + 8), le32(e + 12));
    }
    out
}

/// Highest sector used by any MBR partition (0 when no table), so HOM3OS's
/// own region can be placed safely beyond the image.
pub fn mbr_end(sector0: &[u32; 128]) -> u64 {
    let mut end = 0u64;
    for (t, start, len) in mbr_partitions(sector0).iter() {
        if *t != 0 && *len != 0 {
            let e = *start as u64 + *len as u64;
            if e > end {
                end = e;
            }
        }
    }
    end
}
