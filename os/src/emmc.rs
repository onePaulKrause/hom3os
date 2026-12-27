//! The module's eMMC (FET3588-C: the RK3588's SD host controller at
//! 0xFE2E_0000, a Synopsys DesignWare "DWCMSHC" that follows the SD Host
//! Controller specification), brought up by HOM3OS itself at its full speed,
//! read, and written only where it was opened for writing.
//!
//! A board may have no card slot: its storage is then the module's eMMC. Two
//! uses of it:
//!   the disk         HOM3OS was started from the eMMC and lives on it
//!                    (hom3os.disk=emmc on the start's command line: the
//!                    startup menu the install puts on the eMMC carries it):
//!                    `open_disk`, before any thread runs; sd.rs hands every
//!                    read and write of the disk here, under its own lock
//!   beside the card  HOM3OS lives on the card: the eMMC is brought up in the
//!                    background (`start`), read by `emmc`, and copied,
//!                    written and put back by the install (install.rs)
//!
//! It is brought up from the device's idle state, the way Linux does on this
//! chip:
//!
//!   the controller   its five resets pulsed, its own reset, bus power on
//!   identification   375 kHz, one data line: GO_IDLE_STATE, SEND_OP_COND,
//!                    ALL_SEND_CID, SET_RELATIVE_ADDR, SELECT, SEND_EXT_CSD
//!   HS400 ES         8 data lines on both clock edges at 200 MHz
//!                    (198 from GPLL), the controller's DLL locked, data and
//!                    responses taken on the strobe the eMMC drives, so
//!                    nothing is tuned: what Forlinx's own tree runs this
//!                    eMMC at (mmc-hs400-enhanced-strobe), in Linux's order
//!                    (mmc_select_hs400es)
//!   HS200            8 data lines, then HS200 at the device, the controller's
//!                    DLL locked at 200 MHz, its sampling point found by
//!                    tuning (SEND_TUNING_BLOCK_HS200)
//!   transfers        up to 1023 sectors a command (SET_BLOCK_COUNT, then
//!                    READ_MULTIPLE_BLOCK or WRITE_MULTIPLE_BLOCK) by the
//!                    controller's own DMA: the bring-up's into the device
//!                    DMA window, the disk's straight into the reader's
//!                    memory where the DMA can go there (below 4 GiB, whole
//!                    cache lines), else through a place of its own
//!   proof            the partition table's own checksums, and the same
//!                    sectors read twice, timed on the bus and compared
//!
//! A step that does not hold ends that attempt and the next one starts from
//! the device's idle state at the next mode down: HS400 with the enhanced
//! strobe, then HS200, then high speed (52 MHz, 8 lines), then the backward
//! compatible mode (26 MHz, one line). Between uses the card clock is off,
//! as Linux's runtime suspend of this controller leaves it; at HS200 a CRC
//! error has the sampling point found again before the read is asked again,
//! as Linux's mmc core does.
//!
//! What can change the eMMC, by construction:
//! - a command that is not a data write leaves from one place (`send`), which
//!   asks `allowed` first: no command that writes, erases, locks, protects or
//!   sets a password is on that list, so none can be sent there, whatever the
//!   rest of this file asks for
//! - a data write leaves from one other place (`send_write`), which asks
//!   `writable` first: every sector of it must lie in a range that
//!   `open_for_writing` opened, and no range reaches the module's first stage
//!   (Rockchip's DDR init and SPL, in the sectors from 34 up to 0x4000).
//!   Nothing is open until HOM3OS has found its own partitions on the disk it
//!   was started from, or the install opens the one place it writes next
//! - the device's boot areas, its RPMB, its protections and its one-time
//!   settings have no command here at all
//! - SWITCH (CMD6) is allowed five arguments only, all on two bytes of the
//!   EXT_CSD: the bus width (183) to 8 lines, or to 8 lines on both edges
//!   with the strobe, and the timing (185) to high speed, HS200 or HS400.
//!   JEDEC defines both bytes as lost at the next reset or power cycle; the
//!   boot ROM starts the device from GO_IDLE_STATE at every start, so what
//!   HOM3OS sets is gone before Forlinx's own system runs again. The bytes
//!   that keep their value (the boot configuration 179, the reset pin's
//!   function 162, the write protections 171 and 173, the partitioning) have
//!   no argument on the list
//! - the device's reset pin is never driven and its power is never switched;
//!   the host's eMMC control register is only ever read and written back with
//!   bit 0 (the card is an eMMC) or bit 8 (the enhanced strobe) changed
//!
//! Where it runs: in a kernel thread of its own on cores 1 to 3 (as the
//! read-ahead does, warm.rs), started beside the app, so the boot waits for
//! none of it. The registers the handoff journal puts back (the clock unit's
//! and the pins') get their first write on the boot's own thread (`start`),
//! where no display bring-up can be marking them as its own. `stop` ends the
//! thread before the machine goes over to HOM3 Linux (a core that runs a
//! thread is never turned off) or a restart, and `quiesce` then puts the
//! device back in its idle state (GO_IDLE_STATE at 375 kHz, the state a
//! power-up leaves it in, which the boot ROM reads Forlinx's first stage
//! from at the next start) and leaves the card clock off; HOM3's tree keeps
//! this controller off for HOM3 Linux.
//! `hom3os.emmc=off`, the startup menu's recovery entries and a start that
//! goes straight to HOM3 Linux leave the eMMC alone altogether, where HOM3OS
//! lives on the card. On the eMMC as the disk none of that applies: it is
//! brought up once, its card clock stays on, `stop` does nothing (the save at
//! a restart or a hand-over still needs it), and `quiesce` is its last word.
//! A transfer that fails twice there has the device brought up again at the
//! next mode down, once and said, and is asked once more.
//!
//! The registers (every access a whole 32-bit word) and the sequence are
//! from the SD Host Controller specification (version 3.00 and later), JEDEC
//! JESD84-B51, and Linux's drivers/mmc/host/sdhci.c, drivers/mmc/core/mmc.c
//! and sdhci-of-dwcmshc.c (the rk35xx part; its 2026 order: the card clock
//! off while the DLL is set; its RK3588 HS400 taps), cross-checked with
//! U-Boot's rockchip_sdhci.c (whose own HS400 taps are tried second).

use crate::board;
use crate::mmio::{hiword, poll_us, rd, wr};
use crate::rk3588 as soc;
use crate::{exc, puts, sched, time};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

pub const BASE: usize = 0xFE2E_0000;
/// Where reads land: the last 512 KiB of the device DMA window (main.rs
/// checks that nothing else of the window reaches it). It begins on a
/// 512 KiB boundary of memory, where the controller's DMA wants one.
pub const BOUNCE_OFF: usize = 0x18_0000;
pub const BOUNCE_LEN: usize = 0x8_0000;
/// Most sectors one read command asks for: one short of the 512 KiB after
/// which the controller's DMA stops and asks for its next address.
pub const MAX_BLOCKS: u32 = 1023;

// ---- SD Host Controller registers, as whole words ---------------------------
const SDMA: usize = 0x00; // where the DMA writes (version 3 layout)
const BLK: usize = 0x04; // block size and DMA boundary (low half), block count (high half)
const ARG: usize = 0x08;
const XFER_CMD: usize = 0x0C; // transfer mode (low half), command (high half)
const RESP0: usize = 0x10;
const BUF: usize = 0x20;
const PSTATE: usize = 0x24;
const HOST_PWR: usize = 0x28; // host control 1 (bits 0-7), power control (bits 8-15)
const CLK_RST: usize = 0x2C; // clock control (low half), data timeout (bits 16-19), software reset (bits 24-26)
const STATUS: usize = 0x30; // normal status (low half), error status (high half): write 1 to clear
const STATUS_EN: usize = 0x34;
const SIGNAL_EN: usize = 0x38;
const CTRL2: usize = 0x3C; // host control 2 in the high half
const CAPS: usize = 0x40;
const VENDOR_PTR: usize = 0xE8; // where the vendor's own registers begin (low 12 bits)
const VERSION: usize = 0xFC; // host controller version in the high half

const CMD_INHIBIT: u32 = 1 << 0;
const DAT_INHIBIT: u32 = 1 << 1;
const ST_CMD_DONE: u32 = 1 << 0;
const ST_XFER_DONE: u32 = 1 << 1;
const ST_DMA: u32 = 1 << 3;
const ST_BUF_RD: u32 = 1 << 5;
const ST_ERR: u32 = 1 << 15;
/// The status bits that latch: command and transfer done, the DMA boundary,
/// buffer read ready, and every error. Nothing is signalled as an interrupt.
const EN_ALL: u32 = 0x03FF_002B;
const RST_ALL: u32 = 1 << 24;
const RST_CMD: u32 = 1 << 25;
const RST_DAT: u32 = 1 << 26;
const CLK_INT_EN: u32 = 1 << 0;
const CLK_INT_STABLE: u32 = 1 << 1;
const CLK_CARD_EN: u32 = 1 << 2;
/// The longest data timeout the controller counts (2^27 of its 24 MHz timer
/// clock: 5.6 s); Linux uses it throughout on this controller.
const TIMEOUT: u32 = 0xE << 16;
const HOST_HISPD: u32 = 1 << 2;
const HOST_8BIT: u32 = 1 << 5;
const C2_UHS_MASK: u32 = 0x7 << 16;
const C2_SDR25: u32 = 0x1 << 16; // what Linux selects for MMC high speed
const C2_SDR104: u32 = 0x3 << 16; // and for HS200
const C2_HS400: u32 = 0x7 << 16; // DWCMSHC_CTRL_HS400, the DesignWare host's own mode number
const C2_VDD_180: u32 = 1 << 19;
const C2_EXEC_TUNING: u32 = 1 << 22;
const C2_TUNED_CLK: u32 = 1 << 23;
const CAP_SDMA: u32 = 1 << 22;

// command register (the high half of XFER_CMD)
const CMD_DATA: u32 = 1 << 5;
const CMD_ABORT: u32 = 3 << 6;
// transfer mode (the low half)
const XFER_DMA: u32 = 1 << 0;
const XFER_COUNT: u32 = 1 << 1;
const XFER_READ: u32 = 1 << 4;
const XFER_MULTI: u32 = 1 << 5;
/// The DMA boundary field of the block size register: 512 KiB.
const BOUNDARY_512K: u32 = 7 << 12;
const BOUNDARY: usize = 0x8_0000;
const _: () = assert!(BOUNCE_LEN == BOUNDARY && (MAX_BLOCKS as usize) * 512 < BOUNCE_LEN);
/// The disk's transfers whose memory the DMA cannot go to straight (not on a
/// cache line, or above 4 GiB) pass through here: 512 KiB of ordinary memory
/// at a place of its own in proc.rs's map (0xAE50_0000..0xAE58_0000), used
/// under the disk's lock.
pub const PASS_AT: usize = 0xAE50_0000;
pub const PASS_END: usize = PASS_AT + 0x8_0000;
/// Sectors one write command carries: 256 KiB, whole pieces of the flash.
const WRITE_BLOCKS: usize = 512;
const _: () = assert!(PASS_AT % BOUNDARY == 0 && PASS_END <= 0x1_0000_0000 && WRITE_BLOCKS <= MAX_BLOCKS as usize);

// ---- the DesignWare host's own registers on Rockchip (sdhci-of-dwcmshc.c) ---
const V_HOST_CTRL3: usize = 0x08; // from the vendor pointer
const V_EMMC_CTRL: usize = 0x2C; // DWCMSHC_EMMC_CONTROL: written only by `emmc_ctrl`
const V_ATCTRL: usize = 0x40;
/// EMMC_CONTROL's two bits HOM3OS changes: the card is an eMMC (the data
/// strobe reaches the host only then), and the enhanced strobe.
const EMMC_CARD_IS_EMMC: u32 = 1 << 0;
const EMMC_STROBE: u32 = 1 << 8;
const DLL_CTRL: usize = 0x800;
const DLL_RXCLK: usize = 0x804;
const DLL_TXCLK: usize = 0x808;
const DLL_STRBIN: usize = 0x80C;
const DLL_CMDOUT: usize = 0x810;
const DLL_STATUS0: usize = 0x840;
const DLL_START: u32 = 1 << 0;
const DLL_RESET: u32 = 1 << 1;
const DLL_BYPASS: u32 = 1 << 24;
const DLL_LOCKED: u32 = 1 << 8;
const DLL_TIMEOUT: u32 = 1 << 9;
const DLL_DLYENA: u32 = 1 << 27;
const DLL_TAP_FROM_SW: u32 = 1 << 24;
const DLL_TX_NO_INVERTER: u32 = 1 << 29;
const DLL_RXCLK_ORI_GATE: u32 = 1 << 31;
const DLL_STRBIN_DELAY_NUM_SEL: u32 = 1 << 26;
const DLL_CMDOUT_SRC_CLK_NEG: u32 = 1 << 28;
const DLL_CMDOUT_EN_SRC_CLK_NEG: u32 = 1 << 29;
const DLL_CMDOUT_BOTH_CLK_EDGE: u32 = 1 << 30;

/// The DLL's taps at 200 MHz: the receive clock, the transmit clock, and the
/// command line's (only HS400 sets that one; at HS200 it stays as the low
/// rates left it, 0).
#[derive(Clone, Copy)]
struct Taps {
    rx: u32,
    tx: u32,
    cmdout: u32,
    words: &'static str,
}

/// HS200 on this chip (dwcmshc_rk3568_set_clock): the transmit tap 0x10.
const TAPS_HS200: Taps = Taps { rx: DLL_DLYENA, tx: DLL_DLYENA | DLL_TAP_FROM_SW | DLL_TX_NO_INVERTER | 0x10, cmdout: 0, words: "" };
/// HS400 on the RK3588 as Linux sets it: the transmit tap at 90 degrees
/// (0xA), the command line from the clock's other edge with its own tap at
/// 90 degrees (0x8).
const TAPS_HS400_LINUX: Taps = Taps {
    rx: DLL_DLYENA,
    tx: DLL_DLYENA | DLL_TAP_FROM_SW | DLL_TX_NO_INVERTER | 0xA,
    cmdout: DLL_CMDOUT_SRC_CLK_NEG | DLL_CMDOUT_EN_SRC_CLK_NEG | DLL_DLYENA | DLL_TAP_FROM_SW | 0x8,
    words: "Linux's for this chip (transmit tap 0xa, command tap 0x8 from the other clock edge)",
};
/// HS400 on the RK3588 as U-Boot sets it (rk3588_data: transmit tap 0x9; the
/// command line on both clock edges; the receive clock's original gate): the
/// second try when Linux's does not hold.
const TAPS_HS400_UBOOT: Taps = Taps {
    rx: DLL_DLYENA | DLL_RXCLK_ORI_GATE,
    tx: DLL_DLYENA | DLL_TAP_FROM_SW | DLL_TX_NO_INVERTER | 0x9,
    cmdout: DLL_CMDOUT_SRC_CLK_NEG | DLL_CMDOUT_BOTH_CLK_EDGE | DLL_DLYENA | DLL_TAP_FROM_SW | 0x8,
    words: "U-Boot's (transmit tap 0x9, command tap 0x8 on both clock edges), after Linux's did not hold",
};

// ---- the clock unit (drivers/clk/rockchip/clk-rk3588.c) ---------------------
/// CLKSEL_CON(77) bits 15:14 choose cclk_emmc's source (0 GPLL, 1 CPLL,
/// 2 the 24 MHz oscillator), bits 13:8 its divider less one.
const SEL_CCLK: usize = 77;
/// CLKSEL_CON(78) bit 5 chooses bclk_emmc's source (0 GPLL, 1 CPLL), bits 4:0
/// its divider less one.
const SEL_BCLK: usize = 78;
/// CLKGATE_CON(31): hclk_nvm_root 0, aclk_nvm_root 1, hclk_nvm 2, hclk_emmc 4,
/// aclk_emmc 5, cclk_emmc 6, bclk_emmc 7, tmclk_emmc 8.
const GATE: usize = 31;
const GATE_BITS: u32 = 0x1F7;
/// SOFTRST_CON(31) bits 4-8: the controller's core, bus, axi, block and timer
/// resets (0x1f6, 0x1f4, 0x1f5, 0x1f7, 0x1f8 in the tree's numbering).
const RST_FIRST: u32 = 0x1F4;
const RST_BITS: u32 = 0x1F0;
/// GPIO2: A0 command, A1 clock, D0-D7 data (their pulls and drive in the
/// eMMC pins' own IOC, rk3588.rs pull_reg and drive_reg).
const PINS: [u32; 10] = [0, 1, 24, 25, 26, 27, 28, 29, 30, 31];
/// GPIO2_A2: the data strobe, from the device to the controller (HS400's).
const STROBE_PIN: u32 = 2;

const HZ_IDENT: u64 = 375_000;
const HZ_LEGACY: u64 = 26_000_000;
const HZ_HS: u64 = 52_000_000;
const HZ_HS200: u64 = 200_000_000;

/// The relative address an eMMC is given (it has no say in it): 1, as Linux
/// and U-Boot give it.
const RCA: u32 = 1;
/// SWITCH, write one byte of the EXT_CSD: (3 << 24) | index << 16 | value << 8 | 1.
const SW_WIDTH_8: u32 = 0x03B7_0201; // byte 183, BUS_WIDTH: 8 lines
const SW_DDR8_STROBE: u32 = 0x03B7_8601; // byte 183, BUS_WIDTH: 8 lines on both edges (6) with the strobe (0x80)
const SW_HS200: u32 = 0x03B9_0201; // byte 185, HS_TIMING: HS200
const SW_HS: u32 = 0x03B9_0101; // byte 185, HS_TIMING: high speed
const SW_HS400: u32 = 0x03B9_0301; // byte 185, HS_TIMING: HS400, driver type 0 (Linux picks none for this host)
const R1_SWITCH_ERROR: u32 = 1 << 7;
/// SEND_STATUS's bits that say a command, or the data written before it, went
/// wrong (JESD84-B51, the device status: 31-26, 24-19, 16, 15, 7).
const R1_ERRORS: u32 = 0xFDF9_8080;

const CMD_US: u64 = 100_000;
const DATA_US: u64 = 3_000_000;
/// A write, and the device programming it (Linux gives a write 3 s and more).
const WRITE_US: u64 = 10_000_000;
const STOP: &str = "stopped";
const REFUSED: &str = "not a command HOM3OS sends to the eMMC";
const SHUT: &str = "that place on the eMMC is not open for writing: refused";
const NO_DMA: &str = "no writes without the controller's DMA";

/// An answer no second asking and no slower mode changes.
fn final_word(e: &'static str) -> bool {
    e == STOP || e == REFUSED || e == SHUT || e == NO_DMA
}
const CRC: &str = "command CRC error";
const DATA_CRC: &str = "data CRC error";

/// What may be sent to the eMMC besides a data write. The one place such a
/// command leaves from asks here first. Not on the list, so never sent there:
/// every write (24, 25, 26, 27, 49), erase and trim (35, 36, 38), write
/// protection (28, 29, 30, 31), lock and password (42), sleep (5), the
/// inactive state (15), the boot and pre-idle forms of GO_IDLE_STATE, and
/// SWITCH with any argument but five. A data write (25) has a door of its
/// own, `send_write`.
pub const fn allowed(idx: u32, arg: u32) -> bool {
    match idx {
        0 => arg == 0,                                             // GO_IDLE_STATE, its plain form
        1 => arg & !0x40FF_8080 == 0,                              // SEND_OP_COND: sector addressing, the voltage windows
        2 => arg == 0,                                             // ALL_SEND_CID
        3 | 7 | 13 => arg == RCA << 16,                            // SET_RELATIVE_ADDR, SELECT, SEND_STATUS
        6 => arg == SW_WIDTH_8 || arg == SW_DDR8_STROBE || arg == SW_HS || arg == SW_HS200 || arg == SW_HS400, // SWITCH: two bytes that do not outlive a reset
        8 => arg == 0,                                             // SEND_EXT_CSD
        12 => arg == 0,                                            // STOP_TRANSMISSION
        17 | 18 => true,                                           // READ_SINGLE_BLOCK, READ_MULTIPLE_BLOCK: an address
        21 => arg == 0,                                            // SEND_TUNING_BLOCK_HS200
        23 => arg >= 1 && arg <= MAX_BLOCKS,                       // SET_BLOCK_COUNT: a count, no other bit
        _ => false,
    }
}

// ---- what may be written -----------------------------------------------------
/// The partition table's first copy ends here: a protective sector, its
/// header, 32 sectors of entries.
pub const TABLE_END: u64 = 34;
/// The loader's place: the module's first stage starts the FIT image it finds
/// at this sector (its own words: "Trying fit image at 0x4000 sector").
/// Between the two lies that first stage itself: never written.
pub const LOADER_LBA: u64 = 0x4000;
const SPANS: usize = 5;
const NO_SPAN: (AtomicU64, AtomicU64) = (AtomicU64::new(0), AtomicU64::new(0));
/// The sector ranges open for writing: (first, one past the last).
static OPEN: [(AtomicU64, AtomicU64); SPANS] = [NO_SPAN; SPANS];

/// Only these ranges (first, one past the last; five at the most: HOM3's four
/// partitions and the loader's place) may be written from now on. None when
/// the list is empty.
pub fn open_for_writing(spans: &[(u64, u64)]) {
    for (k, o) in OPEN.iter().enumerate() {
        let (a, b) = spans.get(k).copied().unwrap_or((0, 0));
        // shut first: at no moment does one range's start stand with another's end
        o.1.store(0, Ordering::Release);
        o.0.store(a, Ordering::Release);
        o.1.store(b, Ordering::Release);
    }
}

/// May these sectors be written? In one opened range, all of them, and none
/// of them the module's first stage, whatever is open.
pub fn writable(lba: u64, n: u64) -> bool {
    let end = match lba.checked_add(n) {
        Some(e) => e,
        None => return false,
    };
    if n == 0 || !(end <= TABLE_END || lba >= LOADER_LBA) {
        return false;
    }
    OPEN.iter().any(|o| {
        let (a, b) = (o.0.load(Ordering::Acquire), o.1.load(Ordering::Acquire));
        b > a && lba >= a && end <= b
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Resp {
    None,
    R1,
    R1b,
    R2,
    R3,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    None,
    Legacy,
    Hs,
    Hs200,
    Hs400es,
}

impl Mode {
    const fn name(self) -> &'static str {
        match self {
            Mode::Hs400es => "HS400 enhanced strobe",
            Mode::Hs200 => "HS200",
            Mode::Hs => "high speed",
            Mode::Legacy => "the backward compatible mode",
            Mode::None => "no mode",
        }
    }
}

/// Why an attempt ended: the step, what happened there, and whether a slower
/// mode could do better (identification failing is the same at every mode).
#[derive(Clone, Copy)]
struct Fail {
    at: &'static str,
    why: &'static str,
    last: bool,
}

fn hard(at: &'static str) -> impl Fn(&'static str) -> Fail {
    move |why| Fail { at, why, last: true }
}

fn soft(at: &'static str) -> impl Fn(&'static str) -> Fail {
    move |why| Fail { at, why, last: false }
}

/// What the bring-up works with.
#[derive(Clone, Copy)]
struct Dev {
    vendor: usize,
    bounce: usize,
    sdma: bool,
    sector_mode: bool,
    sectors: u64,
    host: u32,
    c2: u32,
    busy_us: u64,
    /// at HS200 with its sampling point found: a CRC error has it found again
    tuned: bool,
}

/// What the bring-up found, kept for `emmc`.
#[derive(Clone, Copy)]
struct Info {
    /// 0 not run, 1 the link is up, 2 not brought up (`end` says why), 3 stopped,
    /// 4 put back to its idle state for a hand-over or a restart (`quiesce`)
    state: u8,
    end: Fail,
    mode: Mode,
    lines: u8,
    hz: u32,
    version: u32,
    dll: u32,
    dll_clock_on: bool,
    steps: u8,
    mid: u8,
    name: [u8; 6],
    /// the device's identification as it was read (its serial number in it:
    /// kept in memory, never said; what names a module is a hash of it)
    cid: [u32; 4],
    ext: [u8; 512],
    /// the modes above the one reached: which, why, and whether the link was
    /// up in it and its proof failed (kept = false: never up)
    not: [(Mode, Fail, bool); 3],
    nnot: usize,
    /// reads that went wrong once and were right when asked again
    again: u32,
    /// ... and of those, at HS200, the times the sampling point was found again first
    retuned: u32,
    /// HS400's taps that held: 0 Linux's, 1 U-Boot's
    taps: u8,
    /// where it did not come up: the controller's present state, its host
    /// and power control, and its clock control at that moment
    then: [u32; 3],
    /// a transfer failed twice after the bring-up, and the device was brought
    /// up again at a slower mode: the mode before, and what failed
    fell: (Mode, &'static str),
    dma_gave_up: &'static str,
    test_blocks: u32,
    us: [u64; 2],
    /// 0 not read, 1 its checksums hold, 2 there is none, 3 a checksum is wrong
    gpt: u8,
    parts: u8,
}

const NO_FAIL: Fail = Fail { at: "", why: "", last: false };
const NO_DEV: Dev = Dev { vendor: 0, bounce: 0, sdma: false, sector_mode: true, sectors: 0, host: 0, c2: 0, busy_us: 500_000, tuned: false };
const NO_INFO: Info = Info {
    state: 0,
    end: NO_FAIL,
    mode: Mode::None,
    lines: 1,
    hz: 0,
    version: 0,
    dll: 0,
    dll_clock_on: false,
    steps: 0,
    mid: 0,
    name: [b' '; 6],
    cid: [0; 4],
    ext: [0; 512],
    not: [(Mode::None, NO_FAIL, false); 3],
    nnot: 0,
    again: 0,
    retuned: 0,
    taps: 0,
    then: [0; 3],
    fell: (Mode::None, ""),
    dma_gave_up: "",
    test_blocks: 0,
    us: [0; 2],
    gpt: 0,
    parts: 0,
};

static mut DEV: Dev = NO_DEV;
static mut INFO: Info = NO_INFO;
static mut WINDOW: usize = 0;
/// `stop` was called: the bring-up ends at its next command
static STOPPED: AtomicBool = AtomicBool::new(false);
/// its thread exists (from `start` until its last line)
static ALIVE: AtomicBool = AtomicBool::new(false);
/// the controller answered once: there is a card clock to turn off
static TOUCHED: AtomicBool = AtomicBool::new(false);
/// the eMMC is the disk HOM3OS runs from (`open_disk`)
static DISK: AtomicBool = AtomicBool::new(false);
/// sectors carried since the start by `read_sectors` and `write_sectors`
static SECTORS_IN: AtomicU64 = AtomicU64::new(0);
static SECTORS_OUT: AtomicU64 = AtomicU64::new(0);
/// reads of the attempt under way that were right only when asked again
static AGAIN: AtomicU32 = AtomicU32::new(0);
/// ... and the times the sampling point was found again first
static RETUNED: AtomicU32 = AtomicU32::new(0);
/// the pins' pulls (A0-A2, D0-D7) and drive (A0-A1, D0-D3, D4-D7) as they
/// were found, before `prepare` set them: for `emmc`, should a mode not hold
static PINS_FOUND: [AtomicU32; 5] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
/// 0 the boot has not come to it, 1 left alone this start, 2 made ready (the
/// clock unit set), 3 held back (a start that goes straight to HOM3 Linux)
static WANT: AtomicU8 = AtomicU8::new(0);

fn dev() -> Dev {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(DEV)) }
}
fn info() -> Info {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(INFO)) }
}
fn keep(d: &Dev, i: &Info) {
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(DEV), *d);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(INFO), *i);
    }
}

// ---- lines of text, each put out whole --------------------------------------
/// The bring-up speaks from its own thread while the app starts: what it says
/// is built here and put out with one call, so no other line cuts into it.
/// What does not fit is not cut off: the whole lines so far go out first
/// (at a line's end), and the rest follows.
struct Text {
    b: [u8; 2048],
    n: usize,
}

impl Text {
    fn new() -> Text {
        Text { b: [0; 2048], n: 0 }
    }
    fn s(&mut self, t: &str) -> &mut Text {
        for &c in t.as_bytes() {
            if self.n == self.b.len() {
                self.spill();
            }
            if self.n < self.b.len() {
                self.b[self.n] = c;
                self.n += 1;
            }
        }
        self
    }
    /// The buffer is full: the whole lines in it go out, a part line stays.
    fn spill(&mut self) {
        let mut cut = self.n;
        while cut > 0 && self.b[cut - 1] != b'\n' {
            cut -= 1;
        }
        if cut == 0 {
            cut = self.n; // one line longer than the buffer: out as it is
        }
        puts(core::str::from_utf8(&self.b[..cut]).unwrap_or("emmc: (a line that could not be put together)\n"));
        self.b.copy_within(cut..self.n, 0);
        self.n -= cut;
    }
    fn d(&mut self, mut v: u64) -> &mut Text {
        let mut t = [0u8; 20];
        let mut k = 20;
        loop {
            k -= 1;
            t[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for i in k..20 {
            if self.n == self.b.len() {
                self.spill();
            }
            self.b[self.n] = t[i];
            self.n += 1;
        }
        self
    }
    fn x(&mut self, v: u64) -> &mut Text {
        self.s("0x");
        let mut started = false;
        for k in (0..16).rev() {
            let nib = ((v >> (k * 4)) & 0xF) as u8;
            if nib != 0 || started || k == 0 {
                started = true;
                let c = if nib < 10 { b'0' + nib } else { b'a' + nib - 10 };
                if self.n == self.b.len() {
                    self.spill();
                }
                self.b[self.n] = c;
                self.n += 1;
            }
        }
        self
    }
    fn size(&mut self, bytes: u64) -> &mut Text {
        if bytes >= 10 << 30 {
            self.d(bytes >> 30).s(" GiB")
        } else if bytes >= 10 << 20 {
            self.d(bytes >> 20).s(" MiB")
        } else {
            self.d(bytes >> 10).s(" KiB")
        }
    }
    fn fail(&mut self, f: &Fail) -> &mut Text {
        self.s(f.at).s(": ").s(f.why)
    }
    fn out(&mut self) {
        puts(core::str::from_utf8(&self.b[..self.n]).unwrap_or("emmc: (a line that could not be put together)\n"));
        self.n = 0;
    }
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le64(b: &[u8], at: usize) -> u64 {
    le32(b, at) as u64 | (le32(b, at + 4) as u64) << 32
}

/// CRC-32 (IEEE 802.3, reflected), one step: the partition table's checksum.
pub fn crc32_step(mut c: u32, b: u8) -> u32 {
    c ^= b as u32;
    for _ in 0..8 {
        c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
    }
    c
}

// ---- the controller: status, commands, data ---------------------------------
fn error_name(e: u32) -> &'static str {
    if e & 0x1 != 0 {
        "command timeout"
    } else if e & 0x2 != 0 {
        CRC
    } else if e & 0x4 != 0 {
        "command end-bit error"
    } else if e & 0x8 != 0 {
        "command index error"
    } else if e & 0x10 != 0 {
        "data timeout"
    } else if e & 0x20 != 0 {
        DATA_CRC
    } else if e & 0x40 != 0 {
        "data end-bit error"
    } else {
        "controller error"
    }
}

fn wait(us: u64, mask: u32) -> Result<u32, &'static str> {
    let mut st = 0;
    let ok = poll_us(us, || {
        st = rd(BASE + STATUS);
        st & (mask | ST_ERR) != 0
    });
    if st & ST_ERR != 0 {
        return Err(error_name(st >> 16));
    }
    if !ok {
        return Err("no answer in time");
    }
    Ok(st)
}

/// The command and data lines of the controller reset (its settings, its
/// clock and the device are left alone), every status bit cleared.
fn reset_lines(bits: u32) {
    let v = rd(BASE + CLK_RST) & 0x00FF_FFFF;
    wr(BASE + CLK_RST, v | bits);
    let _ = poll_us(100_000, || rd(BASE + CLK_RST) & bits == 0);
    wr(BASE + STATUS, 0xFFFF_FFFF);
}

/// After a command: its status cleared, or after an error the lines reset.
fn settle<T>(r: Result<T, &'static str>, data: bool) -> Result<T, &'static str> {
    match r {
        Ok(v) => {
            wr(BASE + STATUS, 0xFFFF_FFFF);
            Ok(v)
        }
        Err(e) => {
            reset_lines(RST_CMD | if data { RST_DAT } else { 0 });
            Err(e)
        }
    }
}

/// The one place a command that is not a data write leaves from.
fn send(idx: u32, arg: u32, resp: Resp, mode: u32, data: bool) -> Result<(), &'static str> {
    if STOPPED.load(Ordering::Acquire) {
        return Err(STOP);
    }
    if !allowed(idx, arg) {
        return Err(REFUSED);
    }
    launch(idx, arg, resp, mode, data)
}

/// The one place a data write leaves from: `n` sectors to `lba`, their bytes
/// in memory from `at`; the count told the device first (the write then ends
/// by itself). Refused unless every sector was opened for writing.
fn send_write(d: &Dev, lba: u64, n: u32, at: usize) -> Result<(), &'static str> {
    if STOPPED.load(Ordering::Acquire) {
        return Err(STOP);
    }
    if !d.sector_mode || n == 0 || n > MAX_BLOCKS || lba + n as u64 > d.sectors || lba + n as u64 > 0x1_0000_0000 || !writable(lba, n as u64) {
        return Err(SHUT);
    }
    cmd(d, 23, n, Resp::R1)?;
    wr(BASE + SDMA, at as u32);
    wr(BASE + BLK, (n << 16) | BOUNDARY_512K | 512);
    launch(25, lba as u32, Resp::R1, XFER_DMA | XFER_COUNT | XFER_MULTI, true)
}

/// A command onto the bus. Called by the two doors above alone.
fn launch(idx: u32, arg: u32, resp: Resp, mode: u32, data: bool) -> Result<(), &'static str> {
    // The data line is waited for by a command that uses it. Not by the one
    // that ends a transfer, and not by a tuning block: while the controller
    // tunes, the block before stays in its buffer unread and the data line
    // reads as in use until the reset after tuning (Linux and U-Boot wait
    // for the command line alone there).
    let busy = CMD_INHIBIT | if idx != 12 && idx != 21 && (data || resp == Resp::R1b) { DAT_INHIBIT } else { 0 };
    if !poll_us(100_000, || rd(BASE + PSTATE) & busy == 0) {
        return Err("the controller stayed busy");
    }
    wr(BASE + STATUS, 0xFFFF_FFFF);
    wr(BASE + ARG, arg);
    let kind = match resp {
        Resp::None => 0,
        Resp::R1 => 0x1A,  // 48 bits, its CRC and index checked
        Resp::R1b => 0x1B, // the same, and the device's busy awaited
        Resp::R2 => 0x09,  // 136 bits, its CRC checked
        Resp::R3 => 0x02,  // 48 bits, no CRC in it
    };
    let c = (idx << 8) | kind | if data { CMD_DATA } else { 0 } | if idx == 12 { CMD_ABORT } else { 0 };
    wr(BASE + XFER_CMD, (c << 16) | mode);
    Ok(())
}

/// One command without data; its response.
fn cmd4(d: &Dev, idx: u32, arg: u32, resp: Resp) -> Result<[u32; 4], &'static str> {
    send(idx, arg, resp, 0, false)?;
    let r = (|| {
        wait(CMD_US, ST_CMD_DONE)?;
        let mut w = [rd(BASE + RESP0), 0, 0, 0];
        if resp == Resp::R2 {
            for k in 1..4 {
                w[k] = rd(BASE + RESP0 + 4 * k);
            }
        }
        if resp == Resp::R1b {
            wait(d.busy_us, ST_XFER_DONE)?;
        }
        Ok(w)
    })();
    settle(r, resp == Resp::R1b)
}

fn cmd(d: &Dev, idx: u32, arg: u32, resp: Resp) -> Result<u32, &'static str> {
    cmd4(d, idx, arg, resp).map(|w| w[0])
}

/// One 512-byte block through the buffer port (the device's own record, and
/// reads when the DMA is not to be had).
fn pio(idx: u32, arg: u32, out: &mut [u8; 512]) -> Result<(), &'static str> {
    wr(BASE + BLK, (1 << 16) | BOUNDARY_512K | 512);
    send(idx, arg, Resp::R1, XFER_READ, true)?;
    let r = (|| {
        wait(CMD_US, ST_CMD_DONE)?;
        wait(DATA_US, ST_BUF_RD)?;
        for i in 0..128 {
            let w = rd(BASE + BUF);
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        wait(DATA_US, ST_XFER_DONE)?;
        Ok(())
    })();
    settle(r, true)
}

/// SEND_STATUS: the device's state (4 = transfer) and its error bits.
fn status(d: &Dev) -> Result<u32, &'static str> {
    cmd(d, 13, RCA << 16, Resp::R1)
}

/// After a SWITCH: the device back in its transfer state and no refusal.
fn switched(d: &Dev) -> Result<(), &'static str> {
    for _ in 0..50 {
        let st = status(d)?;
        if st & R1_SWITCH_ERROR != 0 {
            return Err("the device refused the switch");
        }
        match (st >> 9) & 0xF {
            4 => return Ok(()),
            7 => sched::sleep_ms(4), // still writing the byte into its register
            _ => return Err("the device left its transfer state"),
        }
    }
    Err("the device stayed busy after the switch")
}

/// After a transfer went wrong: the device back in its transfer state, with
/// STOP_TRANSMISSION only if it is still sending or taking data; what it is
/// still programming is let finish.
fn back_to_transfer(d: &Dev) -> Result<(), &'static str> {
    let mut st = status(d)?;
    if matches!((st >> 9) & 0xF, 5 | 6) {
        let _ = cmd(d, 12, 0, Resp::R1b);
        st = status(d)?;
    }
    let t0 = time::cntpct();
    while (st >> 9) & 0xF == 7 && time::us_since(t0) < WRITE_US {
        time::delay_us(100);
        st = status(d)?;
    }
    if (st >> 9) & 0xF == 4 {
        Ok(())
    } else {
        Err("the device did not come back to its transfer state")
    }
}

/// The controller's DMA at work between the bus and the `len` bytes of memory
/// from `at`: the command's answer, then the transfer to its end.
fn follow(at: usize, len: usize, us: u64) -> Result<(), &'static str> {
    wait(CMD_US, ST_CMD_DONE)?;
    for _ in 0..4 {
        let st = wait(us, ST_XFER_DONE | ST_DMA)?;
        if st & ST_XFER_DONE != 0 {
            return Ok(());
        }
        // the DMA stands at a boundary of its buffer: the address register
        // holds where it stopped, and writing it lets the transfer go on
        // (never to anywhere outside the transfer's own memory)
        let next = rd(BASE + SDMA) as usize;
        if next <= at || next > at + len {
            return Err("the DMA's address left its memory");
        }
        wr(BASE + STATUS, ST_DMA);
        wr(BASE + SDMA, next as u32);
    }
    Err("the transfer did not end")
}

/// `n` sectors from `lba` into memory from `at`; the time on the bus in
/// microseconds (from the read command to the last byte).
fn read_once(d: &Dev, lba: u64, n: u32, at: usize) -> Result<u64, &'static str> {
    if n == 0 || n > MAX_BLOCKS || lba + n as u64 > d.sectors || at == 0 {
        return Err("a read outside the device or its memory");
    }
    let addr = if d.sector_mode { lba } else { lba * 512 };
    if addr + n as u64 * if d.sector_mode { 1 } else { 512 } > 0x1_0000_0000 {
        return Err("a read beyond what the command can address");
    }
    if !d.sdma {
        // one block at a time through the buffer port, into the same memory
        let t0 = time::cntpct();
        let step = if d.sector_mode { 1 } else { 512 };
        for i in 0..n as usize {
            let mut b = [0u8; 512];
            pio(17, (addr + i as u64 * step) as u32, &mut b)?;
            for k in 0..128 {
                let w = u32::from_le_bytes([b[k * 4], b[k * 4 + 1], b[k * 4 + 2], b[k * 4 + 3]]);
                unsafe { core::ptr::write_volatile((at + i * 512 + k * 4) as *mut u32, w) };
            }
        }
        return Ok(time::us_since(t0));
    }
    // the count first (the transfer then ends by itself), then the read
    cmd(d, 23, n, Resp::R1)?;
    wr(BASE + SDMA, at as u32);
    wr(BASE + BLK, (n << 16) | BOUNDARY_512K | 512);
    send(18, addr as u32, Resp::R1, XFER_DMA | XFER_COUNT | XFER_READ | XFER_MULTI, true)?;
    let t0 = time::cntpct();
    let r = follow(at, n as usize * 512, DATA_US);
    let us = time::us_since(t0);
    settle(r, true).map(|_| us)
}

/// `n` sectors from memory at `at` to `lba`: the data over the bus (the
/// controller waits out the device's busy line with it), then the device's
/// own word that it is done and nothing went wrong.
fn write_once(d: &Dev, lba: u64, n: u32, at: usize) -> Result<(), &'static str> {
    if !d.sdma {
        return Err(NO_DMA);
    }
    send_write(d, lba, n, at)?;
    let r = follow(at, n as usize * 512, WRITE_US);
    settle(r, true)?;
    let t0 = time::cntpct();
    loop {
        let st = status(d)?;
        if st & R1_ERRORS != 0 {
            return Err("the device says the write went wrong");
        }
        match (st >> 9) & 0xF {
            4 => return Ok(()),
            7 if time::us_since(t0) < WRITE_US => time::delay_us(50),
            7 => return Err("the device was still programming after 10 s"),
            _ => return Err("the device left its transfer state"),
        }
    }
}

/// A transfer, and once more after the device is back in its transfer state
/// (counted: a link that needs it is worth knowing about). At HS200 a CRC
/// error has the sampling point found again first: Linux's mmc core asks
/// for tuning again after any CRC error (mmc_request_done, mmc_retune).
fn twice<T>(d: &mut Dev, f: impl Fn(&Dev) -> Result<T, &'static str>) -> Result<T, &'static str> {
    match f(d) {
        Ok(v) => Ok(v),
        Err(e) if final_word(e) => Err(e),
        Err(e) => {
            back_to_transfer(d)?;
            if d.tuned && (e == CRC || e == DATA_CRC) {
                // the tuning circuit back to its start, then tuned anew
                d.c2 &= !(C2_EXEC_TUNING | C2_TUNED_CLK);
                wr(BASE + CTRL2, d.c2);
                tune(d)?;
                RETUNED.fetch_add(1, Ordering::AcqRel);
            }
            let v = f(d)?;
            AGAIN.fetch_add(1, Ordering::AcqRel);
            Ok(v)
        }
    }
}

/// A read into the window, asked again once if it goes wrong.
fn read(d: &mut Dev, lba: u64, n: u32) -> Result<u64, &'static str> {
    let at = d.bounce;
    twice(d, |d| read_once(d, lba, n, at))
}

fn peek(d: &Dev, at: usize) -> u8 {
    unsafe { core::ptr::read_volatile((d.bounce + at) as *const u8) }
}

fn peek64(d: &Dev, at: usize) -> u64 {
    unsafe { core::ptr::read_volatile((d.bounce + at) as *const u64) }
}

// ---- the clocks -------------------------------------------------------------
/// cclk_emmc at `hz` or the nearest rate below it: the 24 MHz oscillator when
/// it divides to the rate, else CPLL when it does, else GPLL (U-Boot's rule
/// for this clock; 200 MHz comes out as GPLL / 6 = 198 MHz, which is what
/// the boot loader itself runs this eMMC at). The rate set.
fn cru_rate(hz: u64) -> u64 {
    let osc = 24_000_000u64;
    let (gpll, _) = soc::pll_hz(&soc::GPLL);
    let (cpll, _) = soc::pll_hz(&soc::CPLL);
    let (mux, parent) = if osc % hz == 0 {
        (2u32, osc)
    } else if cpll % hz == 0 {
        (1, cpll)
    } else {
        (0, gpll)
    };
    let mut div = (parent + hz - 1) / hz;
    if div < 1 {
        div = 1;
    }
    if div > 64 {
        div = 64;
    }
    hiword(soc::clksel(SEL_CCLK), 0xFF00, (mux << 14) | ((div as u32 - 1) << 8));
    parent / div
}

/// The controller's five resets asserted and let go (Linux does so at every
/// whole reset of this controller): it starts from its power-on state.
fn reset_pulse() {
    hiword(soc::rst_reg(RST_FIRST), RST_BITS, RST_BITS);
    time::delay_us(10);
    hiword(soc::rst_reg(RST_FIRST), RST_BITS, 0);
    time::delay_us(10);
}

fn idle() -> Result<(), &'static str> {
    if poll_us(20_000, || rd(BASE + PSTATE) & (CMD_INHIBIT | DAT_INHIBIT) == 0) {
        Ok(())
    } else {
        Err("the lines were not idle for a clock change")
    }
}

fn clock_off() {
    wr(BASE + CLK_RST, TIMEOUT);
}

/// The controller's internal clock on, awaited, then the card's (the
/// divider field stays 0: on this chip the rate is the clock unit's).
fn clock_on() -> Result<(), &'static str> {
    wr(BASE + CLK_RST, TIMEOUT | CLK_INT_EN);
    if !poll_us(150_000, || rd(BASE + CLK_RST) & CLK_INT_STABLE != 0) {
        return Err("the controller's internal clock did not become stable");
    }
    wr(BASE + CLK_RST, TIMEOUT | CLK_INT_EN | CLK_CARD_EN);
    Ok(())
}

/// The card clock off between uses, and on again for one, as Linux's runtime
/// suspend and resume of this controller do (dwcmshc_disable_card_clk and
/// dwcmshc_enable_card_clk): the card clock's bit alone, read and written
/// back; the internal clock, the DLL and a sampling point found by tuning
/// stay as they are, and nothing is tuned again.
fn card_rest() {
    let v = rd(BASE + CLK_RST) & 0x00FF_FFFF;
    if v & CLK_CARD_EN != 0 {
        wr(BASE + CLK_RST, v & !CLK_CARD_EN);
    }
}

fn card_wake() {
    let v = rd(BASE + CLK_RST) & 0x00FF_FFFF;
    if v & CLK_INT_EN != 0 && v & CLK_CARD_EN == 0 {
        wr(BASE + CLK_RST, v | CLK_CARD_EN);
    }
}

/// The host's eMMC control register, read and written back with one bit
/// changed, bit 0 (the card is an eMMC) or bit 8 (the enhanced strobe), as
/// Linux and U-Boot change them (dwcmshc_set_uhs_signaling,
/// dwcmshc_hs400_enhanced_strobe; rk3568_sdhci_set_ios_post). Every other
/// bit is written as it was read.
fn emmc_ctrl(d: &Dev, bit: u32, on: bool) {
    let a = BASE + d.vendor + V_EMMC_CTRL;
    let v = rd(a);
    let n = if on { v | bit } else { v & !bit };
    if n != v {
        wr(a, n);
    }
}

/// The card clock at a rate of 52 MHz or less, the DLL bypassed
/// (dwcmshc_rk3568_set_clock, its branch for these rates).
fn set_clock(d: &Dev, hz: u64) -> Result<u64, &'static str> {
    idle()?;
    clock_off();
    let got = cru_rate(hz);
    clock_on()?;
    let v = rd(BASE + d.vendor + V_HOST_CTRL3);
    wr(BASE + d.vendor + V_HOST_CTRL3, v & !1); // its command conflict check off
    clock_off(); // off while the DLL is set
    wr(BASE + DLL_CTRL, DLL_BYPASS | DLL_START);
    wr(BASE + DLL_RXCLK, DLL_RXCLK_ORI_GATE);
    wr(BASE + DLL_TXCLK, 0);
    wr(BASE + DLL_CMDOUT, 0);
    wr(BASE + DLL_STRBIN, DLL_DLYENA | DLL_STRBIN_DELAY_NUM_SEL | (0x16 << 16));
    clock_on()?;
    Ok(got)
}

/// The card clock at 200 MHz with the DLL locked and `taps` set (the same
/// function's other branch). Linux has set the DLL with the card clock off
/// since 2026 and with it on before that, as U-Boot does: the first order is
/// tried, and the second if the DLL does not lock. (the rate, whether the
/// clock was on, the DLL's status)
fn set_clock_dll(d: &Dev, hz: u64, taps: &Taps) -> Result<(u64, bool, u32), (&'static str, u32)> {
    let mut st = 0;
    for clock_stays_on in [false, true] {
        idle().map_err(|e| (e, 0))?;
        clock_off();
        let got = cru_rate(hz);
        clock_on().map_err(|e| (e, 0))?;
        let v = rd(BASE + d.vendor + V_HOST_CTRL3);
        wr(BASE + d.vendor + V_HOST_CTRL3, v & !1);
        if !clock_stays_on {
            clock_off();
        }
        wr(BASE + DLL_CTRL, DLL_RESET);
        time::delay_us(2);
        wr(BASE + DLL_CTRL, 0);
        wr(BASE + DLL_RXCLK, taps.rx);
        wr(BASE + DLL_CTRL, (0x5 << 16) | (0x2 << 8) | DLL_START);
        let locked = poll_us(500_000, || {
            st = rd(BASE + DLL_STATUS0);
            st & DLL_LOCKED != 0 && st & DLL_TIMEOUT == 0
        });
        if locked {
            // tuning: the clock stopped while a tap changes, 3 before and 3 after
            wr(BASE + d.vendor + V_ATCTRL, (0x1 << 16) | (0x3 << 17) | (0x3 << 19));
            if taps.cmdout != 0 {
                wr(BASE + DLL_CMDOUT, taps.cmdout);
            }
            wr(BASE + DLL_TXCLK, taps.tx);
            wr(BASE + DLL_STRBIN, DLL_DLYENA | DLL_TAP_FROM_SW | 0x4);
            if !clock_stays_on {
                clock_on().map_err(|e| (e, st))?;
            }
            return Ok((got, clock_stays_on, st));
        }
    }
    clock_off();
    Err(("the controller's DLL did not lock at this rate", st))
}

/// The sampling point for HS200, found by the controller (the SD Host
/// Controller specification's tuning, as Linux runs it: SEND_TUNING_BLOCK
/// again and again while the controller says it is still tuning, 40 times at
/// the most, each awaited 50 ms). How many blocks it took.
fn tune(d: &mut Dev) -> Result<u8, &'static str> {
    d.c2 |= C2_EXEC_TUNING;
    wr(BASE + CTRL2, d.c2);
    // only "a tuning block has arrived" latches while the controller tunes
    wr(BASE + STATUS_EN, ST_BUF_RD);
    let mut r = Err("the controller was still tuning after 40 blocks");
    for step in 1..=40u8 {
        wr(BASE + BLK, BOUNDARY_512K | 128);
        if let Err(e) = send(21, 0, Resp::R1, XFER_READ, true) {
            r = Err(e);
            break;
        }
        let got = poll_us(50_000, || rd(BASE + STATUS) & ST_BUF_RD != 0);
        if !got {
            r = Err("a tuning block did not arrive in 50 ms");
            break;
        }
        wr(BASE + STATUS, ST_BUF_RD);
        let c = rd(BASE + CTRL2);
        if c & C2_EXEC_TUNING == 0 {
            r = if c & C2_TUNED_CLK != 0 { Ok(step) } else { Err("the controller found no sampling point") };
            break;
        }
    }
    wr(BASE + STATUS_EN, EN_ALL);
    match r {
        Ok(steps) => {
            d.c2 = (d.c2 & !C2_EXEC_TUNING) | C2_TUNED_CLK;
            // the data line's logic back to rest (tuning leaves a block waiting in it)
            reset_lines(RST_DAT);
            Ok(steps)
        }
        Err(e) => {
            d.c2 &= !(C2_EXEC_TUNING | C2_TUNED_CLK);
            wr(BASE + CTRL2, d.c2);
            reset_lines(RST_CMD | RST_DAT);
            Err(e)
        }
    }
}

// ---- the bring-up -----------------------------------------------------------
/// The read-only fields Linux compares after a change of the bus width
/// (mmc_compare_ext_csds): the same over one line and over eight.
const SAME_FIELDS: [usize; 26] = [160, 181, 192, 194, 196, 200, 201, 202, 203, 212, 213, 214, 215, 217, 221, 223, 224, 229, 230, 231, 232, 236, 237, 238, 239, 253];

fn same_record(a: &[u8; 512], b: &[u8; 512]) -> bool {
    SAME_FIELDS.iter().all(|&k| a[k] == b[k])
}

/// The device's own record read again and held against the first reading.
fn record_again(i: &Info, at: &'static str) -> Result<(), Fail> {
    let mut again = [0u8; 512];
    pio(8, 0, &mut again).map_err(soft(at))?;
    if same_record(&i.ext, &again) {
        Ok(())
    } else {
        Err(Fail { at, why: "the device's record does not read as it did over one line at 375 kHz", last: false })
    }
}

/// Eight data lines: at the device, then at the controller, then proven.
fn widen(d: &mut Dev, i: &Info) -> Result<(), Fail> {
    cmd(d, 6, SW_WIDTH_8, Resp::R1b).map_err(soft("SWITCH to 8 lines"))?;
    switched(d).map_err(soft("SWITCH to 8 lines"))?;
    d.host |= HOST_8BIT;
    wr(BASE + HOST_PWR, d.host);
    record_again(i, "8 lines")
}

/// The controller's timing: the card clock off, high speed and the mode,
/// and the clock on again at `hz` (sdhci_set_ios).
fn host_timing(d: &mut Dev, uhs: u32, hz: u64) -> Result<u64, &'static str> {
    idle()?;
    clock_off();
    d.host |= HOST_HISPD;
    wr(BASE + HOST_PWR, d.host);
    d.c2 = (d.c2 & !C2_UHS_MASK) | uhs;
    wr(BASE + CTRL2, d.c2);
    set_clock(d, hz)
}

/// 1.8 V signalling at the controller (the pins' supply is 1.8 V on this chip
/// and stays so).
fn signal_180(d: &mut Dev) -> Result<(), Fail> {
    d.c2 |= C2_VDD_180;
    wr(BASE + CTRL2, d.c2);
    sched::sleep_ms(5);
    if rd(BASE + CTRL2) & C2_VDD_180 == 0 {
        return Err(Fail { at: "1.8 V signalling", why: "the controller did not keep it", last: false });
    }
    Ok(())
}

/// The controller in HS400 at 200 MHz with one set of the DLL's taps, then
/// the device asked for its status and its record, in mmc_select_hs400es's
/// order: the timing (CARD_IS_EMMC with it, dwcmshc_set_uhs_signaling) and
/// the rate, then the enhanced strobe, then SEND_STATUS.
fn hs400_link(d: &mut Dev, i: &mut Info, taps: &Taps) -> Result<(), Fail> {
    idle().map_err(soft("the controller's timing"))?;
    clock_off();
    d.host |= HOST_HISPD;
    wr(BASE + HOST_PWR, d.host);
    d.c2 = (d.c2 & !C2_UHS_MASK) | C2_HS400;
    wr(BASE + CTRL2, d.c2);
    emmc_ctrl(d, EMMC_CARD_IS_EMMC, true);
    match set_clock_dll(d, HZ_HS200, taps) {
        Ok((hz, on, st)) => {
            i.hz = hz as u32;
            i.dll_clock_on = on;
            i.dll = st;
        }
        Err((e, st)) => {
            i.dll = st;
            return Err(Fail { at: "the 200 MHz clock", why: e, last: false });
        }
    }
    emmc_ctrl(d, EMMC_STROBE, true);
    // its status once it has finished writing the byte (a device's busy line
    // can let go before that)
    let mut st = 0;
    for _ in 0..50 {
        st = status(d).map_err(soft("status in HS400"))?;
        if (st >> 9) & 0xF != 7 {
            break;
        }
        sched::sleep_ms(4);
    }
    if st & R1_SWITCH_ERROR != 0 {
        return Err(Fail { at: "SWITCH to HS400", why: "the device refused the switch", last: false });
    }
    if (st >> 9) & 0xF != 4 {
        return Err(Fail { at: "status in HS400", why: "the device is not in its transfer state", last: false });
    }
    record_again(i, "HS400")
}

/// From the controller's reset to a device in its transfer state at `target`.
fn bring_up(d: &mut Dev, i: &mut Info, target: Mode) -> Result<(), Fail> {
    if STOPPED.load(Ordering::Acquire) {
        return Err(Fail { at: "", why: STOP, last: true });
    }
    i.mode = Mode::None;
    i.lines = 1;
    i.hz = 0;
    i.steps = 0;
    i.dll = 0;
    i.dll_clock_on = false;
    i.taps = 0;
    d.tuned = false;
    // -- the controller
    reset_pulse();
    let version = rd(BASE + VERSION);
    let caps = rd(BASE + CAPS);
    if version == 0 || version == 0xFFFF_FFFF || caps == 0 || caps == 0xFFFF_FFFF {
        return Err(Fail { at: "the controller", why: "it does not answer (its version and capabilities read as nothing)", last: true });
    }
    TOUCHED.store(true, Ordering::Release);
    i.version = version >> 16;
    wr(BASE + CLK_RST, RST_ALL);
    if !poll_us(100_000, || rd(BASE + CLK_RST) & RST_ALL == 0) {
        return Err(Fail { at: "the controller", why: "it did not come out of its own reset", last: true });
    }
    let vendor = (rd(BASE + VENDOR_PTR) & 0xFFF) as usize;
    if vendor < 0x100 || vendor > 0x7C0 || vendor & 3 != 0 {
        return Err(Fail { at: "the controller", why: "its vendor registers are not where a DesignWare host has them", last: true });
    }
    d.vendor = vendor;
    d.sdma = caps & CAP_SDMA != 0 && d.bounce != 0 && i.dma_gave_up.is_empty();
    d.busy_us = 500_000;
    wr(BASE + SIGNAL_EN, 0);
    wr(BASE + STATUS_EN, EN_ALL);
    wr(BASE + STATUS, 0xFFFF_FFFF);
    wr(BASE + vendor + V_HOST_CTRL3, 0);
    wr(BASE + DLL_TXCLK, 0);
    wr(BASE + DLL_STRBIN, 0);
    // not in the enhanced strobe's mode before the device is asked for it
    // (Linux's mmc_set_initial_state; an attempt at HS400 before this one
    // may have left it set)
    emmc_ctrl(d, EMMC_STROBE, false);
    d.c2 = 0;
    wr(BASE + CTRL2, 0);
    // bus power at the highest voltage the controller names (3.3 V: 7, 3.0 V: 6, 1.8 V: 5), one data line
    let volts = if caps & (1 << 24) != 0 {
        7
    } else if caps & (1 << 25) != 0 {
        6
    } else if caps & (1 << 26) != 0 {
        5
    } else {
        7
    };
    d.host = ((volts << 1) | 1) << 8;
    wr(BASE + HOST_PWR, d.host);
    sched::sleep_ms(10);
    set_clock(d, HZ_IDENT).map_err(hard("the 375 kHz clock"))?;
    sched::sleep_ms(10);
    // -- the device, from its idle state
    cmd(d, 0, 0, Resp::None).map_err(hard("GO_IDLE_STATE"))?;
    sched::sleep_ms(2);
    // the voltage windows it names (argument 0 asks and starts nothing), then its start awaited
    let asked = cmd(d, 1, 0, Resp::R3).map_err(hard("SEND_OP_COND"))?;
    let windows = if asked & 0x00FF_8080 != 0 { asked & 0x00FF_8080 } else { 0x00FF_8080 };
    let mut ocr = 0;
    for _ in 0..150 {
        ocr = cmd(d, 1, 0x4000_0000 | windows, Resp::R3).map_err(hard("SEND_OP_COND"))?;
        if ocr & (1 << 31) != 0 {
            break;
        }
        sched::sleep_ms(10);
    }
    if ocr & (1 << 31) == 0 {
        return Err(Fail { at: "SEND_OP_COND", why: "the device had not finished its start after 1.5 s", last: true });
    }
    d.sector_mode = ocr & (1 << 30) != 0;
    let cid = cmd4(d, 2, 0, Resp::R2).map_err(hard("ALL_SEND_CID"))?;
    // the maker and the product's name (the serial number is never said)
    i.cid = cid;
    i.mid = (cid[3] >> 16) as u8;
    let n = [(cid[2] >> 24) as u8, (cid[2] >> 16) as u8, (cid[2] >> 8) as u8, cid[2] as u8, (cid[1] >> 24) as u8, (cid[1] >> 16) as u8];
    for k in 0..6 {
        i.name[k] = if (0x20..0x7F).contains(&n[k]) { n[k] } else { b'?' };
    }
    cmd(d, 3, RCA << 16, Resp::R1).map_err(hard("SET_RELATIVE_ADDR"))?;
    cmd(d, 7, RCA << 16, Resp::R1).map_err(hard("SELECT"))?;
    pio(8, 0, &mut i.ext).map_err(hard("SEND_EXT_CSD"))?;
    d.sectors = le32(&i.ext, 212) as u64;
    if d.sectors == 0 {
        return Err(Fail { at: "SEND_EXT_CSD", why: "the device's record names no size", last: true });
    }
    d.busy_us = (i.ext[248] as u64 * 10_000).max(500_000);
    let kinds = i.ext[196];
    // -- the mode
    match target {
        Mode::Hs400es => {
            // what the device must offer: HS400 at 1.8 V (EXT_CSD 196 bit 6)
            // and the enhanced strobe (184), the latter read from revision 8
            // on (Linux's mmc_decode_ext_csd)
            if kinds & 0x40 == 0 || i.ext[192] < 8 || i.ext[184] & 1 == 0 {
                return Err(Fail { at: "the device's record", why: "it does not offer HS400 with the enhanced strobe at 1.8 V", last: false });
            }
            signal_180(d)?;
            widen(d, i)?;
            // high speed at the device, and the controller at 52 MHz before
            // its status is asked (Linux: some devices do not answer
            // SEND_STATUS reliably at 375 kHz there)
            cmd(d, 6, SW_HS, Resp::R1b).map_err(soft("SWITCH to high speed"))?;
            host_timing(d, C2_SDR25, HZ_HS).map_err(soft("the 52 MHz clock"))?;
            switched(d).map_err(soft("SWITCH to high speed"))?;
            // eight lines on both clock edges, the device driving its strobe
            cmd(d, 6, SW_DDR8_STROBE, Resp::R1b).map_err(soft("SWITCH to 8 lines on both edges with the strobe"))?;
            switched(d).map_err(soft("SWITCH to 8 lines on both edges with the strobe"))?;
            // HS400 at the device; the controller follows before the device is asked anything
            cmd(d, 6, SW_HS400, Resp::R1b).map_err(soft("SWITCH to HS400"))?;
            let mut held = false;
            let mut last = NO_FAIL;
            for (k, taps) in [TAPS_HS400_LINUX, TAPS_HS400_UBOOT].iter().enumerate() {
                match hs400_link(d, i, taps) {
                    Ok(()) => {
                        i.taps = k as u8;
                        held = true;
                        break;
                    }
                    Err(f) if f.why == STOP => return Err(f),
                    Err(f) => last = f,
                }
            }
            if !held {
                return Err(last);
            }
            i.lines = 8;
        }
        Mode::Hs200 => {
            if kinds & 0x10 == 0 {
                return Err(Fail { at: "the device's record", why: "it does not offer HS200 at 1.8 V", last: false });
            }
            signal_180(d)?;
            widen(d, i)?;
            cmd(d, 6, SW_HS200, Resp::R1b).map_err(soft("SWITCH to HS200"))?;
            // the controller follows; the device's status is asked at 52 MHz
            // (a CRC error there is no verdict yet: tuning finds the sampling point)
            host_timing(d, C2_SDR104, HZ_HS).map_err(soft("the 52 MHz clock"))?;
            for _ in 0..50 {
                match status(d) {
                    Ok(st) if st & R1_SWITCH_ERROR != 0 => return Err(Fail { at: "SWITCH to HS200", why: "the device refused the switch", last: false }),
                    Ok(st) if (st >> 9) & 0xF == 7 => sched::sleep_ms(4), // still writing the byte into its register
                    Ok(_) => break,
                    Err(e) if e == CRC => break,
                    Err(e) => return Err(Fail { at: "status in HS200", why: e, last: false }),
                }
            }
            match set_clock_dll(d, HZ_HS200, &TAPS_HS200) {
                Ok((hz, on, st)) => {
                    i.hz = hz as u32;
                    i.dll_clock_on = on;
                    i.dll = st;
                }
                Err((e, st)) => {
                    i.dll = st;
                    return Err(Fail { at: "the 200 MHz clock", why: e, last: false });
                }
            }
            i.steps = tune(d).map_err(soft("tuning"))?;
            d.tuned = true;
            let st = status(d).map_err(soft("status after tuning"))?;
            if st & R1_SWITCH_ERROR != 0 || (st >> 9) & 0xF != 4 {
                return Err(Fail { at: "status after tuning", why: "the device is not in its transfer state", last: false });
            }
            record_again(i, "HS200")?;
            i.lines = 8;
        }
        Mode::Hs => {
            if kinds & 0x02 == 0 {
                return Err(Fail { at: "the device's record", why: "it does not offer high speed at 52 MHz", last: false });
            }
            cmd(d, 6, SW_HS, Resp::R1b).map_err(soft("SWITCH to high speed"))?;
            host_timing(d, C2_SDR25, HZ_IDENT).map_err(soft("the controller's timing"))?;
            switched(d).map_err(soft("SWITCH to high speed"))?;
            i.hz = set_clock(d, HZ_HS).map_err(soft("the 52 MHz clock"))? as u32;
            widen(d, i)?;
            i.lines = 8;
        }
        _ => {
            i.hz = set_clock(d, HZ_LEGACY).map_err(soft("the 26 MHz clock"))? as u32;
            let st = status(d).map_err(soft("status at 26 MHz"))?;
            if (st >> 9) & 0xF != 4 {
                return Err(Fail { at: "status at 26 MHz", why: "the device is not in its transfer state", last: false });
            }
            record_again(i, "26 MHz")?;
            i.lines = 1;
        }
    }
    i.mode = target;
    Ok(())
}

/// A read for the proof. One that fails twice by DMA is tried once more a
/// block at a time through the buffer port: if that delivers, it was the
/// DMA, which is then given up for good and said so. Not for the disk HOM3OS
/// starts from: it is written too, which only the DMA does, so there the
/// mode is given up and the next one down tried.
fn read_proof(d: &mut Dev, i: &mut Info, lba: u64, n: u32) -> Result<u64, &'static str> {
    match read(d, lba, n) {
        Ok(us) => Ok(us),
        Err(e) if e == STOP || e == REFUSED || !d.sdma || is_disk() => Err(e),
        Err(e) => {
            back_to_transfer(d)?;
            d.sdma = false;
            match read(d, lba, n) {
                Ok(us) => {
                    i.dma_gave_up = e;
                    Ok(us)
                }
                Err(_) => {
                    d.sdma = true;
                    Err(e)
                }
            }
        }
    }
}

/// The partition table by its own checksums (UEFI: the header's CRC-32 over
/// itself, and one over its entries). Ok whatever it finds; an error only
/// when a sector does not read.
fn table(d: &mut Dev, i: &mut Info) -> Result<(), &'static str> {
    i.gpt = 0;
    i.parts = 0;
    read_proof(d, i, 1, 1)?;
    let mut h = [0u8; 512];
    for k in 0..512 {
        h[k] = peek(d, k);
    }
    let size = le32(&h, 12) as usize;
    let first = le64(&h, 72);
    let count = le32(&h, 80);
    let each = le32(&h, 84);
    if &h[0..8] != b"EFI PART" || !(92..=512).contains(&size) || each != 128 || count == 0 || count > 128 || first < 2 {
        i.gpt = 2;
        return Ok(());
    }
    let mut c = 0xFFFF_FFFFu32;
    for k in 0..size {
        c = crc32_step(c, if (16..20).contains(&k) { 0 } else { h[k] });
    }
    if !c != le32(&h, 16) {
        i.gpt = 3;
        return Ok(());
    }
    let secs = (count * 128 + 511) / 512;
    read_proof(d, i, first, secs)?;
    let mut c = 0xFFFF_FFFFu32;
    let mut parts = 0u8;
    for e in 0..count as usize {
        let mut used = false;
        for k in 0..128 {
            let b = peek(d, e * 128 + k);
            used |= k < 16 && b != 0;
            c = crc32_step(c, b);
        }
        if used {
            parts += 1;
        }
    }
    if !c != le32(&h, 88) {
        i.gpt = 3;
        return Ok(());
    }
    i.gpt = 1;
    i.parts = parts;
    Ok(())
}

/// The proof that the link holds: the partition table's checksums, then the
/// same sectors read twice from the start of the device, each pass timed on
/// the bus and summed (FNV-1a over 64-bit words), the sums compared. `short`
/// for the disk HOM3OS starts from: 1 MiB, the boot waits for it.
fn prove(d: &mut Dev, i: &mut Info, short: bool) -> Result<(), Fail> {
    i.test_blocks = 0;
    i.us = [0; 2];
    if d.bounce == 0 {
        // nowhere for a read to land (no device DMA window): the link is up, unproven
        return Ok(());
    }
    table(d, i).map_err(soft("reading the partition table"))?;
    let want: u32 = if !d.sdma || short {
        2048 // 1 MiB (without the DMA: a block at a time)
    } else {
        match i.mode {
            Mode::Hs400es | Mode::Hs200 => 65536, // 32 MiB
            Mode::Hs => 16384,    // 8 MiB
            _ => 2048,            // 1 MiB
        }
    };
    let blocks = (want as u64).min(d.sectors) as u32;
    let mut sums = [0u64; 2];
    for pass in 0..2 {
        let mut h = 0xCBF2_9CE4_8422_2325u64;
        let mut us = 0u64;
        let mut lba = 0u32;
        while lba < blocks {
            let n = (blocks - lba).min(MAX_BLOCKS);
            us += read_proof(d, i, lba as u64, n).map_err(soft("the read test"))?;
            for k in 0..n as usize * 64 {
                h = (h ^ peek64(d, k * 8)).wrapping_mul(0x0000_0100_0000_01B3);
            }
            lba += n;
        }
        sums[pass] = h;
        i.us[pass] = us;
    }
    i.test_blocks = blocks;
    if sums[0] != sums[1] {
        return Err(Fail { at: "the read test", why: "the same sectors read twice gave different bytes", last: false });
    }
    Ok(())
}

/// The whole of it: HS400 with the enhanced strobe, or the next mode down
/// that holds. The card clock is off when it is over. `short`: as `prove`'s.
fn run(short: bool) {
    let mut d = NO_DEV;
    let mut i = NO_INFO;
    d.bounce = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(WINDOW)) };
    i.state = 2;
    for target in [Mode::Hs400es, Mode::Hs200, Mode::Hs, Mode::Legacy] {
        AGAIN.store(0, Ordering::Release);
        RETUNED.store(0, Ordering::Release);
        let (r, was_up) = match bring_up(&mut d, &mut i, target) {
            Ok(()) => (prove(&mut d, &mut i, short), true),
            Err(f) => (Err(f), false),
        };
        i.again = AGAIN.load(Ordering::Acquire);
        i.retuned = RETUNED.load(Ordering::Acquire);
        match r {
            Ok(()) => {
                i.state = 1;
                // nothing more to read until `emmc` asks: the card clock off until then
                card_rest();
                break;
            }
            Err(f) => {
                i.mode = Mode::None;
                if f.why == STOP {
                    i.state = 3;
                    break;
                }
                i.end = f;
                if f.last {
                    break;
                }
                if i.nnot < 3 {
                    i.not[i.nnot] = (target, f, was_up);
                    i.nnot += 1;
                }
            }
        }
    }
    if i.state != 1 && TOUCHED.load(Ordering::Acquire) {
        // not up: what the controller shows at this moment kept for `emmc`,
        // then the card clock off, the device left as it is
        i.then = [rd(BASE + PSTATE), rd(BASE + HOST_PWR), rd(BASE + CLK_RST)];
        clock_off();
    }
    keep(&d, &i);
}

fn mode_words(t: &mut Text, i: &Info) {
    t.s(i.mode.name()).s(", ").d(i.lines as u64).s(if i.lines == 1 { " data line, " } else { " data lines, " }).d(i.hz as u64 / 1_000_000).s(" MHz");
    match i.mode {
        Mode::Hs400es => {
            t.s(", both clock edges (the controller's DLL locked, data taken on the eMMC's own strobe)");
        }
        Mode::Hs200 => {
            t.s(" (the controller's DLL locked, its sampling point found in ").d(i.steps as u64).s(" tuning blocks)");
        }
        _ => {}
    }
}

/// bytes over microseconds is MB/s (10^6 bytes a second).
fn rate(i: &Info, pass: usize) -> u64 {
    i.test_blocks as u64 * 512 / i.us[pass].max(1)
}

fn test_words(t: &mut Text, d: &Dev, i: &Info) {
    if i.test_blocks == 0 {
        t.s("no sector read (no memory below 4 GiB for a read to land in)");
        return;
    }
    let best = if rate(i, 1) > rate(i, 0) { 1 } else { 0 };
    t.size(i.test_blocks as u64 * 512).s(" read twice, the same bytes both times, at ").d(rate(i, best)).s(" MB/s on the bus (the other pass ").d(rate(i, 1 - best)).s(")");
    t.s(if d.sdma { ", by the controller's DMA" } else { ", a block at a time (no DMA)" });
    if i.again != 0 {
        t.s("; ").d(i.again as u64).s(if i.again == 1 { " read went wrong once and was right when asked again" } else { " reads went wrong once and were right when asked again" });
        if i.retuned != 0 {
            t.s(" (the sampling point found again first, ").d(i.retuned as u64).s(if i.retuned == 1 { " time)" } else { " times)" });
        }
    }
}

fn table_words(t: &mut Text, i: &Info) {
    match i.gpt {
        1 => {
            t.s("partition table: its checksums hold, ").d(i.parts as u64).s(if i.parts == 1 { " partition" } else { " partitions" });
        }
        2 => {
            t.s("partition table: none (no GPT at sector 1)");
        }
        3 => {
            t.s("partition table: a GPT whose checksum does NOT hold");
        }
        _ => {
            t.s("partition table: not read");
        }
    }
}

/// What the bring-up says when it is over, in whole lines put out at once.
/// `end`: how the good case's last line ends.
fn say(d: &Dev, i: &Info, end: &str) {
    let mut t = Text::new();
    for k in 0..i.nnot {
        t.s("    emmc: ").s(i.not[k].0.name()).s(if i.not[k].2 { " not kept (" } else { " not reached (" }).fail(&i.not[k].1).s("); the next mode down from the device's idle state\n");
    }
    match i.state {
        1 => {
            t.s("    emmc: ");
            mode_words(&mut t, i);
            t.s("; maker ").x(i.mid as u64).s(" \"").s(core::str::from_utf8(&i.name).unwrap_or("?")).s("\", ").size(d.sectors * 512).s("\n    emmc: ");
            test_words(&mut t, d, i);
            t.s("; ");
            table_words(&mut t, i);
            if !i.dma_gave_up.is_empty() {
                t.s("; its DMA gave ").s(i.dma_gave_up);
            }
            t.s("; ").s(end).s("\n");
        }
        3 => {
            t.s("    emmc: its bring-up was stopped before it was over; the card clock is turned off with the rest\n");
        }
        _ => {
            t.s("    emmc: NOT brought up (").fail(&i.end).s("); its clock is off");
            t.s(if is_disk() { ", and HOM3OS has no disk at this start\n" } else { " and it is left alone (`hom3os.emmc=off` skips this at a start)\n" });
        }
    }
    t.out();
}

extern "C" fn worker() {
    let (_, f) = exc::guarded_thread(|| run(false));
    if let Some(f) = f {
        let mut t = Text::new();
        t.s("\n    emmc: ").d(f.count as u64).s(" fault(s) while its controller was brought up (the last at ").x(f.far).s(", code ").x(f.esr).s("): what follows is not to be trusted\n");
        t.out();
    }
    // (from its own thread, into the middle of whatever line the prompt is on)
    puts("\n");
    say(&dev(), &info(), "nothing was written (`emmc` for more)");
    ALIVE.store(false, Ordering::Release);
}

/// Where the bring-up's reads land: the window's last 512 KiB, below 4 GiB
/// (the DMA's address is 32 bits); 0 when there is none.
fn landing(window: (usize, usize)) -> usize {
    let at = window.0 + BOUNCE_OFF;
    let top = (at + BOUNCE_LEN) as u64;
    if window.1 >= at + BOUNCE_LEN && top <= 0x1_0000_0000 && at & (BOUNDARY - 1) == 0 {
        at
    } else {
        0
    }
}

/// The eMMC as the disk HOM3OS runs from (sd.rs asks, where the start's
/// command line says so): brought up here and now, before any thread, with a
/// short proof. Nothing is open for writing yet (sd.rs opens HOM3OS's own
/// partitions once it has found them). Its sectors, and its identification.
pub fn open_disk(window: (usize, usize)) -> Result<(u64, [u32; 4]), &'static str> {
    if !board::EMMC {
        return Err("this board's image does not use an eMMC");
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(WINDOW), landing(window)) };
    prepare()?;
    WANT.store(2, Ordering::Release);
    STOPPED.store(false, Ordering::Release);
    DISK.store(true, Ordering::Release);
    puts("    emmc: this start is from the module's eMMC: touching its controller @0xfe2e0000 (log stops here = bus stall)\n");
    run(true);
    let (d, i) = (dev(), info());
    say(&d, &i, "HOM3OS's own disk at this start");
    if i.state != 1 {
        return Err(i.end.why);
    }
    // the card clock stays on from here: the disk is read all the time
    card_wake();
    Ok((d.sectors, i.cid))
}

/// HOM3OS runs from the eMMC at this start.
pub fn is_disk() -> bool {
    DISK.load(Ordering::Acquire)
}

/// The clock unit and the pins made ready, on the boot's own thread: every
/// register here that the handoff journal puts back is written for the first
/// time now. Nothing of the controller itself is touched yet.
fn prepare() -> Result<(), &'static str> {
    // its power domain was the boot ROM's to turn on (the first stage came
    // from this eMMC); HOM3OS only looks, and leaves an eMMC alone whose
    // domain is off
    if !soc::pd_is_on(&soc::PD_NVM0) {
        return Err("its power domain (nvm0) is off");
    }
    soc::ungate(soc::clkgate(GATE), GATE_BITS);
    // the controller into its power-on state first: whatever card clock the
    // boot ROM left running is off before its source is changed below
    reset_pulse();
    // bclk_emmc at 200 MHz as Linux's tree asks: GPLL / 6
    let (gpll, _) = soc::pll_hz(&soc::GPLL);
    let mut div = (gpll + HZ_HS200 - 1) / HZ_HS200;
    if div < 1 {
        div = 1;
    }
    if div > 32 {
        div = 32;
    }
    hiword(soc::clksel(SEL_BCLK), 0x3F, div as u32 - 1);
    cru_rate(HZ_IDENT);
    // The pins, as the chip's tree sets them for this controller (Linux's
    // pinctrl does the same before it runs the eMMC at 200 MHz): command
    // GPIO2_A0, clock A1 and data D0-D7 on their eMMC function (1), pulled up,
    // drive level 2 (emmc_cmd, emmc_clk, emmc_bus8). The boot ROM, the last to
    // use them, read the first stage at a low rate; what it left their pulls
    // and drive at is not relied on. The reset line (A3) is left alone.
    let mut muxed = true;
    for pin in PINS {
        muxed &= soc::iomux_get(2, pin) == 1;
    }
    // as they were found, for `emmc`: the pulls of A0-A2 and D0-D7, the drive of A0-A1, D0-D3, D4-D7
    let found = [(soc::pull_reg(2, 0), 0x3Fu32), (soc::pull_reg(2, 24), 0xFFFF), (soc::drive_reg(2, 0), 0xFF), (soc::drive_reg(2, 24), 0xFFFF), (soc::drive_reg(2, 28), 0xFFFF)];
    for (k, (r, mask)) in found.iter().enumerate() {
        if let Some((a, _)) = r {
            PINS_FOUND[k].store(rd(*a) & mask, Ordering::Release);
        }
    }
    for pin in PINS {
        soc::iomux(2, pin, 1);
        soc::pull(2, pin, soc::Pull::Up);
        soc::drive(2, pin, 2);
    }
    // the data strobe (A2), HS400's, from the device to the controller: on
    // its eMMC function with no pull, as the chip's tree has it
    // (emmc_data_strobe). The boot ROM has no use for it, and HOM3's U-Boot
    // no eMMC driver: nothing else puts it there.
    soc::iomux(2, STROBE_PIN, 1);
    soc::pull(2, STROBE_PIN, soc::Pull::None);
    if !muxed {
        puts("    emmc: its pins were not all on their eMMC function (the boot ROM did not start from it): set\n");
    }
    Ok(())
}

/// From the boot, beside the app's start (main.rs). `window` is the device
/// DMA window; `off`: hom3os.emmc=off or a recovery entry; `hold`: this
/// start goes straight to HOM3 Linux, so nothing is brought up for it.
pub fn start(window: (usize, usize), off: bool, hold: bool) {
    // (as the disk it is up since the card stage: `open_disk`)
    if !board::EMMC || is_disk() {
        return;
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(WINDOW), landing(window)) };
    if off {
        WANT.store(1, Ordering::Release);
        puts("    emmc: left alone this start (hom3os.emmc=off, or a recovery entry of the startup menu)\n");
        return;
    }
    if hold {
        WANT.store(3, Ordering::Release);
        return;
    }
    if !made_ready() {
        return;
    }
    if !sched::enabled() || crate::cpu::online() & 0b1110 == 0 {
        puts("    emmc: no second core to bring it up on beside the app: `emmc` brings it up when typed\n");
        return;
    }
    STOPPED.store(false, Ordering::Release);
    ALIVE.store(true, Ordering::Release);
    // said before the controller is touched for the first time: if a start ever stops here, this line names it
    puts("    emmc: the module's eMMC is brought up in the background (its controller @0xfe2e0000 is touched next; nothing is written; hom3os.emmc=off leaves it alone)\n");
    match sched::spawn("emmc", 1, worker) {
        Some(slot) => sched::set_affinity(slot, 0b1110),
        None => {
            ALIVE.store(false, Ordering::Release);
            puts("    emmc: no kernel thread free: `emmc` brings it up when typed\n");
        }
    }
}

/// `prepare`, with its outcome kept: true when the bring-up may follow.
fn made_ready() -> bool {
    match prepare() {
        Ok(()) => {
            WANT.store(2, Ordering::Release);
            true
        }
        Err(e) => {
            WANT.store(1, Ordering::Release);
            let mut t = Text::new();
            t.s("    emmc: left alone: ").s(e).s("\n").out();
            false
        }
    }
}

/// The bring-up ends at its next command (linux.rs, before the cores are
/// turned off; the power-down). Nothing is sent to the device for it. As the
/// disk it goes on: the last save, and HOM3 Linux's own files, still come
/// from it and go to it; `quiesce` ends it.
pub fn stop() {
    if !is_disk() {
        STOPPED.store(true, Ordering::Release);
    }
}

/// The bring-up's thread still exists.
pub fn alive() -> bool {
    ALIVE.load(Ordering::Acquire)
}

/// The device back in its idle state (GO_IDLE_STATE), from whatever mode
/// it was left in: the controller first at the identification rate on one
/// data line, with no timing of its own and the enhanced strobe off, the
/// state a bring-up's first command finds it in. JEDEC resets the bus width
/// (183) and the timing (185) with GO_IDLE_STATE; it has no response.
fn to_idle(d: &mut Dev) -> Result<(), &'static str> {
    idle()?;
    clock_off();
    emmc_ctrl(d, EMMC_STROBE, false);
    d.c2 = 0;
    wr(BASE + CTRL2, 0);
    d.host &= !(HOST_8BIT | HOST_HISPD);
    wr(BASE + HOST_PWR, d.host);
    set_clock(d, HZ_IDENT)?;
    // (a `stop` before this asked the bring-up for no more commands; its
    // thread is gone, and this one is the hand-over's own)
    let was = STOPPED.swap(false, Ordering::AcqRel);
    let r = cmd(d, 0, 0, Resp::None);
    STOPPED.store(was, Ordering::Release);
    r.map(|_| ())
}

/// Before the machine is handed over or restarted: the device put back in
/// its idle state, as at power-up (`to_idle`), then the card clock off. The
/// boot ROM reads Forlinx's first stage from the eMMC at every start: it
/// finds the eMMC as a power-up leaves it, not in HS400. A device that
/// never came up is in its idle state already (each attempt starts with
/// GO_IDLE_STATE, and none that failed for good got as far as a SWITCH):
/// nothing is sent to it. A bring-up that is still running owns the
/// controller: it is then left as it is.
pub fn quiesce() {
    if is_disk() {
        // the disk's readers first: whoever has it finishes the transfer it
        // is in; from then on nobody's command goes out
        if !crate::sd::with_disk(2_000, quiesce_now) {
            puts("emmc: a transfer had not ended after 2 s: the eMMC is left as it is\n");
        }
    } else {
        quiesce_now();
    }
}

fn quiesce_now() {
    if !board::EMMC || !TOUCHED.load(Ordering::Acquire) {
        return;
    }
    if alive() {
        puts("emmc: its bring-up had not ended: the controller is left as it is\n");
        return;
    }
    let mut d = dev();
    let mut i = info();
    if matches!(i.state, 1 | 3) && d.vendor != 0 {
        let mut t = Text::new();
        match to_idle(&mut d) {
            Ok(()) => {
                t.s("emmc: put back to its idle state, as at power-up (GO_IDLE_STATE at 375 kHz, one data line); its clock off\n");
            }
            Err(e) => {
                t.s("emmc: not put back to its idle state (").s(e).s("): its clock off, the device as it was; the boot ROM's own GO_IDLE_STATE at the next start\n");
            }
        }
        // `emmc` typed after a hand-over that then did not happen brings it up again
        i.state = 4;
        keep(&d, &i);
        t.out();
    }
    if is_disk() {
        STOPPED.store(true, Ordering::Release);
    }
    clock_off();
    wr(BASE + SIGNAL_EN, 0);
}

/// The device's own wear estimate (EXT_CSD 268/269): 1 = 0-10 % used ... 10 = 90-100 %, 11 = beyond.
fn life(t: &mut Text, v: u8) {
    match v {
        1..=10 => {
            t.d((v as u64 - 1) * 10).s("-").d(v as u64 * 10).s(" %");
        }
        11 => {
            t.s("beyond its estimated life");
        }
        _ => {
            t.s("not given");
        }
    }
}

/// `emmc` at the prompt: what the bring-up found, and the partitions.
pub fn command() {
    if !board::EMMC {
        puts("emmc: this board's image does not use an eMMC (its boot loader starts from the card)\n");
        return;
    }
    if alive() {
        puts("emmc: still being brought up in the background; type `emmc` again in a moment\n");
        return;
    }
    match WANT.load(Ordering::Acquire) {
        1 => {
            puts("emmc: left alone this start (hom3os.emmc=off, a recovery entry of the startup menu, or its power domain off)\n");
            return;
        }
        // held back at the boot (it was to go straight to HOM3 Linux and stayed): made ready now
        3 => {
            if !made_ready() {
                return;
            }
        }
        2 => {}
        _ => {
            puts("emmc: the boot has not come to it yet\n");
            return;
        }
    }
    if matches!(info().state, 0 | 3 | 4) {
        // made ready, and no thread ran it, or its bring-up was stopped, or
        // the device put back to its idle state, for a hand-over that then
        // did not happen: brought up here and now
        puts("emmc: bringing the module's eMMC up now (nothing is written)\n");
        STOPPED.store(false, Ordering::Release);
        run(false);
    }
    let d = dev();
    let i = info();
    let mut t = Text::new();
    if is_disk() {
        t.s("emmc: the module's eMMC, the disk HOM3OS runs from at this start; it may write to sectors");
        let mut any = false;
        for o in OPEN.iter() {
            let (a, b) = (o.0.load(Ordering::Acquire), o.1.load(Ordering::Acquire));
            if b > a {
                t.s(if any { ", " } else { " " }).d(a).s("-").d(b - 1);
                any = true;
            }
        }
        t.s(if any { " (HOM3's own partitions) and to nothing else\n" } else { ": none (HOM3's own partitions were not found: nothing is written)\n" });
        t.s("emmc: since the start: ").size(SECTORS_IN.load(Ordering::Acquire) * 512).s(" read, ").size(SECTORS_OUT.load(Ordering::Acquire) * 512).s(" written; ");
        let more = AGAIN.load(Ordering::Acquire).saturating_sub(i.again);
        t.d(more as u64).s(if more == 1 { " transfer" } else { " transfers" }).s(" right only when asked again\n");
    } else {
        t.s("emmc: the module's eMMC; HOM3OS runs from the card and writes nothing to it (only `emmc install` and `emmc restore` do)\n");
    }
    if i.fell.0 != Mode::None {
        t.s("emmc: ").s(i.fell.0.name()).s(" given up during this start (a transfer failed twice: ").s(i.fell.1).s("): the next mode down that held since\n");
    }
    for k in 0..i.nnot {
        t.s("emmc: ").s(i.not[k].0.name()).s(if i.not[k].2 { " not kept (" } else { " not reached (" }).fail(&i.not[k].1).s(")\n");
    }
    match i.state {
        1 => {}
        3 => {
            t.s("emmc: its bring-up was stopped before it was over\n").out();
            return;
        }
        _ => {
            t.s("emmc: NOT brought up (").fail(&i.end).s("); its clock is off and it is left alone\n");
            if TOUCHED.load(Ordering::Acquire) {
                t.s("emmc: the controller at that moment: present state ").x(i.then[0] as u64).s(", host and power control ").x(i.then[1] as u64).s(", clock control ").x(i.then[2] as u64);
                t.s("; its pins as they were found: pulls ").x(PINS_FOUND[0].load(Ordering::Acquire) as u64).s(" ").x(PINS_FOUND[1].load(Ordering::Acquire) as u64);
                t.s(", drive ").x(PINS_FOUND[2].load(Ordering::Acquire) as u64).s(" ").x(PINS_FOUND[3].load(Ordering::Acquire) as u64).s(" ").x(PINS_FOUND[4].load(Ordering::Acquire) as u64).s("\n");
            }
            t.out();
            return;
        }
    }
    t.s("emmc: controller @").x(BASE as u64).s(", SD host specification ").s(match i.version & 0xFF {
        2 => "3.00",
        3 => "4.00",
        4 => "4.10",
        5 => "4.20",
        _ => "?",
    });
    t.s(", its vendor registers at ").x(d.vendor as u64);
    t.s("\nemmc: its pins as they were found: pulls ").x(PINS_FOUND[0].load(Ordering::Acquire) as u64).s(" ").x(PINS_FOUND[1].load(Ordering::Acquire) as u64);
    t.s(", drive ").x(PINS_FOUND[2].load(Ordering::Acquire) as u64).s(" ").x(PINS_FOUND[3].load(Ordering::Acquire) as u64).s(" ").x(PINS_FOUND[4].load(Ordering::Acquire) as u64);
    t.s(" (command, clock and strobe, then data; set pulled up with the strobe unpulled, 0xf 0xffff, and drive level 2, 0x22 0x2222 0x2222)\nemmc: ");
    mode_words(&mut t, &i);
    if matches!(i.mode, Mode::Hs200 | Mode::Hs400es) {
        t.s("; DLL status ").x(i.dll as u64).s(if i.dll_clock_on { ", locked with the card clock on (the older order)" } else { ", locked with the card clock off" });
    }
    if i.mode == Mode::Hs400es {
        t.s("; its taps ").s(if i.taps == 0 { TAPS_HS400_LINUX.words } else { TAPS_HS400_UBOOT.words });
    }
    t.s("\nemmc: maker ").x(i.mid as u64).s(" \"").s(core::str::from_utf8(&i.name).unwrap_or("?")).s("\", ").size(d.sectors * 512).s(" (").d(d.sectors).s(" sectors), EXT_CSD revision ").d(i.ext[192] as u64);
    t.s("\nemmc: boot areas 2 x ").size(i.ext[226] as u64 * 128 * 1024).s(", RPMB ").size(i.ext[168] as u64 * 128 * 1024).s(", reads go to the ").s(match i.ext[179] & 7 {
        0 => "user area",
        1 => "first boot area",
        2 => "second boot area",
        3 => "RPMB",
        _ => "general area",
    });
    t.s("\nemmc: wear (the device's own estimate): ");
    life(&mut t, i.ext[268]);
    t.s(" / ");
    life(&mut t, i.ext[269]);
    t.s(", spare blocks ").s(match i.ext[267] {
        1 => "normal",
        2 => "warning (80 % used)",
        3 => "URGENT",
        _ => "not given",
    });
    t.s("\nemmc: ");
    test_words(&mut t, &d, &i);
    if !i.dma_gave_up.is_empty() {
        t.s("; its DMA gave ").s(i.dma_gave_up);
    }
    t.s("\nemmc: ");
    table_words(&mut t, &i);
    t.s(if i.gpt == 1 { ":\n" } else { "\n" }).out();
    if i.gpt == 1 {
        let mut d = d;
        if is_disk() {
            // among the disk's other readers
            crate::sd::with_disk(5_000, || partitions(&mut d));
        } else {
            // the card clock on for these reads, and off again after
            card_wake();
            partitions(&mut d);
            card_rest();
        }
    }
}

/// The partition table's entries, listed (its checksums held at the bring-up).
fn partitions(d: &mut Dev) {
    let mut t = Text::new();
    if let Err(e) = read(d, 1, 1) {
        t.s("emmc: sector 1: ").s(e).s("\n").out();
        return;
    }
    let mut h = [0u8; 96];
    for k in 0..96 {
        h[k] = peek(d, k);
    }
    let first = le64(&h, 72);
    let count = le32(&h, 80).min(128);
    if &h[0..8] != b"EFI PART" || first < 2 || le32(&h, 84) != 128 {
        puts("emmc: the partition table is not what it was at the bring-up: not listed\n");
        return;
    }
    if let Err(e) = read(d, first, (count * 128 + 511) / 512) {
        t.s("emmc: the table's entries: ").s(e).s("\n").out();
        return;
    }
    for i in 0..count as usize {
        let mut ent = [0u8; 128];
        for k in 0..128 {
            ent[k] = peek(d, i * 128 + k);
        }
        if ent[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let lo = le64(&ent, 32);
        let hi = le64(&ent, 40);
        let mut name = [0u8; 36];
        let mut n = 0;
        for k in 0..36 {
            let c = u16::from_le_bytes([ent[56 + k * 2], ent[57 + k * 2]]);
            if c == 0 {
                break;
            }
            name[n] = if (0x20..0x7F).contains(&c) { c as u8 } else { b'?' };
            n += 1;
        }
        t.s("    ").d(i as u64 + 1).s("  ").s(core::str::from_utf8(&name[..n]).unwrap_or("?")).s("  sectors ").d(lo).s("-").d(hi).s(", ").size((hi + 1).saturating_sub(lo) * 512).s("\n");
        t.out();
    }
}

// ---- sectors for the disk and the install --------------------------------------
/// May the DMA go straight to these bytes? Below 4 GiB (its address is 32
/// bits), and on whole cache lines, so that no neighbour shares one.
fn straight(at: usize, len: usize) -> bool {
    at != 0 && at & 63 == 0 && len & 63 == 0 && 0x1_0000_0000 >= (at + len) as u64
}

/// The next mode down after a transfer that failed twice: the device brought
/// up again from its idle state. True when one of them holds.
fn step_down(d: &mut Dev, why: &'static str) -> bool {
    const DOWN: [Mode; 4] = [Mode::Hs400es, Mode::Hs200, Mode::Hs, Mode::Legacy];
    let i0 = info();
    let at = DOWN.iter().position(|m| *m == i0.mode).unwrap_or(DOWN.len() - 1);
    for target in DOWN[at + 1..].iter() {
        let (mut d2, mut i) = (*d, i0);
        match bring_up(&mut d2, &mut i, *target) {
            Ok(()) if d2.sectors == d.sectors && i.cid == i0.cid => {
                i.fell = (i0.mode, why);
                *d = d2;
                keep(&d2, &i);
                let mut t = Text::new();
                t.s("\nemmc: a transfer failed twice in ").s(i0.mode.name()).s(" (").s(why).s("): the eMMC runs in ");
                mode_words(&mut t, &i);
                t.s(" for the rest of this start, and the transfer is asked again\n").out();
                return true;
            }
            Err(f) if f.why == STOP => return false,
            _ => {}
        }
    }
    false
}

/// One command's worth of sectors, to or from memory at `at`.
fn one(lba: u64, n: usize, at: usize, read: bool) -> Result<(), &'static str> {
    let len = n * 512;
    let mut d = dev();
    if info().state != 1 {
        return Err("the eMMC is not up");
    }
    // straight to the memory asked for, or through the disk's own place; a
    // block at a time (no DMA) it is the processor that puts the bytes down
    let bus = if !d.sdma || straight(at, len) { at } else { PASS_AT };
    let pass = bus != at;
    if pass && !read {
        unsafe { core::ptr::copy_nonoverlapping(at as *const u8, bus as *mut u8, len) };
    }
    card_wake();
    loop {
        // what the caches hold of this memory goes down to it before the
        // DMA reads it, and out of the DMA's way before it writes it
        if d.sdma {
            crate::smp::dcache_flush(bus as u64, len as u64);
        }
        let r = if read { twice(&mut d, |d| read_once(d, lba, n as u32, bus)).map(|_| ()) } else { twice(&mut d, |d| write_once(d, lba, n as u32, bus)) };
        match r {
            Ok(()) => break,
            Err(e) if final_word(e) => return Err(e),
            Err(e) => {
                if !step_down(&mut d, e) {
                    return Err(e);
                }
            }
        }
    }
    if read {
        if d.sdma {
            // and whatever was fetched into the caches meanwhile is let go
            crate::smp::dcache_flush(bus as u64, len as u64);
        }
        if pass {
            unsafe { core::ptr::copy_nonoverlapping(bus as *const u8, at as *mut u8, len) };
        }
        SECTORS_IN.fetch_add(n as u64, Ordering::Relaxed);
    } else {
        SECTORS_OUT.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(())
}

/// The whole sectors `buf` holds, read from `lba` on. The caller has the disk
/// to itself (sd.rs's lock where it is the disk; the install is alone).
pub fn read_sectors(lba: u64, buf: &mut [u32]) -> Result<(), &'static str> {
    let total = buf.len() / 128;
    let mut k = 0usize;
    while k < total {
        let n = (total - k).min(MAX_BLOCKS as usize);
        one(lba + k as u64, n, buf[k * 128..].as_mut_ptr() as usize, true)?;
        k += n;
    }
    Ok(())
}

/// The whole sectors `buf` holds, written from `lba` on: only where
/// `open_for_writing` opened, in pieces that end on 256 KiB of the device.
pub fn write_sectors(lba: u64, buf: &[u32]) -> Result<(), &'static str> {
    let total = buf.len() / 128;
    if total == 0 {
        return Ok(());
    }
    // all of it or none of it: nothing is written of a run that leaves its range
    if !writable(lba, total as u64) {
        return Err(SHUT);
    }
    let mut k = 0usize;
    while k < total {
        let at = lba + k as u64;
        let n = (total - k).min(WRITE_BLOCKS - (at % WRITE_BLOCKS as u64) as usize);
        one(at, n, buf[k * 128..].as_ptr() as usize, false)?;
        k += n;
    }
    Ok(())
}

/// What the install needs to know of the device.
#[derive(Clone, Copy)]
pub struct Facts {
    pub sectors: u64,
    pub cid: [u32; 4],
    pub mid: u8,
    pub name: [u8; 6],
}

/// The eMMC up, for the install (HOM3OS runs from the card): its background
/// bring-up waited for, or brought up now if it was stopped or held back.
pub fn ready() -> Result<Facts, &'static str> {
    if !board::EMMC {
        return Err("this board's image does not use an eMMC");
    }
    if is_disk() {
        return Err("HOM3OS runs from the module's eMMC at this start: this takes HOM3OS started from a card (put it in and start again); on a board with no card slot, the chip's own USB loader and a PC");
    }
    let t0 = time::cntpct();
    while alive() && time::us_since(t0) < 15_000_000 {
        sched::sleep_ms(20);
    }
    if alive() {
        return Err("the eMMC is still being brought up: ask again in a moment");
    }
    match WANT.load(Ordering::Acquire) {
        1 => return Err("the eMMC was left alone at this start (hom3os.emmc=off, a recovery entry of the startup menu, or its power domain off): start HOM3OS from the menu's first entry"),
        3 => {
            if !made_ready() {
                return Err("the eMMC's power domain is off");
            }
        }
        2 => {}
        _ => return Err("the boot has not come to the eMMC yet"),
    }
    if matches!(info().state, 0 | 3 | 4) {
        STOPPED.store(false, Ordering::Release);
        run(false);
        say(&dev(), &info(), "nothing was written");
    }
    let (d, i) = (dev(), info());
    if i.state != 1 {
        return Err(i.end.why);
    }
    if !d.sector_mode {
        return Err("the eMMC is a small one addressed by bytes: not one HOM3OS installs on");
    }
    Ok(Facts { sectors: d.sectors, cid: i.cid, mid: i.mid, name: i.name })
}

/// The same facts for what is done from either side (`emmc loader`): of the
/// disk HOM3OS runs from when that is the eMMC, else as `ready`.
pub fn ready_or_disk() -> Result<Facts, &'static str> {
    if !is_disk() {
        return ready();
    }
    let (d, i) = (dev(), info());
    if i.state != 1 || !d.sector_mode {
        return Err("the module's eMMC did not come up as this start's disk");
    }
    Ok(Facts { sectors: d.sectors, cid: i.cid, mid: i.mid, name: i.name })
}

/// The install is over: nothing open for writing, the card clock off until
/// the eMMC is asked for again.
pub fn done() {
    open_for_writing(&[]);
    if !is_disk() {
        card_rest();
    }
}

/// Sectors carried since the start by the disk's and the install's transfers: (read, written).
pub fn carried() -> (u64, u64) {
    (SECTORS_IN.load(Ordering::Acquire), SECTORS_OUT.load(Ordering::Acquire))
}

/// The mode the eMMC runs in now, in a few words.
pub fn mode_name() -> &'static str {
    info().mode.name()
}
