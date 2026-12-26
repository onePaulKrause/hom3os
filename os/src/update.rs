//! HOM3OS updated from the USB stick labeled HOM3 by HOM3OS itself (BOOT >
//! HOM3OS and the stick, or `update` at the prompt), and the user's own
//! files backed up to that stick (the same view, or `backup`).
//!
//! The update takes what the stick's tools folder has for this board, by the
//! rules of the update from HOM3 Linux: this board's HOM3OS (board::IMAGE),
//! HOM3's tree for the Forlinx OK3588-C on that board, and the program store
//! (store.bin, only beside HOM3OS from the same filling). A file is taken only
//! when the stick's list (hom3-stick.sha256) names it with its sha256 and
//! the bytes on the stick have that sha256; anything already on the card is
//! left as it is. Nothing is written before every check has passed: the
//! files on the stick, the card's boot partition and its startup menu (it
//! must start the very files updated), room on the card and the stick.
//! Then, in this order:
//!   HOM3OS (and the tree) into free clusters of the boot partition, named
//!     nowhere yet, read back by their chains to the list's sha256;
//!   an empty file NAME.prev-MMDD-HHMM beside each (a name of its own, for
//!     the old contents);
//!   the program store, when it changes: the app ended, the card's store
//!     (the part the new one covers, whole MiB) copied to the stick as
//!     tools/store.prev-MMDD-HHMM.bin and read back; the new one written over
//!     it and read back (if it does not read back, the old one goes back);
//!   each file's entry pointed at its new chain, each .prev name at the old.
//! Anything that fails before the last step gives back what it took: the
//! card is as it was. The menu, HOM3 Linux's command line and HOM3 Linux
//! itself are not touched here: they are HOM3 Linux's to change.
//!
//! The backup: what is unsaved saved first, then the newest snapshot of the
//! user's files (overlay.rs: the slot as it lies on the card, header and
//! records) copied to the stick as hom3-backups/overlay-YYYYMMDD-HHMM.bin,
//! read back, and its sha256 beside it (.sha256, sha256sum's form). Plain,
//! as on the card: not encrypted. Nothing restores from it yet.
//!
//! Both hold saves off for their run (overlay::hold): the staging RAM is
//! their buffers, and no save moves the snapshot being copied. Neither runs
//! while HOM3 Linux runs inside HOM3OS (it may hold the stick; an update ends
//! in a restart anyway).

use crate::fatw::{self, Dir, Fs};
use crate::sd::{self, Card};
use crate::{board, media, overlay, puts, usb};

const LABEL: &[u8] = b"HOM3";
pub const LIST: &[u8] = b"hom3-stick.sha256";
const EMMC_IS_THE_CARD: &str = "HOM3OS runs from the module's eMMC at this start: that is what these lines call the card";
const STORE_FILE: &[u8] = b"store.bin";
const BACKUPS: &[u8] = b"hom3-backups";
/// The FAT windows (sectors) and the data's pieces, out of the staging RAM.
const WIN_WORDS: usize = 32 * 128;
const DATA_WORDS: usize = 8 * 1024 * 1024 / 4;
const APP_END_MS: u64 = 20_000;

pub type R<T> = Result<T, &'static str>;

// ---------------------------------------------------------------- what the view shows
const LINES: usize = 12;
const LINE_MAX: usize = 160;
static mut LOG: [[u8; LINE_MAX]; LINES] = [[0; LINE_MAX]; LINES];
static mut LOG_LEN: [usize; LINES] = [0; LINES];
static mut LOG_N: usize = 0;
/// 0 nothing yet; 1 checked, something to put on the card; 2 checked, all
/// there; 3 updated (a restart wanted); 4 stopped; 5 backed up
static mut STATE: u8 = 0;
static BUSY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub const CHECKED_NEW: u8 = 1;
pub const CHECKED_SAME: u8 = 2;
pub const UPDATED: u8 = 3;
pub const STOPPED: u8 = 4;
pub const BACKED_UP: u8 = 5;

pub fn state() -> u8 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(STATE)) }
}
fn set_state(s: u8) {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(STATE), s) };
}
/// The view's lines: how many.
pub fn lines() -> usize {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(LOG_N)) }
}
/// Line `i` of the last check, update or backup.
pub fn line(i: usize) -> &'static str {
    if i >= lines() {
        return "";
    }
    let b = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(LOG[i]) as *const u8, core::ptr::read_volatile(core::ptr::addr_of!(LOG_LEN[i])).min(LINE_MAX)) };
    core::str::from_utf8(b).unwrap_or("")
}
fn log_clear() {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_N), 0) };
}

/// A line being put together (install.rs says its lines with it too).
#[derive(Clone, Copy)]
pub struct Line {
    b: [u8; LINE_MAX],
    n: usize,
}
impl Line {
    pub fn new() -> Line {
        Line { b: [0; LINE_MAX], n: 0 }
    }
    pub fn s(self, s: &str) -> Line {
        self.b(s.as_bytes())
    }
    /// two digits
    fn dd(self, v: u32) -> Line {
        self.b(&[b'0' + (v / 10 % 10) as u8, b'0' + (v % 10) as u8])
    }
    pub fn b(mut self, s: &[u8]) -> Line {
        for &c in s {
            if self.n < LINE_MAX {
                self.b[self.n] = c;
                self.n += 1;
            }
        }
        self
    }
    pub fn d(self, v: u64) -> Line {
        let mut t = [0u8; 20];
        let mut k = 20;
        let mut v = v;
        loop {
            k -= 1;
            t[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.b(&t[k..])
    }
    /// a size the way people read it: KiB under a MiB, else MiB
    pub fn size(self, bytes: u64) -> Line {
        if bytes < 1024 * 1024 {
            self.d((bytes + 1023) / 1024).s(" KiB")
        } else {
            self.d((bytes + 1024 * 1024 - 1) / (1024 * 1024)).s(" MiB")
        }
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.n]).unwrap_or("")
    }
    pub fn bytes(&self) -> &[u8] {
        &self.b[..self.n]
    }
}

/// A line to the console and to the view (`who`: "update" or "backup").
fn say(who: &str, l: Line) {
    puts(who);
    puts(": ");
    puts(l.as_str());
    puts("\n");
    unsafe {
        let n = core::ptr::read_volatile(core::ptr::addr_of!(LOG_N));
        let i = if n < LINES {
            n
        } else {
            // full: the oldest goes
            core::ptr::copy(core::ptr::addr_of!(LOG[1]) as *const u8, core::ptr::addr_of_mut!(LOG[0]) as *mut u8, (LINES - 1) * LINE_MAX);
            core::ptr::copy(core::ptr::addr_of!(LOG_LEN[1]), core::ptr::addr_of_mut!(LOG_LEN[0]), LINES - 1);
            LINES - 1
        };
        core::ptr::copy_nonoverlapping(l.b.as_ptr(), core::ptr::addr_of_mut!(LOG[i]) as *mut u8, l.n);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_LEN[i]), l.n);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_N), (n + 1).min(LINES));
    }
}

// ---------------------------------------------------------------- the disks
/// One partition of the card: nothing outside it is read or written.
#[derive(Clone, Copy)]
struct Part {
    c: Card,
    first: u64,
    last: u64,
}
impl Part {
    fn holds(&self, lba: u64, n: usize) -> bool {
        n > 0 && n <= 256 && lba >= self.first && lba + n as u64 - 1 <= self.last
    }
    fn bytes(&self) -> u64 {
        (self.last + 1 - self.first) * 512
    }
}
impl fatw::Disk for Part {
    fn read(&mut self, lba: u64, n: usize, buf: &mut [u32]) -> bool {
        self.holds(lba, n) && buf.len() >= n * 128 && sd::read_blocks(&self.c, lba, n, &mut buf[..n * 128]).is_ok()
    }
    fn write(&mut self, lba: u64, n: usize, buf: &mut [u32]) -> bool {
        self.holds(lba, n) && buf.len() >= n * 128 && sd::write_blocks(&self.c, lba, n, &buf[..n * 128]).is_ok()
    }
}

/// The stick labeled HOM3, as a whole device.
#[derive(Clone, Copy)]
pub struct Stick {
    pub dev: usize,
    pub blocks: u64,
}
impl fatw::Disk for Stick {
    fn read(&mut self, lba: u64, n: usize, buf: &mut [u32]) -> bool {
        n > 0 && lba + (n as u64) <= self.blocks && buf.len() >= n * 128 && usb::msc_read(self.dev, lba, n, &mut fatw::bytes_mut(buf)[..n * 512])
    }
    fn write(&mut self, lba: u64, n: usize, buf: &mut [u32]) -> bool {
        n > 0 && lba + (n as u64) <= self.blocks && buf.len() >= n * 128 && usb::msc_write(self.dev, lba, n, &mut fatw::bytes_mut(buf)[..n * 512])
    }
}

/// The staging RAM cut into the run's buffers (saves are held).
struct Bufs {
    cwin: &'static mut [u32],
    cdir: &'static mut [u32],
    swin: &'static mut [u32],
    sdir: &'static mut [u32],
    data: &'static mut [u32],
}
fn bufs() -> Bufs {
    let st = overlay::staging();
    let (cwin, rest) = st.split_at_mut(WIN_WORDS);
    let (cdir, rest) = rest.split_at_mut(128);
    let (swin, rest) = rest.split_at_mut(WIN_WORDS);
    let (sdir, rest) = rest.split_at_mut(128);
    let (data, _) = rest.split_at_mut(DATA_WORDS);
    Bufs { cwin, cdir, swin, sdir, data }
}

/// The stick labeled HOM3: (its device, its volume's first sector, the
/// device's blocks). Exactly one, FAT, 512-byte blocks.
pub fn find_stick() -> R<(usize, u64, u64)> {
    let mut at = None;
    let mut n = 0;
    for i in 0..media::MAX_MEDIA {
        if let Some(v) = media::volume(i) {
            if &v.label[..v.label_len] == LABEL {
                n += 1;
                at = Some(i);
            }
        }
    }
    let i = match (n, at) {
        (1, Some(i)) => i,
        (0, _) => return Err("no USB stick labeled HOM3 is in"),
        _ => return Err("more than one stick is labeled HOM3: leave one in"),
    };
    let (dev, base) = media::fat_place(i).ok_or("the stick labeled HOM3 is exFAT: HOM3OS writes FAT32 and FAT16 sticks")?;
    let (blocks, bs) = usb::msc_geometry(dev).ok_or("the stick labeled HOM3 went away")?;
    if bs != 512 {
        return Err("the stick's blocks are not 512 bytes");
    }
    if base >= blocks {
        return Err("the stick's volume starts past its end");
    }
    Ok((dev, base, blocks))
}

/// The card's boot partition: GPT name "HOM3BOOT", else "boot" (a guess at
/// the first partition, as linux.rs makes for reading, is not made here); on
/// the module's eMMC HOM3's own name alone (vault::boot_part).
fn boot_part(c: &Card) -> R<Part> {
    let named = crate::vault::boot_part(c).map_err(|_| "the card's partition table could not be read")?;
    let (first, last) = named.ok_or("the card has no partition named HOM3BOOT or boot")?;
    if last < first || last >= c.blocks {
        return Err("the card's boot partition is outside the card");
    }
    Ok(Part { c: *c, first, last })
}

/// The card's program store partition: GPT name "hom3store", starting where
/// HOM3OS reads the store (store::base).
fn store_part(c: &Card) -> R<Part> {
    let (first, last) = crate::vault::gpt_part(c, b"hom3store").map_err(|_| "the card's partition table could not be read")?.ok_or("the card has no partition named hom3store")?;
    if first != crate::store::base() || last < first || last >= c.blocks {
        return Err("the card's hom3store partition is not where HOM3OS reads the program store");
    }
    Ok(Part { c: *c, first, last })
}

// ---------------------------------------------------------------- time
/// (YYYY, MM, DD, hh, mm, ss) now: the clock when it is known, else the
/// earliest it can be (this build's date and the time since the start).
fn now() -> (u32, u32, u32, u32, u32, u32) {
    let t = crate::rtc::known_epoch().unwrap_or_else(crate::rtc::floor_epoch);
    let mut f = [0u8; 19];
    crate::rtc::format(t, &mut f);
    let n = |a: usize, b: usize| -> u32 { f[a..b].iter().fold(0u32, |v, &c| v * 10 + (c.wrapping_sub(b'0') as u32 % 10)) };
    (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19))
}
/// "MMDD-HHMM"
fn stamp_short() -> Line {
    let (_, mo, d, h, mi, _) = now();
    Line::new().dd(mo).dd(d).s("-").dd(h).dd(mi)
}
/// "YYYYMMDD-HHMM"
fn stamp_long() -> Line {
    let (y, mo, d, h, mi, _) = now();
    Line::new().d(y as u64).dd(mo).dd(d).s("-").dd(h).dd(mi)
}
pub fn set_stamp<D: fatw::Disk>(fs: &mut Fs<D>) {
    let (y, mo, d, h, mi, s) = now();
    let (dd, tt) = fatw::fat_stamp(y, mo, d, h, mi, s);
    fs.set_stamp(dd, tt);
}

/// A name that is free in `dir`: `stem`, else `stem-2`, `stem-3`... (the
/// clock can be stuck: a stamp may repeat; nothing is written over).
fn fresh<D: fatw::Disk>(fs: &mut Fs<D>, dir: Dir, stem: &[u8], after: &[u8]) -> R<Line> {
    for k in 1..100u64 {
        let mut l = Line::new().b(stem);
        if k > 1 {
            l = l.s("-").d(k);
        }
        l = l.b(after);
        if fs.find(dir, l.bytes())?.is_none() {
            return Ok(l);
        }
    }
    Err("no free name for a kept copy (99 taken)")
}

// ---------------------------------------------------------------- hashes
pub fn hex(h: &[u8; 32], out: &mut [u8; 64]) {
    const D: &[u8; 16] = b"0123456789abcdef";
    for (i, b) in h.iter().enumerate() {
        out[2 * i] = D[(b >> 4) as usize];
        out[2 * i + 1] = D[(b & 15) as usize];
    }
}
pub fn unhex(s: &[u8]) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let v = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut o = [0u8; 32];
    for i in 0..32 {
        o[i] = (v(s[2 * i])? << 4) | v(s[2 * i + 1])?;
    }
    Some(o)
}

/// The stick's list: up to 8 (name, sha256) of "sha256  name" lines.
pub struct List {
    names: [[u8; 64]; 8],
    lens: [usize; 8],
    shas: [[u8; 32]; 8],
    n: usize,
}
impl List {
    pub fn parse(t: &[u8]) -> List {
        let mut l = List { names: [[0; 64]; 8], lens: [0; 8], shas: [[0; 32]; 8], n: 0 };
        for raw in t.split(|&c| c == b'\n') {
            let line = match raw.last() {
                Some(b'\r') => &raw[..raw.len() - 1],
                _ => raw,
            };
            if line.len() < 67 || l.n == 8 {
                continue;
            }
            let sha = match unhex(&line[..64]) {
                Some(s) => s,
                None => continue,
            };
            // "sha  name" (sha256sum's text form) or "sha *name" (its binary one)
            let name = match &line[64..66] {
                b"  " | b" *" => &line[66..],
                _ => continue,
            };
            if name.is_empty() || name.len() > 64 {
                continue;
            }
            l.names[l.n][..name.len()].copy_from_slice(name);
            l.lens[l.n] = name.len();
            l.shas[l.n] = sha;
            l.n += 1;
        }
        l
    }
    pub fn sha_of(&self, name: &[u8]) -> Option<[u8; 32]> {
        (0..self.n).find(|&i| &self.names[i][..self.lens[i]] == name).map(|i| self.shas[i])
    }
}

/// A file of the stick's tools folder, checked: on the list, the same bytes.
#[derive(Clone, Copy)]
struct Taken {
    first: u32,
    size: u32,
    sha: [u8; 32],
}

/// The sha256 of the `size` bytes of the chain from `first`.
pub fn hash_chain<D: fatw::Disk>(fs: &mut Fs<D>, first: u32, size: u64, exact: bool, buf: &mut [u32]) -> R<[u8; 32]> {
    let mut h = crate::sha256::Sha256::new();
    fs.read_chain(first, size, exact, buf, &mut |b| {
        h.update(b);
        Ok(())
    })?;
    Ok(h.finish())
}

/// `name` in the stick's tools folder: None when it is not there; refused
/// when the list does not name it or (`verify`) its bytes are not the list's.
/// The check alone does not read the stick's files whole (the program store
/// is hundreds of MiB): the update reads each one before anything is written.
fn from_stick(st: &mut Fs<Stick>, tools: Dir, name: &[u8], list: &List, buf: &mut [u32], verify: bool) -> R<Option<Taken>> {
    let e = match st.find(tools, name)? {
        Some(e) if !e.dir => e,
        _ => return Ok(None),
    };
    let want = list.sha_of(name).ok_or("a file on the stick is not on the stick's list (left from an earlier filling): nothing was changed")?;
    if !verify {
        return Ok(Some(Taken { first: e.first, size: e.size, sha: want }));
    }
    let got = hash_chain(st, e.first, e.size as u64, false, buf).map_err(|_| "a file on the stick could not be read whole: nothing was changed")?;
    if got != want {
        return Err("a file on the stick is not the one its list names (changed since, or a copy cut short): fill the stick again; nothing was changed");
    }
    Ok(Some(Taken { first: e.first, size: e.size, sha: want }))
}

/// A whole small file of a volume into `out` (its length).
pub fn read_small<D: fatw::Disk>(fs: &mut Fs<D>, first: u32, size: u32, buf: &mut [u32], out: &mut [u8]) -> R<usize> {
    if size as usize > out.len() {
        return Err("a file is larger than it may be");
    }
    let mut at = 0usize;
    fs.read_chain(first, size as u64, false, buf, &mut |b| {
        out[at..at + b.len()].copy_from_slice(b);
        at += b.len();
        Ok(())
    })?;
    Ok(at)
}

fn has_line(t: &[u8], want: &[u8]) -> bool {
    t.split(|&c| c == b'\n').any(|l| {
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        let mut a = 0;
        while a < l.len() && (l[a] == b' ' || l[a] == b'\t') {
            a += 1;
        }
        let mut z = l.len();
        while z > a && (l[z - 1] == b' ' || l[z - 1] == b'\t') {
            z -= 1;
        }
        &l[a..z] == want
    })
}

/// This board's tree on the stick and where it goes on the card: the
/// Forlinx OK3588-C's alone (on the Orange Pi HOM3 Linux's setup keeps it).
fn tree_names() -> Option<(&'static [u8], &'static [u8], &'static [u8])> {
    if board::ID == "ok3588c" {
        Some((&b"rk3588-hom3-ok3588c.dtb"[..], board::LINUX_TREE.0.as_bytes(), board::LINUX_TREE.1.as_bytes()))
    } else {
        None
    }
}
/// The startup menu that must start this board's HOM3OS: the file, and the
/// lines it must hold.
fn menu() -> (&'static [u8], &'static [u8], Option<&'static [u8]>) {
    if board::ID == "ok3588c" {
        (&b"ok3588c.conf"[..], &b"kernel /hom3os-ok3588c.bin"[..], Some(&b"fdt /ok3588c/hom3.dtb"[..]))
    } else {
        (&b"extlinux.conf"[..], &b"kernel /hom3os.bin"[..], None)
    }
}

/// The app ended (and the boot's read-ahead), before the program store is
/// written: the running app reads its files from the store as it goes.
pub fn end_app() -> R<()> {
    crate::app_unwanted();
    crate::warm::stop();
    let t0 = crate::time::uptime_ms_raw();
    loop {
        if crate::proc::running() && !crate::proc::exiting() {
            crate::proc::request_exit(137);
        }
        if !crate::proc::busy() || crate::time::uptime_ms_raw().saturating_sub(t0) >= APP_END_MS {
            break;
        }
        crate::time::delay_ms(20);
    }
    if crate::proc::busy() {
        return Err("the app had not ended after 20 s: the program store was not changed");
    }
    let tw = crate::time::uptime_ms_raw();
    while crate::warm::alive() && crate::time::uptime_ms_raw().saturating_sub(tw) < 5000 {
        crate::sched::sleep_ms(5);
    }
    crate::sched::wait_user_threads_off(1000);
    Ok(())
}

/// `n` bytes of a partition from byte `off` (whole sectors) into `w`.
fn part_read(p: &Part, off: u64, w: &mut [u32], n: usize) -> R<()> {
    let secs = (n + 511) / 512;
    let mut k = 0usize;
    while k < secs {
        let m = (secs - k).min(256);
        let lba = p.first + off / 512 + k as u64;
        if !p.holds(lba, m) || sd::read_blocks(&p.c, lba, m, &mut w[k * 128..(k + m) * 128]).is_err() {
            return Err("the card could not be read");
        }
        k += m;
    }
    Ok(())
}
fn part_write(p: &Part, off: u64, w: &mut [u32], n: usize) -> R<()> {
    let secs = (n + 511) / 512;
    let mut k = 0usize;
    while k < secs {
        let m = (secs - k).min(256);
        let lba = p.first + off / 512 + k as u64;
        if !p.holds(lba, m) || sd::write_blocks(&p.c, lba, m, &w[k * 128..(k + m) * 128]).is_err() {
            return Err("the card could not be written");
        }
        k += m;
    }
    Ok(())
}
/// The sha256 of a partition's first `n` bytes.
fn hash_part(p: &Part, n: u64, buf: &mut [u32]) -> R<[u8; 32]> {
    let mut h = crate::sha256::Sha256::new();
    let mut off = 0u64;
    while off < n {
        let k = ((n - off) as usize).min(buf.len() * 4);
        part_read(p, off, buf, k)?;
        h.update(&fatw::bytes(buf)[..k]);
        off += k as u64;
    }
    Ok(h.finish())
}

/// The file from `r` of `st` onto the partition from its start, `size`
/// bytes: the sha256 of what was written.
fn stick_to_part(st: &mut Fs<Stick>, first: u32, size: u64, p: &Part, buf: &mut [u32]) -> R<[u8; 32]> {
    let mut r = st.reader(first, size);
    let mut h = crate::sha256::Sha256::new();
    let mut off = 0u64;
    while off < size {
        let n = st.read_next(&mut r, buf)?;
        if n == 0 {
            return Err("a file on the stick ended early");
        }
        h.update(&fatw::bytes(buf)[..n]);
        // the last sector's bytes past the file: zeros, not the stick's slack
        let end = (n + 511) / 512 * 512;
        for x in fatw::bytes_mut(buf)[n..end].iter_mut() {
            *x = 0;
        }
        part_write(p, off, buf, n)?;
        off += n as u64;
    }
    Ok(h.finish())
}

/// A piece of a stick file into a writer's buffer: `want` bytes in order.
fn fill_from(st: &mut Fs<Stick>, r: &mut fatw::Reader, w: &mut [u32], want: usize, h: &mut crate::sha256::Sha256) -> R<()> {
    let mut got = 0usize;
    while got < want {
        let n = st.read_next(r, &mut w[got / 4..])?;
        if n == 0 {
            return Err("a file on the stick ended early");
        }
        h.update(&fatw::bytes(&w[got / 4..])[..n]);
        got += n;
    }
    Ok(())
}

// ---------------------------------------------------------------- the update
/// One file of the boot partition being replaced.
struct Swap {
    /// the card's entry (its folder, the entry, its old chain and size)
    dir: Dir,
    old: fatw::Ent,
    /// the new chain (0 until written) and its size
    first: u32,
    size: u32,
    /// the .prev entry made for the old contents
    prev: Option<fatw::Ent>,
    prev_name: Line,
}

/// What a failed update gives back: the kept copies' empty names, the new
/// chains (the card as it was).
fn undo(cd: &mut Fs<'_, Part>, swaps: &mut [Option<Swap>; 2]) {
    for w in swaps.iter_mut().flatten() {
        if let Some(p) = w.prev.take() {
            let _ = cd.remove(&p);
        }
        if w.first != 0 {
            let _ = cd.free_chain(w.first);
            w.first = 0;
        }
    }
    let _ = cd.finish();
}

/// The update (`check`: what it would do, nothing written). True when a
/// restart is wanted for what it did. On a start from the module's eMMC the
/// same code runs on HOM3's partitions there (vault.rs, store.rs).
pub fn update(card: Option<&Card>, check: bool, show: &mut dyn FnMut(&str)) -> bool {
    log_clear();
    if BUSY.swap(true, core::sync::atomic::Ordering::AcqRel) {
        say("update", Line::new().s("an update or a backup is already running"));
        return false;
    }
    let r = (|| -> R<bool> {
        let c = *card.ok_or("no card was read at this start")?;
        if c.emmc {
            say("update", Line::new().s(EMMC_IS_THE_CARD));
        }
        if crate::hv::running() {
            return Err("HOM3 Linux runs inside HOM3OS: stop it first (BOOT > Stop HOM3 Linux inside HOM3OS); the stick may be its");
        }
        let (dev, base, blocks) = find_stick()?;
        overlay::hold(30_000)?;
        let r = update_held(&c, dev, base, blocks, check, &mut *show);
        overlay::release();
        media::written(dev);
        r
    })();
    BUSY.store(false, core::sync::atomic::Ordering::Release);
    match r {
        Ok(restart) => restart,
        Err(e) => {
            say("update", Line::new().s("STOP: ").s(e));
            set_state(STOPPED);
            false
        }
    }
}

fn update_held(c: &Card, dev: usize, base: u64, blocks: u64, check: bool, show: &mut dyn FnMut(&str)) -> R<bool> {
    let b = bufs();
    let data = b.data;
    show("reading the stick labeled HOM3");
    let mut st = Fs::open(Stick { dev, blocks }, base, blocks - base, b.swin, b.sdir).map_err(|_| "the stick labeled HOM3 is not a FAT32 or FAT16 volume HOM3OS writes")?;
    set_stamp(&mut st);
    let sroot = st.root();
    let tools = match st.find(sroot, b"tools")? {
        Some(e) if e.dir => Dir::Chain(e.first),
        _ => return Err("the stick has no tools folder: nothing on it to update from"),
    };
    let le = match st.find(tools, LIST)? {
        Some(e) if !e.dir => e,
        _ => return Err("the stick has no list of its files (tools/hom3-stick.sha256): fill the stick again"),
    };
    let mut lt = [0u8; 4096];
    let ln = read_small(&mut st, le.first, le.size, data, &mut lt).map_err(|_| "the stick's list of its files could not be read")?;
    let list = List::parse(&lt[..ln]);
    say("update", Line::new().s("the stick labeled HOM3: its list names ").d(list.n as u64).s(" files, each by its sha256").s(if check { " (each read whole when the update runs)" } else { "; each read whole, the list's bytes" }));

    show(if check { "finding the stick's files" } else { "reading the stick's files whole, each by its sha256" });
    let kname = board::IMAGE.as_bytes();
    let tnames = tree_names();
    let k = from_stick(&mut st, tools, kname, &list, data, !check)?;
    let t = match tnames {
        Some((sn, _, _)) => from_stick(&mut st, tools, sn, &list, data, !check)?,
        None => None,
    };
    let s = from_stick(&mut st, tools, STORE_FILE, &list, data, !check)?;
    let k = match (k, s) {
        (Some(k), _) => k,
        (None, Some(_)) => return Err("the stick carries the program store but not this board's HOM3OS from the same filling: nothing was changed"),
        (None, None) => return Err("the stick holds neither this board's HOM3OS nor store.bin: nothing was changed"),
    };
    // HOM3OS is an arm64 kernel image; the tree is HOM3's for this board
    {
        let mut head = [0u8; 512];
        read_small(&mut st, k.first, 512.min(k.size), data, &mut head)?;
        if k.size < 64 || &head[56..60] != b"ARM\x64" {
            return Err("this board's HOM3OS on the stick is not an arm64 kernel image: nothing was changed");
        }
    }
    if let Some(t) = t {
        if t.size as usize > 4 * 1024 * 1024 {
            return Err("HOM3's tree on the stick is larger than a tree can be: nothing was changed");
        }
        let (tb, rest) = data.split_at_mut((t.size as usize + 3) / 4 + 128);
        for w in tb.iter_mut() {
            *w = 0;
        }
        let mut at = 0usize;
        st.read_chain(t.first, t.size as u64, false, &mut rest[..256 * 128], &mut |bb| {
            fatw::bytes_mut(tb)[at..at + bb.len()].copy_from_slice(bb);
            at += bb.len();
            Ok(())
        })?;
        let fdt = unsafe { crate::fdt::Fdt::from_ptr(tb.as_ptr() as *const u8) }.ok_or("HOM3's tree on the stick is not a device tree: nothing was changed")?;
        let mut model = [0u8; 32];
        let mn = fdt.root_text("model", &mut model);
        if fdt.total_size() > t.size as usize || &model[..mn] != b"HOM3" || !fdt.root_compatible("forlinx,ok3588-c") {
            return Err("the tree on the stick is not HOM3's for the Forlinx OK3588-C: nothing was changed");
        }
    }

    show("checking the card");
    let bp = boot_part(c)?;
    let mut cd = Fs::open(bp, bp.first, bp.last + 1 - bp.first, b.cwin, b.cdir).map_err(|_| "the card's boot partition is not a FAT16 or FAT32 volume HOM3OS writes")?;
    set_stamp(&mut cd);
    let croot = cd.root();
    let ck = match cd.find(croot, kname)? {
        Some(e) if !e.dir => e,
        _ => return Err("the card's boot partition has no HOM3OS of this board's: not this board's HOM3 card; nothing was changed"),
    };
    // the menu must start these very files
    {
        let (mf, kl, fl) = menu();
        let ext = match cd.find(croot, b"extlinux")? {
            Some(e) if e.dir => Dir::Chain(e.first),
            _ => return Err("the card's boot partition has no startup menu (extlinux): nothing was changed"),
        };
        let me = match cd.find(ext, mf)? {
            Some(e) if !e.dir => e,
            _ => return Err("the card's startup menu for this board is missing: nothing was changed"),
        };
        let mut mt = [0u8; 16384];
        let mn = read_small(&mut cd, me.first, me.size, data, &mut mt).map_err(|_| "the card's startup menu could not be read: nothing was changed")?;
        if !has_line(&mt[..mn], kl) || fl.map_or(false, |f| !has_line(&mt[..mn], f)) {
            return Err("the card's startup menu does not start the files this update replaces: nothing was changed");
        }
    }
    let tdir_ent = match tnames {
        Some((_, folder, name)) if t.is_some() => {
            let d = match cd.find(croot, folder)? {
                Some(e) if e.dir => Dir::Chain(e.first),
                _ => return Err("the card has no folder for this board's tree: nothing was changed"),
            };
            match cd.find(d, name)? {
                Some(e) if !e.dir => Some((d, e)),
                _ => return Err("the card has no tree for this board where its menu names it: nothing was changed"),
            }
        }
        _ => None,
    };

    // what differs from the card
    let k_new = hash_chain(&mut cd, ck.first, ck.size as u64, false, data).map_err(|_| "this board's HOM3OS on the card could not be read whole")? != k.sha || ck.size != k.size;
    let t_new = match (t, tdir_ent) {
        (Some(t), Some((_, e))) => hash_chain(&mut cd, e.first, e.size as u64, false, data).map_err(|_| "the tree on the card could not be read whole")? != t.sha || e.size != t.size,
        _ => false,
    };
    let sp = if s.is_some() { Some(store_part(c)?) } else { None };
    let s_new = match (s, sp) {
        (Some(s), Some(p)) => {
            if s.size as u64 > p.bytes() {
                return Err("store.bin is larger than the card's hom3store partition: nothing was changed");
            }
            show("checking the card's program store");
            hash_part(&p, s.size as u64, data)? != s.sha
        }
        _ => false,
    };
    let stamp = stamp_short();
    let ksay = |new: bool, what: &str, size: u32| -> Line {
        if new {
            Line::new().s(what).s(": the stick's is new (").size(size as u64).s(")")
        } else {
            Line::new().s(what).s(": the card has it already")
        }
    };
    say("update", ksay(k_new, board::IMAGE, k.size));
    if let Some(t) = t {
        say("update", ksay(t_new, "HOM3's tree for this board", t.size));
    }
    if let Some(s) = s {
        say("update", ksay(s_new, "the program store (store.bin)", s.size));
    }
    if !k_new && !t_new && !s_new {
        say("update", Line::new().s("nothing to do: the card has everything the stick carries for it"));
        set_state(CHECKED_SAME);
        return Ok(false);
    }

    // room, and the names the old ones keep
    let k_cl = if k_new { cd.clusters_for(k.size as u64) } else { 0 };
    let t_cl = match t {
        Some(t) if t_new => cd.clusters_for(t.size as u64),
        _ => 0,
    };
    if !cd.has_room(k_cl + t_cl + 2)? {
        return Err("no room on the card's boot partition for the new files beside the old ones: nothing was changed");
    }
    let old_size = match (s, sp) {
        (Some(s), Some(p)) if s_new => ((s.size as u64 + 1024 * 1024 - 1) / (1024 * 1024) * 1024 * 1024).min(p.bytes()),
        _ => 0,
    };
    let mut store_prev = Line::new();
    if s_new {
        if !st.has_room(st.clusters_for(old_size) + 2)? {
            return Err("no room on the stick for the card's old program store: nothing was changed");
        }
        if usb::msc_write_protected(dev) == Some(true) {
            return Err("the stick is write-protected: nothing was changed");
        }
        store_prev = fresh(&mut st, tools, Line::new().s("store.prev-").b(stamp.bytes()).s(".bin").bytes(), b"")?;
    }
    let mut swaps: [Option<Swap>; 2] = [None, None];
    if k_new {
        let pn = fresh(&mut cd, croot, Line::new().b(kname).s(".prev-").b(stamp.bytes()).bytes(), b"")?;
        swaps[0] = Some(Swap { dir: croot, old: ck, first: 0, size: k.size, prev: None, prev_name: pn });
    }
    if let (Some(t), Some((d, e)), true) = (t, tdir_ent, t_new) {
        let name = tnames.map(|x| x.2).unwrap_or(&b"hom3.dtb"[..]);
        let pn = fresh(&mut cd, d, Line::new().b(name).s(".prev-").b(stamp.bytes()).bytes(), b"")?;
        swaps[1] = Some(Swap { dir: d, old: e, first: 0, size: t.size, prev: None, prev_name: pn });
    }
    if check {
        for w in swaps.iter().flatten() {
            say("update", Line::new().s("the card's old one would be kept as ").b(w.prev_name.bytes()));
        }
        if s_new {
            say("update", Line::new().s("the card's old program store would go to the stick first, as tools/").b(store_prev.bytes()));
        }
        say("update", Line::new().s("there is room for it all; tap Update HOM3OS (or type update) to put it on the card"));
        set_state(CHECKED_NEW);
        return Ok(false);
    }

    // ---- from here on, writes: the new files first, named nowhere
    let r = (|| -> R<()> {
        for (i, w) in swaps.iter_mut().enumerate() {
            let w = match w {
                Some(w) => w,
                None => continue,
            };
            let src = if i == 0 { k } else { t.unwrap_or(k) };
            show(if i == 0 { "writing HOM3OS onto the card" } else { "writing HOM3's tree onto the card" });
            let mut r = st.reader(src.first, src.size as u64);
            let mut h = crate::sha256::Sha256::new();
            let first = cd.write_new(src.size as u64, data, &mut |_, buf, n| fill_from(&mut st, &mut r, buf, n, &mut h))?;
            w.first = first;
            if h.finish() != src.sha {
                return Err("a file on the stick read differently the second time: nothing was changed");
            }
            if hash_chain(&mut cd, first, src.size as u64, true, data)? != src.sha {
                return Err("a new file on the card did not read back as written: nothing was changed");
            }
            // an empty file of the kept copy's name, for the old contents
            w.prev = Some(cd.add(w.dir, w.prev_name.bytes(), 0, 0, fatw::ATTR_FILE)?);
        }
        Ok(())
    })();
    if let Err(e) = r {
        undo(&mut cd, &mut swaps);
        return Err(e);
    }

    // ---- the program store
    if let (Some(s), Some(p), true) = (s, sp, s_new) {
        let r = (|| -> R<()> {
            show("ending the app (the program store is next)");
            end_app()?;
            show("keeping the card's program store on the stick");
            let mut h = crate::sha256::Sha256::new();
            let first = st.write_new(old_size, data, &mut |off, buf, n| {
                part_read(&p, off, buf, n)?;
                h.update(&fatw::bytes(buf)[..n]);
                Ok(())
            })?;
            let old_sha = h.finish();
            let kept = match st.add(tools, store_prev.bytes(), first, old_size as u32, fatw::ATTR_FILE) {
                Ok(e) => e,
                Err(e) => {
                    let _ = st.free_chain(first);
                    return Err(e);
                }
            };
            if hash_chain(&mut st, first, old_size, true, data)? != old_sha {
                let _ = st.remove(&kept);
                let _ = st.free_chain(first);
                return Err("the card's old program store did not read back from the stick: nothing was changed");
            }
            st.finish()?;
            usb::msc_sync(dev);
            say("update", Line::new().s("the card's old program store is on the stick, read back: tools/").b(store_prev.bytes()));
            show("writing the program store onto the card");
            let wrote = stick_to_part(&mut st, s.first, s.size as u64, &p, data);
            let back = hash_part(&p, s.size as u64, data);
            // what the card cache held of the store is not what is there now
            crate::bcache::invalidate_all();
            if matches!((wrote, back), (Ok(w), Ok(b)) if w == s.sha && b == s.sha) {
                // the image's mount describes the old store: nothing reads it again
                crate::h3fs::retire();
                return Ok(());
            }
            // it did not read back: the old one goes back
            show("putting the card's old program store back");
            let rw = stick_to_part(&mut st, first, old_size, &p, data);
            let rb = hash_part(&p, old_size, data);
            crate::bcache::invalidate_all();
            if matches!((rw, rb), (Ok(w), Ok(b)) if w == old_sha && b == old_sha) {
                return Err("the new program store did not read back as written: the card's old one is back (read back), nothing else changed; the app was ended: restart HOM3OS");
            }
            crate::h3fs::retire();
            Err("the program store on the card is neither the old one nor the new: do not restart; type update again (the old one is on the stick)")
        })();
        if let Err(e) = r {
            undo(&mut cd, &mut swaps);
            return Err(e);
        }
        say("update", Line::new().s("the program store is on the card, read back (").size(s.size as u64).s(")"));
    }

    // ---- each file pointed at its new chain, each kept name at the old
    show("switching to the new files");
    for (i, w) in swaps.iter().enumerate() {
        let w = match w {
            Some(w) => w,
            None => continue,
        };
        let p = match w.prev {
            Some(p) => p,
            None => continue,
        };
        cd.point(w.old.at, w.first, w.size).map_err(|_| "a file's entry on the card could not be written: the card holds the old HOM3OS; type update again")?;
        cd.point(p.at, w.old.first, w.old.size).map_err(|_| "the kept copy's entry could not be written: the new HOM3OS is in place, its old one is not kept")?;
        let what = if i == 0 { board::IMAGE } else { "HOM3's tree for this board" };
        say("update", Line::new().s(what).s(": on the card, read back; the old one is kept as ").b(w.prev_name.bytes()));
    }
    cd.finish()?;
    say("update", Line::new().s("done: restart HOM3OS for the new one (Restart HOM3OS)"));
    set_state(UPDATED);
    Ok(true)
}

// ---------------------------------------------------------------- the backup
/// The user's files to the stick (see the top). True when backed up.
pub fn backup(card: Option<&Card>, vault_lba: u64, show: &mut dyn FnMut(&str)) -> bool {
    log_clear();
    if BUSY.swap(true, core::sync::atomic::Ordering::AcqRel) {
        say("backup", Line::new().s("an update or a backup is already running"));
        return false;
    }
    let r = (|| -> R<()> {
        let c = *card.ok_or("no card was read at this start")?;
        if c.emmc {
            say("backup", Line::new().s(EMMC_IS_THE_CARD));
        }
        if vault_lba == 0 {
            return Err("this card has no place for your files (nothing is saved on it)");
        }
        if overlay::dropped() {
            return Err("saving your files was dropped at this start (fs drop): nothing to back up");
        }
        if crate::hv::running() {
            return Err("HOM3 Linux runs inside HOM3OS: stop it first (BOOT > Stop HOM3 Linux inside HOM3OS); the stick may be its");
        }
        let (dev, base, blocks) = find_stick()?;
        if usb::msc_write_protected(dev) == Some(true) {
            return Err("the stick is write-protected");
        }
        overlay::hold(30_000)?;
        let r = backup_held(&c, vault_lba, dev, base, blocks, &mut *show);
        overlay::release();
        media::written(dev);
        r
    })();
    BUSY.store(false, core::sync::atomic::Ordering::Release);
    match r {
        Ok(()) => {
            set_state(BACKED_UP);
            true
        }
        Err(e) => {
            say("backup", Line::new().s("STOP: ").s(e));
            set_state(STOPPED);
            false
        }
    }
}

fn backup_held(c: &Card, vault_lba: u64, dev: usize, base: u64, blocks: u64, show: &mut dyn FnMut(&str)) -> R<()> {
    // the save first: it stages into the same RAM the buffers below are cut from
    show("saving your files first");
    overlay::save_held(c, vault_lba, false)?;
    let span = match overlay::newest_span(c, vault_lba) {
        Some(s) => s,
        None => {
            overlay::save_held(c, vault_lba, true)?;
            overlay::newest_span(c, vault_lba).ok_or("nothing of yours is saved on the card yet")?
        }
    };
    let (slba, secs, nodes, bytes) = span;
    let size = secs * 512;
    let b = bufs();
    let data = b.data;
    show("writing the backup to the stick");
    let mut st = Fs::open(Stick { dev, blocks }, base, blocks - base, b.swin, b.sdir).map_err(|_| "the stick labeled HOM3 is not a FAT32 or FAT16 volume HOM3OS writes")?;
    set_stamp(&mut st);
    let root = st.root();
    let dir = match st.find(root, BACKUPS)? {
        Some(e) if e.dir => Dir::Chain(e.first),
        Some(_) => return Err("the stick has a file named hom3-backups where the backups' folder goes"),
        None => Dir::Chain(st.mkdir(root, BACKUPS)?),
    };
    let stamp = stamp_long();
    // a stem whose .bin and .sha256 are both free
    let mut stem = Line::new();
    for k in 1..100u64 {
        let mut s = Line::new().s("overlay-").b(stamp.bytes());
        if k > 1 {
            s = s.s("-").d(k);
        }
        let bin = Line::new().b(s.bytes()).s(".bin");
        let sum = Line::new().b(s.bytes()).s(".sha256");
        if st.find(dir, bin.bytes())?.is_none() && st.find(dir, sum.bytes())?.is_none() {
            stem = s;
            break;
        }
    }
    if stem.n == 0 {
        return Err("no free name for the backup (99 taken)");
    }
    if !st.has_room(st.clusters_for(size) + 3)? {
        return Err("no room on the stick for the backup");
    }
    let src = Part { c: *c, first: slba, last: slba + secs - 1 };
    let mut h = crate::sha256::Sha256::new();
    let first = st.write_new(size, data, &mut |off, buf, n| {
        part_read(&src, off, buf, n)?;
        h.update(&fatw::bytes(buf)[..n]);
        Ok(())
    })?;
    let sha = h.finish();
    let bin = Line::new().b(stem.bytes()).s(".bin");
    let e = match st.add(dir, bin.bytes(), first, size as u32, fatw::ATTR_FILE) {
        Ok(e) => e,
        Err(e) => {
            let _ = st.free_chain(first);
            return Err(e);
        }
    };
    if hash_chain(&mut st, first, size, true, data)? != sha {
        let _ = st.remove(&e);
        let _ = st.free_chain(first);
        return Err("the backup did not read back from the stick as written (it is not kept)");
    }
    // its sha256 beside it, as sha256sum writes it
    let mut hx = [0u8; 64];
    hex(&sha, &mut hx);
    let text = Line::new().b(&hx).s("  ").b(bin.bytes()).s("\n");
    let tl = text.n;
    let sfirst = st.write_new(tl as u64, data, &mut |_, buf, _| {
        fatw::bytes_mut(buf)[..tl].copy_from_slice(&text.b[..tl]);
        Ok(())
    })?;
    let sum = Line::new().b(stem.bytes()).s(".sha256");
    if let Err(e) = st.add(dir, sum.bytes(), sfirst, tl as u32, fatw::ATTR_FILE) {
        let _ = st.free_chain(sfirst);
        return Err(e);
    }
    st.finish()?;
    usb::msc_sync(dev);
    say("backup", Line::new().s("your files on HOM3 (").d(nodes as u64).s(" entries, ").size(bytes as u64).s(") are on the stick, read back:"));
    say("backup", Line::new().s("hom3-backups/").b(bin.bytes()).s(", its sha256 beside it"));
    say("backup", Line::new().s("plain, as on the card (not encrypted); nothing restores from it yet"));
    Ok(())
}
