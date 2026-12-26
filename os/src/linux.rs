//! Starting HOM3 Linux (built on Armbian, on the same card or on the module's
//! eMMC) from HOM3OS, on the whole machine. The boot partition's /hom3li/{Image, initrd.img, cmdline} and the
//! board's tree for it (board::LINUX_TREE: /hom3li/hom3li.dtb on the Orange
//! Pi, /ok3588c/hom3.dtb on the Forlinx) go into memory, the
//! device tree gets the command line and the initrd's place, the app is ended
//! and saved, every other core turns itself off, caches are cleaned, the MMU
//! goes off and the kernel is entered the way a boot loader enters it.
//! U-Boot's default stays HOM3OS: a Linux that fails is one power cycle from
//! HOM3OS again.

use crate::draw::Canvas;
use crate::fat::{self, Fat};
use crate::rk3588 as soc;
use crate::sd::Card;
use crate::{fdt_edit, overlay, proc, put_dec, put_u64, puts, sched, smp, time, ui, vault};

// Load addresses: high in the first DRAM bank, clear of HOM3OS's own image
// (which the handover still runs from) and 2 MiB aligned for the kernel.
const IMAGE_BASE: usize = 0x7000_0000;
const IMAGE_CAP: usize = 0x0400_0000;
const INITRD_ADDR: usize = 0x7400_0000;
const INITRD_CAP: usize = 0x0400_0000;
const DTB_ADDR: usize = 0x7800_0000;
const DTB_CAP: usize = 0x0040_0000;
const DTB_SRC: usize = 0x7900_0000;
const CMD_ADDR: usize = 0x7A00_0000;
const CMD_CAP: usize = 0x0001_0000;

// How long the handoff waits for what it has asked to end. Each wait ends
// with the event it waits for; the bound is for a fault, and a start that
// meets one is refused with its reason (laststart.rs keeps it).
/// The app, asked to end: its main thread leaves at its next system call, so
/// one deep in a long read from the card finishes that read first.
const APP_END_MS: u64 = 20_000;
/// HOM3 Linux's window while its kernel is still being read from the card.
const VM_LOAD_MS: u64 = 30_000;
/// Every thread that can stand on another core, once all were asked to end.
const CORES_CLEAR_MS: u64 = 10_000;

static AVAILABLE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The SYS tab shows "Start HOM3 Linux" only when the card has one.
pub fn available() -> bool {
    AVAILABLE.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn set_available(v: bool) {
    AVAILABLE.store(v, core::sync::atomic::Ordering::Relaxed);
}

/// Why this start found no HOM3 Linux on the card: the probe's own reason,
/// shown on the BOOT tab where the whole machine's cards would be (no serial
/// line needed to see it). "" when it was found, or not looked for.
static mut WHY: &str = "";

pub fn set_why(why: &'static str) {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(WHY), why) };
}

pub fn why() -> &'static str {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(WHY)) }
}

/// The card came without HOM3 Linux (the published one does): not one of its
/// files is there, so nothing is offered that would need them.
pub fn absent() -> bool {
    why() == NO_FOLDER
}
const NO_FOLDER: &str = "no /hom3li folder on the boot partition";

// ---- a refusal's reason, with what was found at that moment in it
static mut REASON: [u8; crate::laststart::TEXT_MAX] = [0; crate::laststart::TEXT_MAX];

/// Writes a reason into REASON (the handoff runs on the main loop's thread
/// alone; a reason is made once, just before start() returns it).
struct Reason {
    n: usize,
}

impl Reason {
    fn new() -> Reason {
        Reason { n: 0 }
    }
    fn s(mut self, t: &str) -> Reason {
        for &ch in t.as_bytes() {
            if self.n < crate::laststart::TEXT_MAX {
                unsafe { (core::ptr::addr_of_mut!(REASON) as *mut u8).add(self.n).write_volatile(ch) };
                self.n += 1;
            }
        }
        self
    }
    fn d(self, v: u64) -> Reason {
        let mut b = [0u8; 20];
        let mut k = 0;
        let mut v = v;
        loop {
            b[k] = b'0' + (v % 10) as u8;
            k += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        let mut r = self;
        while k > 0 {
            k -= 1;
            r = r.s(core::str::from_utf8(&b[k..k + 1]).unwrap_or("?"));
        }
        r
    }
    fn done(self) -> &'static str {
        let t = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(REASON) as *const u8, self.n) };
        core::str::from_utf8(t).unwrap_or("the start was refused")
    }
}

/// A thread by what it is (sched.rs gives its name): for a reason a user reads.
pub fn thread_words(name: &str) -> &'static str {
    match name {
        "warm" => "the read-ahead of the app's start",
        "emmc" => "the eMMC's bring-up",
        "vmload" => "the loader of HOM3 Linux's window",
        "vdisk" => "the disk of HOM3 Linux's window",
        "vusb" => "the USB link of HOM3 Linux's window",
        "vcpu" => "a CPU of HOM3 Linux's window",
        "user" => "a thread of the app",
        "app" => "the app's main thread",
        _ => "a thread",
    }
}

/// Why the app is still there after APP_END_MS: what its main thread is in.
/// (Each reason is worded to fit BOOT's card whole: three lines of it.)
fn why_app() -> &'static str {
    let r = Reason::new().s("the app had not ended after ").d(APP_END_MS / 1000).s(" s: ");
    if !proc::running() {
        return r.s("it was still being loaded").done();
    }
    let (nr, since) = sched::sys_of(sched::proc_main());
    if nr == 0 {
        r.s("its main thread is in its own code and makes no system call").done()
    } else {
        r.s("its main thread is in ").s(sched::sys_name(nr)).s(" (").d(time::uptime_ms_raw().saturating_sub(since) / 1000).s(" s in that system call)").done()
    }
}

/// Why the other cores cannot be turned off: the thread still beyond core 0.
fn why_thread(b: &sched::Beyond) -> &'static str {
    let words = thread_words(b.name);
    let mut r = Reason::new().s(words);
    if words == "a thread" {
        r = r.s(" (").s(b.name).s(")");
    }
    r = if b.core < crate::cpu::NCPU { r.s(" was still on core ").d(b.core as u64).s(" after ") } else { r.s(" could still run on another core after ") };
    r = r.d(CORES_CLEAR_MS / 1000).s(" s");
    if b.sys != 0 {
        r = r.s(", in ").s(sched::sys_name(b.sys)).s(" for ").d(time::uptime_ms_raw().saturating_sub(b.sys_ms) / 1000).s(" s");
    }
    r.done()
}

/// Why the cores that were asked to turn off did not all do so: which stayed.
fn why_cores(off: usize, expected: usize) -> &'static str {
    let parked = smp::parked_mask();
    let mut r = Reason::new().d(expected.saturating_sub(off) as u64).s(" of the ").d(expected as u64).s(" other cores did not turn off within 2 s with nothing left to run (");
    let mut first = true;
    for c in 1..crate::cpu::NCPU {
        if sched::online_cpus() & (1 << c) != 0 && parked & (1 << c) == 0 {
            r = r.s(if first { "core " } else { ", " }).d(c as u64);
            first = false;
        }
    }
    r.s(")").done()
}

/// HOM3 Linux's desktop for its next start (BOOT > HOM3 Linux desktop, or
/// `linux desktop kde|gnome`): GNOME, or KDE Plasma when HOM3 Linux has it
/// installed (its setup then leaves the empty file /hom3li/kde on the boot
/// partition, which is how HOM3OS knows to offer it). HOM3 Linux is told
/// with one word on its command line, hom3.desktop=..., which a unit of its
/// own (hom3-desktop) reads before the login screen comes up.
static KDE_THERE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static KDE_WANTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn has_kde() -> bool {
    KDE_THERE.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn kde() -> bool {
    has_kde() && KDE_WANTED.load(core::sync::atomic::Ordering::Relaxed)
}

pub fn set_kde(on: bool) {
    KDE_WANTED.store(on, core::sync::atomic::Ordering::Relaxed);
}

/// " hom3.time=<seconds since 1970>" for HOM3 Linux's command line when
/// HOM3OS knows the time (its clock chip, believed, or `date set`); nothing
/// otherwise. A unit of HOM3 Linux's own (hom3-clock) moves its clock forward
/// to it, never back. Returns the length written.
fn put_h4(v: u32) {
    let d = b"0123456789abcdef";
    let b = [d[((v >> 12) & 15) as usize], d[((v >> 8) & 15) as usize], d[((v >> 4) & 15) as usize], d[(v & 15) as usize]];
    puts(core::str::from_utf8(&b).unwrap_or("????"));
}

/// For the PCIe work: the clock gates, soft resets and power state as HOM3OS
/// runs the chip, said at each handoff (reads of the always-on clock and
/// power units only; nothing is written). HOM3 Linux's report carries the
/// same registers as its kernel runs them with PCIe up: the difference is
/// what HOM3OS's own bring-up has to switch on.
fn pcie_facts() {
    let rows: [(&str, usize, usize); 4] = [
        ("clock gates (CRU +0x800)", soc::CRU + 0x800, 78),
        ("soft resets (CRU +0xa00)", soc::CRU + 0xA00, 78),
        ("PHP clock gates (CRU +0x8800)", soc::CRU + 0x8800, 4),
        ("PHP soft resets (CRU +0x8a00)", soc::CRU + 0x8A00, 4),
    ];
    for (name, base, n) in rows.iter() {
        puts("linux: for PCIe, HOM3OS's ");
        puts(name);
        puts(":");
        for i in 0..*n {
            puts(" ");
            put_h4(crate::mmio::rd(base + 4 * i) & 0xFFFF);
        }
        puts("\n");
    }
    puts("linux: for PCIe, HOM3OS's power unit (PMU +0x100, 32-bit words):");
    for i in 0..48 {
        let v = crate::mmio::rd(soc::PMU + 0x100 + 4 * i);
        puts(" ");
        put_h4(v >> 16);
        put_h4(v & 0xFFFF);
    }
    puts("\n");
}

pub fn time_arg(out: &mut [u8; 32]) -> usize {
    match crate::rtc::known_epoch() {
        Some(t) => time_word(t, out),
        // not known (no `date set`, a clock chip that lost its time): the
        // build's date is still a floor, said as one
        None => epoch_word(b" hom3.floor=", crate::rtc::floor_epoch(), out),
    }
}

/// The word itself (pure).
pub fn time_word(t: u64, out: &mut [u8; 32]) -> usize {
    epoch_word(b" hom3.time=", t, out)
}

/// ` name=<seconds since 1970>` (pure).
pub fn epoch_word(head: &[u8], t: u64, out: &mut [u8; 32]) -> usize {
    out[..head.len()].copy_from_slice(head);
    let mut d = [0u8; 20];
    let mut n = 0;
    let mut v = t;
    loop {
        d[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in 0..n {
        out[head.len() + i] = d[n - 1 - i];
    }
    head.len() + n
}

/// The word for HOM3 Linux's command line (leading space included).
pub fn desktop_arg() -> &'static [u8] {
    if kde() {
        b" hom3.desktop=plasma"
    } else {
        b" hom3.desktop=gnome"
    }
}

/// What the card holds for Linux: the boot partition and the four entries.
pub struct Found {
    pub(crate) boot: u64,
    pub(crate) image: fat::Entry,
    pub(crate) initrd: fat::Entry,
    dtb: fat::Entry,
    /// hom3live.dtb, when the setup made one: the tree that says the panel is
    /// already on (HOM3OS leaves it so through the handoff). An 8.3 name: this
    /// FAT reader matches short names only (hom3li-live.dtb was never found)
    live: Option<fat::Entry>,
    /// vmimage, when the setup installed one: the HOM3 build of this kernel
    /// for the guest (a framebuffer driver, virtio input and disk built in).
    /// `vm` prefers it; the handoff never uses it. An 8.3 name.
    pub(crate) vmimage: Option<fat::Entry>,
    cmd: fat::Entry,
}

/// The root of HOM3 Linux as the boot menu's command line names it, for the
/// guest (hv.rs): the `root=`, `rootfstype=` and `rootwait` words of
/// hom3li/cmdline, space-separated into `out`. 0 when there is no root=.
pub fn root_args(c: &Card, f: &Found, out: &mut [u8]) -> Result<usize, &'static str> {
    let fs = Fat::open(c, f.boot)?;
    let n = fs.read_to(c, f.cmd.0, f.cmd.1, CMD_ADDR, CMD_CAP)?;
    let cmd = unsafe { core::slice::from_raw_parts(CMD_ADDR as *const u8, n) };
    let mut o = 0usize;
    let mut have_root = false;
    for w in cmd.split(|&b| b == b' ' || b == b'\n' || b == b'\r' || b == b'\t') {
        if w.is_empty() {
            continue;
        }
        let keep = w.starts_with(b"root=") || w.starts_with(b"rootfstype=") || w == b"rootwait";
        if !keep {
            continue;
        }
        if w.starts_with(b"root=") {
            have_root = true;
        }
        if o + w.len() + 1 > out.len() {
            break;
        }
        if o > 0 {
            out[o] = b' ';
            o += 1;
        }
        out[o..o + w.len()].copy_from_slice(w);
        o += w.len();
    }
    Ok(if have_root { o } else { 0 })
}

/// Is there a HOM3 Linux to start on this card? (/hom3li on HOM3BOOT, as the
/// dual image lays it out.)
pub fn probe(c: &Card) -> Result<Found, &'static str> {
    // the boot partition: GPT name "HOM3BOOT", or "boot" (the cards' base
    // image's), else the card's first partition (its FAT label is HOM3BOOT
    // either way); on the module's eMMC by HOM3's own name alone
    let boot = match vault::boot_part(c).map_err(|_| "card unreadable")? {
        Some((first, _)) => first,
        None if c.emmc => return Err("no partition named HOM3BOOT on the module's eMMC"),
        None => vault::gpt_first(c).map_err(|_| "card unreadable")?.ok_or("no partition on the card")?.0,
    };
    let f = Fat::open(c, boot)?;
    let (dir, _, is_dir) = f.find(c, None, "hom3li")?.ok_or(NO_FOLDER)?;
    if !is_dir {
        return Err("/hom3li is not a folder");
    }
    let get = |n: &str| -> Result<fat::Entry, &'static str> {
        let e = f.find(c, Some(dir), n)?.ok_or("a file is missing in /hom3li")?;
        if e.2 || e.1 == 0 {
            return Err("a file in /hom3li is empty");
        }
        Ok(e)
    };
    // the handoff tree (the panel left on for Linux): a board with a panel
    // only. On any other board one is never used, whoever left it there (it is
    // the Orange Pi's panel tree: HOM3 Linux's setup there writes it)
    let live = match f.find(c, Some(dir), "hom3live.dtb") {
        Ok(Some(e)) if !e.2 && e.1 != 0 && crate::board::PANEL.is_some() => Some(e),
        _ => None,
    };
    // KDE Plasma installed in HOM3 Linux: its setup leaves this marker
    KDE_THERE.store(matches!(f.find(c, Some(dir), "kde"), Ok(Some(e)) if !e.2), core::sync::atomic::Ordering::Relaxed);
    let vmimage = match f.find(c, Some(dir), "vmimage") {
        Ok(Some(e)) if !e.2 && e.1 != 0 => Some(e),
        _ => None,
    };
    // the tree HOM3 Linux gets on the whole machine, where this board keeps it
    // (board::LINUX_TREE): the Orange Pi's beside its kernel in /hom3li, the
    // Forlinx's in its own folder beside mainline's
    let dtb = match crate::board::LINUX_TREE {
        ("hom3li", file) => get(file)?,
        (folder, file) => {
            let (bd, _, bd_is_dir) = f.find(c, None, folder)?.ok_or("this board's folder is not on the boot partition")?;
            if !bd_is_dir {
                return Err("this board's folder on the boot partition is not a folder");
            }
            match f.find(c, Some(bd), file)? {
                Some(e) if !e.2 && e.1 != 0 => e,
                _ => return Err("this board's tree for HOM3 Linux is not on the boot partition"),
            }
        }
    };
    Ok(Found { boot, image: get("Image")?, initrd: get("initrd.img")?, dtb, live, vmimage, cmd: get("cmdline")? })
}

/// Start Linux. Never returns on success; returns why on failure (by then the
/// app has been ended and the other cores are off: the caller restarts).
/// The panel path's register ranges, the ones HOM3 Linux's own reader of them
/// prints (hom3-display-regs): name, base, bytes.
const DISPLAY_REGS: [(&str, usize, usize); 9] = [
    ("VOP2 SYS", 0xFDD9_0000, 0x100),
    ("VOP2 OVL", 0xFDD9_0600, 0x100),
    ("VOP2 VP3", 0xFDD9_0F00, 0x100),
    ("VOP2 Cluster3", 0xFDD9_1600, 0x80),
    ("VOP2 Esmart3", 0xFDD9_1E00, 0x80),
    ("DSI1", 0xFDE3_0000, 0x400),
    ("DCPHY1", 0xFEDB_0000, 0x200),
    ("CRU CLKSEL110-117", 0xFD7C_04B8, 0x20),
    ("CRU GATE_CON50-69", 0xFD7C_08C8, 0x50),
];

/// `mem` without [lo, hi): a bank that holds it is split (at most 8 out).
fn carve(mem: &[(u64, u64)], lo: u64, hi: u64, out: &mut [(u64, u64); 8]) -> usize {
    let mut n = 0usize;
    for &(b, sz) in mem.iter() {
        let e = b + sz;
        if hi <= b || lo >= e {
            if n < 8 {
                out[n] = (b, sz);
                n += 1;
            }
            continue;
        }
        if lo > b && n < 8 {
            out[n] = (b, lo - b);
            n += 1;
        }
        if hi < e && n < 8 {
            out[n] = (hi, e - hi);
            n += 1;
        }
    }
    n
}

fn hex8(v: u32) {
    let d = b"0123456789abcdef";
    let mut b = [0u8; 8];
    for i in 0..8 {
        b[i] = d[((v >> (28 - 4 * i)) & 0xF) as usize];
    }
    puts(core::str::from_utf8(&b).unwrap_or("????????"));
}

fn display_regs() {
    puts("== the panel path's registers as HOM3OS runs them (the panel showing); HOM3 Linux's report prints the same lines:\n");
    for (name, base, n) in DISPLAY_REGS.iter() {
        puts("[");
        puts(name);
        puts("]\n");
        let mut a = 0usize;
        while a < *n {
            puts("  ");
            hex8((*base + a) as u32);
            puts(":");
            let mut k = 0usize;
            while k < 8 && a + 4 * k < *n {
                puts(" ");
                hex8(unsafe { core::ptr::read_volatile((*base + a + 4 * k) as *const u32) });
                k += 1;
            }
            puts("\n");
            a += 32;
        }
    }
}

/// How the whole machine goes over to HOM3 Linux.
///
/// MODE_PANEL, the default: HOM3OS's panel stays powered and out of reset,
/// holding the settings HOM3OS sent it, and its link is held too: video
/// stops, the DSI host goes to command mode and stays powered with its PHY,
/// so the lanes rest in their stop state until Linux sets the host up
/// itself. The VOP goes over in its reset state and every pin but the
/// panel's two lines as at power-on. Linux gets hom3live.dtb, in which the
/// panel has no reset or power line and no power-up commands: it starts its
/// own display from nothing and only streams. Why this shape: Linux's
/// picture has shown on the panel only when HOM3OS had set the panel up AND
/// the link was alive until Linux took the host over; with the host and PHY
/// switched off at the handoff the panel stayed dark, and Linux's own setting
/// up of the panel has never shown a picture. Before it leaves, HOM3OS asks the panel for its
/// power mode over that link and prints the answer.
///
/// MODE_MONITOR: everything as at power-on and the panel's output switched
/// off in the tree: HOM3 Linux, the monitor alone.
///
/// MODE_RUNNING, `linux running`: the panel's video port,
/// DSI host and VOP left running for Linux to adopt. On the board Linux's
/// display driver then timed out on that video port every 10 s and the
/// panel stayed black; kept for comparison.
pub const MODE_PANEL: u8 = 0;
pub const MODE_MONITOR: u8 = 1;
pub const MODE_RUNNING: u8 = 2;
static MODE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(MODE_PANEL);

pub fn want(mode: u8) {
    MODE.store(mode, core::sync::atomic::Ordering::Relaxed);
}

/// The bits that keep the panel powered (its enable line high) and out of
/// reset (its reset line high), as outputs, muxed as GPIO: never written by
/// the MODE_PANEL handoff, so neither line moves.
pub fn panel_keep() -> [(usize, u32); 6] {
    // the board's panel lines; a board with no panel wired keeps nothing (and
    // never gets here: start() offers the whole machine only where
    // board::WHOLE_LINUX says so, and the panel path only with a panel)
    let pw = match crate::board::PANEL {
        Some(pw) => pw,
        None => return [(0, 0); 6],
    };
    let (en_base, en_pin) = pw.enable;
    let (rst_base, rst_pin) = pw.reset;
    let bank = |base: usize| ((base - 0xFEC2_0000) >> 16) as u32 + 1;
    let (edr, eddr, emux, eb, em) = soc::pin_bits(bank(en_base), en_pin);
    let (rdr, rddr, rmux, rb, rm) = soc::pin_bits(bank(rst_base), rst_pin);
    [(edr, eb), (eddr, eb), (emux, em), (rdr, rb), (rddr, rb), (rmux, rm)]
}

pub fn start(cv: Option<&Canvas>, uis: &ui::Ui, c: &Card, f: &Found, vault_lba: u64, mem: &[(u64, u64)]) -> &'static str {
    // the two panel modes need the tree that says the panel is already on
    // (hom3live.dtb, written by HOM3 Linux's setup); without it, the monitor
    // the whole machine goes to HOM3 Linux only where this board's image
    // offers it: HOM3 Linux's own kernel and its tree for this board must be
    // on the card, and everything below was proven on the board it names
    if !crate::board::WHOLE_LINUX {
        return "this board's image does not hand the whole machine to HOM3 Linux (HOM3 Linux in its window does not depend on the board)";
    }
    let mode = MODE.load(core::sync::atomic::Ordering::Relaxed);
    // the panel left on for Linux, either way: only on a board that has its panel wired
    let panel = crate::board::PANEL.is_some();
    let live = if mode == MODE_RUNNING && panel { f.live } else { None };
    let kept = if mode == MODE_PANEL && panel { f.live } else { None };
    if mode != MODE_MONITOR && panel && f.live.is_none() {
        puts("linux: no hom3live.dtb on the card (HOM3 Linux's setup writes it): the monitor alone this time\n");
    }
    // the handoff is long on purpose (saves, loads, then HOM3OS leaves): the
    // main loop's heartbeat check stays quiet (main.rs); set back if it returns
    crate::MAIN_AWAY.store(true, core::sync::atomic::Ordering::Relaxed);
    let r = start_inner(cv, uis, c, f, vault_lba, mem, live, kept);
    crate::MAIN_AWAY.store(false, core::sync::atomic::Ordering::Relaxed);
    r
}

#[allow(clippy::too_many_arguments)]
fn start_inner(cv: Option<&Canvas>, uis: &ui::Ui, c: &Card, f: &Found, vault_lba: u64, mem: &[(u64, u64)], live: Option<fat::Entry>, kept: Option<fat::Entry>) -> &'static str {
    // U-Boot fills the device tree's memory map when it boots Linux; here HOM3OS
    // does, with the map U-Boot gave HOM3OS. Without one Linux has no memory.
    if mem.is_empty() {
        return "no memory map from the boot device tree to hand to Linux";
    }
    // all of the board's DRAM, from the firmware's own DDR record when it checks
    // out (src/memmap.rs); otherwise the boot device tree's map (the low 4 GiB)
    let mut fw = [(0u64, 0u64); 8];
    let floor: u64 = mem.iter().map(|m| m.1).sum();
    let (mem, mem_from) = match crate::memmap::firmware_banks(&mut fw, floor) {
        Ok(n) => (&fw[..n], "the firmware's DDR record"),
        Err(why) => {
            puts("linux: the firmware's DDR record is not used: ");
            puts(why);
            puts("\n");
            crate::memmap::dump_head();
            (mem, "the boot device tree")
        }
    };
    if let Some(cv) = cv {
        ui::final_screen(cv, uis, "Starting HOM3 Linux", "saving, then loading");
    }
    puts("linux: ending the app\n");
    crate::app_unwanted();
    // The read-ahead of the app's start ends here, for good (warm.rs). Its
    // thread stands on one of cores 1 to 3, which are turned off below from
    // their idle loops: left reading its list, it would keep that core from
    // ever reaching one, and the start would be refused.
    crate::warm::stop();
    // and so does the eMMC's bring-up if it is still under way (emmc.rs: a
    // thread on cores 1 to 3 like the read-ahead's; it ends at its next command)
    crate::emmc::stop();
    // The app is asked to end and waited for: an event, not a time. Its main
    // thread leaves at its next system call, so one deep in a long read from
    // the card finishes that read first; a program still being loaded is
    // asked the moment it runs.
    let t0 = time::uptime_ms_raw();
    loop {
        if proc::running() && !proc::exiting() {
            proc::request_exit(137);
        }
        if !proc::busy() || time::uptime_ms_raw().saturating_sub(t0) >= APP_END_MS {
            break;
        }
        time::delay_ms(20);
    }
    if proc::busy() {
        return why_app();
    }
    // the read-ahead's thread is gone within one card transfer of being told
    // (it says so itself); the card is then the save's alone
    let tw = time::uptime_ms_raw();
    while (crate::warm::alive() || crate::emmc::alive()) && time::uptime_ms_raw().saturating_sub(tw) < 5000 {
        sched::sleep_ms(5);
    }
    sched::wait_user_threads_off(1000);
    if vault_lba != 0 && !overlay::dropped() {
        // a save already running (the autosave) finishes first; then whatever is
        // still unsaved (a refused, cut-off save lost the newest changes before)
        match overlay::final_save(c, vault_lba, 30_000) {
            Ok(Some((n, b))) => {
                puts("saved: ");
                put_dec(n as u32);
                puts(" nodes, ");
                put_u64((b / 1024) as u64);
                puts(" KiB\n");
            }
            Ok(None) => puts("saved: already up to date\n"),
            Err(e) => {
                puts("save: ");
                puts(e);
                puts("\n");
            }
        }
    }
    // this start is going over: a refusal on record from an earlier one is
    // cleared on the card (nothing on record: nothing written)
    crate::laststart::went_over(c, vault_lba);
    // HOM3 Linux running inside HOM3OS (`vm`) holds its cores with the
    // guest's controls, and has the file system open that full HOM3 Linux
    // mounts next: it ends first, cleanly (its own sync, read-only, power
    // off; ended at once if that takes too long), so its cores are HOM3OS's
    // again and can park. One whose kernel is still being read from the card
    // is not running yet: its loader (on cores 1 to 3) is waited for first,
    // then it is ended as a running one is.
    let t1 = time::uptime_ms_raw();
    while crate::hv::loading() && time::uptime_ms_raw().saturating_sub(t1) < VM_LOAD_MS {
        sched::sleep_ms(10);
    }
    if crate::hv::loading() {
        return "HOM3 Linux's window was still being loaded after 30 s (stop it on BOOT, then start HOM3 Linux again)";
    }
    if crate::hv::running() {
        puts("linux: ending HOM3 Linux inside HOM3OS first (its disk left clean; its cores go back to HOM3OS)\n");
        if !crate::hv::stop_and_wait(20_000) {
            return "HOM3 Linux inside HOM3OS did not stop (vm stop, then try again)";
        }
    }
    // Every other core is turned off from its idle loop, which a core reaches
    // only with nothing left to run. So first: no thread but the idle ones
    // may be left beyond core 0 (the app's, the read-ahead's, a guest's were
    // all ended above). Waited for as an event; what is still there after
    // the bound is named in the refusal.
    let t2 = time::uptime_ms_raw();
    let mut left = sched::beyond_core0();
    while left.is_some() && time::uptime_ms_raw().saturating_sub(t2) < CORES_CLEAR_MS {
        sched::sleep_ms(5);
        left = sched::beyond_core0();
    }
    if let Some(b) = left {
        return why_thread(&b);
    }
    let expected = (sched::online_cpus().count_ones() as usize).saturating_sub(1);
    let off = smp::park_others(expected, 2000);
    puts("linux: ");
    put_dec(off as u32);
    puts(" of ");
    put_dec(expected as u32);
    puts(" other cores off\n");
    if off < expected {
        return why_cores(off, expected);
    }
    let fs = match Fat::open(c, f.boot) {
        Ok(x) => x,
        Err(e) => return e,
    };
    // the command line (the boot menu's own)
    let n = match fs.read_to(c, f.cmd.0, f.cmd.1, CMD_ADDR, CMD_CAP) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let cmd = unsafe { core::slice::from_raw_parts(CMD_ADDR as *const u8, n) };
    let mut end = cmd.len();
    while end > 0 && (cmd[end - 1] == b'\n' || cmd[end - 1] == b'\r' || cmd[end - 1] == b' ') {
        end -= 1;
    }
    // The panel path (the test): Linux's early console on this UART and every
    // kernel message, so a failure in its first moments shows on the serial
    // console.
    const PANEL_EXTRA: &[u8] = b" earlycon=uart8250,mmio32,0xfeb50000 loglevel=7";
    let end = if live.is_some() && end + PANEL_EXTRA.len() <= CMD_CAP {
        unsafe { core::ptr::copy_nonoverlapping(PANEL_EXTRA.as_ptr(), (CMD_ADDR + end) as *mut u8, PANEL_EXTRA.len()) };
        end + PANEL_EXTRA.len()
    } else {
        end
    };
    // Every other start: the same early console, at the card's own quiet
    // level (a stop before the serial driver is up shows there, nothing else
    // does), and a kernel log that holds a whole start: its default one can
    // lose the first minute.
    const EARLY: &[u8] = b" earlycon=uart8250,mmio32,0xfeb50000";
    const KEEP_LOG: &[u8] = b" log_buf_len=16M";
    let end = if live.is_none() && end + EARLY.len() <= CMD_CAP {
        unsafe { core::ptr::copy_nonoverlapping(EARLY.as_ptr(), (CMD_ADDR + end) as *mut u8, EARLY.len()) };
        end + EARLY.len()
    } else {
        end
    };
    let end = if end + KEEP_LOG.len() <= CMD_CAP {
        unsafe { core::ptr::copy_nonoverlapping(KEEP_LOG.as_ptr(), (CMD_ADDR + end) as *mut u8, KEEP_LOG.len()) };
        end + KEEP_LOG.len()
    } else {
        end
    };
    // How this Linux was started, for its own records: a direct start from the
    // boot menu and HOM3OS's plain handoff otherwise share one command line, so
    // HOM3 Linux's report could not tell them apart. The kernel passes words it
    // does not know to user space and ignores them.
    let mark: &[u8] = if live.is_some() {
        b" hom3os.handoff=panel"
    } else if kept.is_some() {
        b" hom3os.handoff=kept"
    } else {
        b" hom3os.handoff=plain"
    };
    let end = if end + mark.len() <= CMD_CAP {
        unsafe { core::ptr::copy_nonoverlapping(mark.as_ptr(), (CMD_ADDR + end) as *mut u8, mark.len()) };
        end + mark.len()
    } else {
        end
    };
    // which desktop its login offers first (BOOT > HOM3 Linux desktop)
    let dsk = desktop_arg();
    let end = if end + dsk.len() <= CMD_CAP {
        unsafe { core::ptr::copy_nonoverlapping(dsk.as_ptr(), (CMD_ADDR + end) as *mut u8, dsk.len()) };
        end + dsk.len()
    } else {
        end
    };
    // and the time, when HOM3OS knows it
    let mut tw = [0u8; 32];
    let tn = time_arg(&mut tw);
    let end = if end + tn <= CMD_CAP {
        unsafe { core::ptr::copy_nonoverlapping(tw.as_ptr(), (CMD_ADDR + end) as *mut u8, tn) };
        end + tn
    } else {
        end
    };
    // and, when starts before this one were refused, how many and the last
    // reason, as one word (laststart.rs): HOM3 Linux's report carries its
    // command line, so the reason reaches whoever reads the report from a
    // board with no serial cable
    let mut rw = [0u8; 128];
    let rn = crate::laststart::command_word(&mut rw);
    let end = if rn > 0 && end + rn <= CMD_CAP {
        unsafe { core::ptr::copy_nonoverlapping(rw.as_ptr(), (CMD_ADDR + end) as *mut u8, rn) };
        end + rn
    } else {
        end
    };
    // (its kernel stays as quiet as the card's own command line makes it:
    // the same console is its screens' first text, and no boot text belongs
    // on them; what goes wrong after a login is said by its session watch)
    let cmd = unsafe { core::slice::from_raw_parts(CMD_ADDR as *const u8, end) };
    // the kernel: its header first, then the whole image at base + text_offset
    if let Err(e) = fs.read_to(c, f.image.0, if f.image.1 < 4096 { f.image.1 } else { 4096 }, DTB_SRC, DTB_CAP) {
        return e;
    }
    let h = unsafe { core::slice::from_raw_parts(DTB_SRC as *const u8, 64) };
    if h[56] != b'A' || h[57] != b'R' || h[58] != b'M' || h[59] != 0x64 {
        return "/hom3li/Image is not an arm64 Linux kernel";
    }
    let text_off = u64::from_le_bytes([h[8], h[9], h[10], h[11], h[12], h[13], h[14], h[15]]) as usize;
    let flags = u64::from_le_bytes([h[24], h[25], h[26], h[27], h[28], h[29], h[30], h[31]]);
    if flags & 8 == 0 || text_off >= 0x0020_0000 {
        return "this kernel wants a fixed load address; HOM3OS loads kernels that run anywhere";
    }
    let entry = IMAGE_BASE + text_off;
    puts("linux: kernel ");
    put_u64((f.image.1 / 1024) as u64);
    puts(" KiB, initrd ");
    put_u64((f.initrd.1 / 1024) as u64);
    puts(" KiB, device tree ");
    // the live tree, when the setup made one: the panel stays on through the
    // handoff and Linux only streams to it (no reset, no init sequence)
    let tree = live.or(kept).unwrap_or(f.dtb);
    put_u64((tree.1 / 1024) as u64);
    puts(if live.is_some() || kept.is_some() { " KiB (hom3live.dtb: the panel already set up): loading\n" } else { " KiB: loading\n" });
    let img = match fs.read_to(c, f.image.0, f.image.1, entry, IMAGE_CAP - text_off) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let ird = match fs.read_to(c, f.initrd.0, f.initrd.1, INITRD_ADDR, INITRD_CAP) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let dtb_n = match fs.read_to(c, tree.0, tree.1, DTB_SRC, DTB_CAP) {
        Ok(n) => n,
        Err(e) => return e,
    };
    // the tree must be this board's own: one that names another board HOM3OS
    // is built for (an Orange Pi's tree on another board's card, say) would have
    // HOM3 Linux drive that board's pins as if they were this one's, as the
    // boot's own check refuses for HOM3OS (main.rs board_check)
    match unsafe { crate::fdt::Fdt::from_ptr(DTB_SRC as *const u8) } {
        None => return "the device tree for HOM3 Linux on the card is not a device tree",
        Some(t) => {
            if let crate::board::Fit::Other(_) = crate::board::fit(|n| t.root_compatible(n)) {
                return "the device tree for HOM3 Linux on the card names another board: not started";
            }
        }
    }
    let src = unsafe { core::slice::from_raw_parts(DTB_SRC as *const u8, dtb_n) };
    let dst = unsafe { core::slice::from_raw_parts_mut(DTB_ADDR as *mut u8, DTB_CAP) };
    // the panel path: the panel's framebuffer, which the kept video port goes on
    // scanning, is not Linux's memory (else Linux reuses it)
    let mut carved = [(0u64, 0u64); 8];
    let mem: &[(u64, u64)] = if live.is_some() {
        let (fb, _, h, stride) = crate::screen::panel();
        let lo = (fb as u64) & !0x1F_FFFF;
        let hi = ((fb + h * stride * 4) as u64 + 0x1F_FFFF) & !0x1F_FFFF;
        let n = carve(mem, lo, hi, &mut carved);
        puts("linux: the panel's framebuffer kept out of Linux's memory: ");
        put_u64(lo >> 20);
        puts(" MiB to ");
        put_u64(hi >> 20);
        puts(" MiB\n");
        &carved[..n]
    } else {
        mem
    };
    // the plain handoff: HOM3 Linux starts on the monitor (the card says so);
    // the panel's output and backlight go over switched off, whatever tree
    // the card holds. The panel path hands the lit panel over as it is.
    // (a board without a panel: its tree is handed over as it is)
    const PANEL_NODES: [&[u8]; 2] = [b"dsi@fde30000", b"backlight"];
    let panel = crate::board::PANEL.is_some();
    let off: &[&[u8]] = if live.is_some() || kept.is_some() || !panel { &[] } else { &PANEL_NODES };
    if kept.is_some() {
        puts("linux: the panel stays powered and set up by HOM3OS, its link held in its stop state; HOM3 Linux starts its own display and streams to it (the panel is dark until its first picture)\n");
    } else if live.is_none() && panel {
        puts("linux: the panel's output is switched off in the tree handed over: HOM3 Linux starts on the monitor\n");
    }
    // HOM3 running from the module's eMMC: HOM3 Linux's own disk is there
    // too, so the eMMC, off in HOM3's tree, goes over switched on
    const EMMC_NODE: [&[u8]; 1] = [b"mmc@fe2e0000"];
    let on: &[&[u8]] = if c.emmc { &EMMC_NODE } else { &[] };
    if c.emmc {
        puts("linux: the module's eMMC is switched on in the tree handed over: HOM3 Linux's disk is on it\n");
    }
    let dtb_len = match fdt_edit::with_chosen(src, dst, cmd, (INITRD_ADDR as u64, (INITRD_ADDR + ird) as u64), mem, off, on) {
        Ok(n) => n,
        Err(e) => return e,
    };
    pcie_facts();
    puts("linux: command line: ");
    for &ch in cmd.iter() {
        if ch >= 0x20 && ch < 0x7f {
            crate::putb(ch);
        }
    }
    puts("\nlinux: memory map from ");
    puts(mem_from);
    puts(": ");
    let mut total = 0u64;
    for &(base, size) in mem {
        put_u64(base >> 20);
        puts(" MiB +");
        put_u64(size >> 20);
        puts(" MiB  ");
        total += size;
    }
    puts("(");
    put_u64(total >> 20);
    puts(" MiB)\n");
    // the display pipeline as power-on leaves it, so Linux finds what it finds
    // after U-Boot: every video port in standby, latched; the DSI host back to
    // its defaults (APB reset pulse, as its driver's probe does); the VOP
    // resets asserted again (HOM3OS found them asserted at power-on and
    // released them). HDMI (window, PHY, controller) was put back by
    // stages::hdmi_off before the app was ended.
    //
    // Not on the panel path: there the panel's video port, the DSI host and the
    // VOP stay running for Linux. With this teardown there the panel fades on its
    // last frame and Linux times out on a VOP held in reset.
    if kept.is_some() {
        // the glass goes dark first, not to a frozen frame: the backlight off
        if let Some(pw) = crate::board::PANEL {
            soc::pwm_off(pw.pwm);
        }
        // video stops at the DSI host, whose lanes then rest in their stop
        // state with the PHY powered, and at every video port
        let cmd_ok = crate::display::link_rests();
        for vp in 0..4 {
            let v = crate::vop2::Vop { base: 0xFDD9_0000, vp };
            v.vp_standby();
            v.cfg_done();
        }
        time::delay_ms(40);
        if !cmd_ok {
            // seen at handoffs that work: the host is given 10 ms and a frame
            // takes 18.5; nothing is done about it
            puts("linux: the DSI host had not confirmed command mode within 10 ms (a frame takes 18.5 ms); the handoff goes on as it has worked\n");
        }
        // the VOP back to its reset state by a pulse on its resets (released
        // again: as Linux finds it at power-on); the DSI host and its PHY are
        // not touched, so the panel never sees its lanes go undefined
        for &id in [soc::RST_D_VOP3, soc::RST_H_VOP, soc::RST_A_VOP].iter() {
            soc::rst_assert(id);
        }
        time::delay_ms(5);
        for &id in [soc::RST_A_VOP, soc::RST_H_VOP, soc::RST_D_VOP3].iter() {
            soc::rst_deassert(id);
        }
        time::delay_ms(5);
    } else if live.is_none() {
        for vp in 0..4 {
            let v = crate::vop2::Vop { base: 0xFDD9_0000, vp };
            v.vp_standby();
            v.cfg_done();
        }
        time::delay_ms(40);
        soc::rst_assert(soc::RST_P_DSIHOST1);
        time::delay_us(20);
        soc::rst_deassert(soc::RST_P_DSIHOST1);
        for &id in [soc::RST_D_VOP3, soc::RST_H_VOP, soc::RST_A_VOP].iter() {
            soc::rst_assert(id);
        }
        time::delay_ms(5);
    } else {
        // the video ports HOM3OS used besides the panel's (HDMI's VP0 was put
        // back by stages::hdmi_off): VP3 alone keeps running
        for vp in 0..3 {
            let v = crate::vop2::Vop { base: 0xFDD9_0000, vp };
            v.vp_standby();
            v.cfg_done();
        }
        // VP3, the DSI host and the panel stay running, but the window goes
        // off: the VOP's IOMMU can only be reset with no memory reads in
        // flight, and Linux resets it before its first frame (with the window
        // still scanning: "rk_iommu FORCE_RESET command timed out", "vp3 failed
        // to attach dma mapping"). The panel stays powered and lit, black,
        // until Linux draws. Two frames for the change to latch.
        let v3 = crate::vop2::Vop { base: 0xFDD9_0000, vp: 3 };
        v3.window_disable(&crate::vop2::ESMART3);
        v3.cfg_done();
        time::delay_ms(40);
        puts("linux: the panel's window off (no reads for Linux's IOMMU reset); the panel stays lit\n");
    }
    // the USB controllers stopped and reset while their clocks still run: none
    // keeps walking a schedule in HOM3OS's memory, which becomes the kernel's
    crate::usb::stop_all();
    puts("linux: USB controllers stopped and reset\n");
    // Every device HOM3OS ran with interrupts on goes quiet before the jump,
    // while its clocks are still on (the journal below puts them back): the
    // sound's TX-FIFO-empty interrupt, left on, fired with no Linux handler
    // ("Disabling IRQ #67" twice, then the initramfs shell); the card
    // controller's; on the panel path the display's too (the plain path resets
    // the VOP outright).
    crate::audio::quiesce();
    // the card host's input clock back at the rate the boot loader left it
    // (the firmware's, so not in the journal below, which puts the clock's
    // two phases back): the kernel meets the card's clocking as it did
    // before HOM3OS raised it
    if let Some((want, now)) = crate::sd::clock_as_found() {
        if now == want {
            puts("linux: the card host's input clock back as the boot loader left it (");
            put_u64(now / 1000);
            puts(" kHz from the firmware)\n");
        } else {
            puts("linux: the card host's input clock asked back to the boot loader's ");
            put_u64(want / 1000);
            puts(" kHz; the firmware has it at ");
            put_u64(now / 1000);
            puts(" (HOM3 Linux sets its own)\n");
        }
    }
    crate::sd::quiesce();
    // the eMMC back in its idle state, its card clock off (emmc.rs): beside
    // the card, HOM3's tree keeps its controller off for HOM3 Linux; as the
    // disk, HOM3 Linux brings it up from there itself. The journal below
    // puts its clocks and pins back
    crate::emmc::quiesce();
    if live.is_some() {
        crate::vop2::Vop { base: 0xFDD9_0000, vp: 3 }.irqs_off();
    }
    puts("linux: the sound stopped, the card's and the display's interrupts off\n");
    // and every clock, reset, GRF, pin-mux and GPIO register HOM3OS ever wrote
    // goes back to the value found there at power-on (mmio::journal): the
    // kernel then meets the state a boot loader with no display leaves
    let (_, lost) = crate::mmio::journal::count();
    if live.is_some() {
        // the panel test: the panel path's registers as HOM3OS runs them, the
        // panel showing, in the same ranges and format the HOM3 Linux report
        // prints (hom3-display-regs), to compare line by line
        display_regs();
    }
    let restored = if live.is_some() {
        crate::mmio::journal::restore_keeping_display()
    } else if kept.is_some() {
        // the panel's link held: the clocks, resets and GRF bits of the DSI
        // host and its PHY stay as HOM3OS runs them; every pin goes back but
        // the panel's power and reset lines (never written); the rest goes
        // back whole
        crate::mmio::journal::restore_holding_link(&panel_keep())
    } else {
        crate::mmio::journal::restore()
    };
    puts("linux: ");
    put_dec(restored as u32);
    puts(" clock, reset, GRF, pin and GPIO registers put back as found at power-on");
    if live.is_some() {
        puts("; ");
        put_dec(crate::mmio::journal::kept() as u32);
        puts(" of the panel's kept: it stays powered, lit and driven for Linux");
    }
    if lost > 0 {
        puts(" (");
        put_dec(lost as u32);
        puts(" first writes were not recorded: journal full)");
    }
    puts("\n");
    if kept.is_some() {
        // said from the pins themselves, after everything else went back
        if let Some(pw) = crate::board::PANEL {
            let (en_base, en_pin) = pw.enable;
            let (rst_base, rst_pin) = pw.reset;
            puts("linux: the panel's lines after that: power ");
            puts(if soc::gpio_level(en_base, en_pin) == 1 { "on" } else { "OFF" });
            puts(", reset ");
            puts(if soc::gpio_level(rst_base, rst_pin) == 1 { "released" } else { "ASSERTED" });
            puts(" (on and released: the panel keeps its settings)\n");
        }
        // and the panel's own word for it, over the link it is left with
        // (asked exactly as at the handoff that works; with the host still
        // leaving video mode it has not answered, and Linux's picture came all the same)
        if crate::display::ask_panel("linux: over the link it is left with, the panel answers: ").is_none() {
            puts("linux: (no answer here is how the working handoff looked too: it is not a fault of the panel)\n");
        }
    }
    time::delay_ms(5);
    puts("linux: display handed over; entering the kernel; HOM3OS says goodbye (a power cycle brings it back)\n");
    time::delay_ms(50);
    unsafe { jump(entry, DTB_ADDR, &[(entry, img), (INITRD_ADDR, ird), (DTB_ADDR, dtb_len)]) }
}

/// Enter the kernel as a boot loader does: everything it reads cleaned to
/// memory, interrupts masked, EL2 state as U-Boot leaves it, MMU and caches
/// off, x0 = the device tree, x1..x3 = 0.
unsafe fn jump(entry: usize, dtb: usize, clean: &[(usize, usize)]) -> ! {
    for &(a, l) in clean {
        smp::dcache_clean(a as u64, l as u64);
    }
    core::arch::asm!(
        "msr daifset, #0xf",
        "dsb sy",
        "isb",
        "mov x0, #0x80000000",
        "msr hcr_el2, x0",
        "mov x0, #3",
        "msr cnthctl_el2, x0",
        "msr cntvoff_el2, xzr",
        "mov x0, #0xf",
        "msr S3_4_C12_C9_5, x0",
        "isb",
        "mrs x0, sctlr_el2",
        "bic x0, x0, #1",
        "bic x0, x0, #4",
        "bic x0, x0, #0x1000",
        "msr sctlr_el2, x0",
        "isb",
        "ic ialluis",
        "dsb sy",
        "isb",
        "mov x0, x21",
        "mov x1, xzr",
        "mov x2, xzr",
        "mov x3, xzr",
        "br x22",
        // x21 / x22: free callee-saved registers (x18 and x19 are reserved by the compiler)
        in("x21") dtb as u64,
        in("x22") entry as u64,
        options(noreturn)
    );
}
