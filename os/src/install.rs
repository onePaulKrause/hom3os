//! HOM3 on the module's eMMC, put there by HOM3OS itself while it runs from
//! the card, or from the stick alone, so that the module starts it alone.
//! Typed at the prompt, never done by itself:
//!
//!   emmc check     what is on the module, what an install would do; writes nothing
//!   emmc copy      everything on the module that is not empty, to the stick
//!                  labeled HOM3, read back; writes to the stick alone
//!   emmc install   HOM3 from this card onto the module, or HOM3 new from the
//!                  stick where there is no card. Refused until the
//!                  stick holds a whole copy of this very module, and refused
//!                  when HOM3 starts from the module already (it has files of
//!                  its own there by then): `emmc install over` is the one
//!                  that puts HOM3 over it
//!   emmc loader    HOM3's boot loader from the stick into both its places on
//!                  a module that has HOM3 already (one installed by an
//!                  earlier HOM3OS has it in the first alone); typed with HOM3OS
//!                  running from the card or from the module itself
//!   emmc restore   the module as that copy has it
//!
//! The copy: a folder hom3-module-<id> on the stick (the id is a hash of the
//! device's identification, whose serial number is never said). The device in
//! pieces of 1 MiB; the pieces that are not all zeros, one after the other,
//! in module-000.bin, module-001.bin, ... of at most 1 GiB; map.txt, which
//! pieces they are; sha256.txt, the sha256 of each file, in sha256sum's form,
//! written last: a folder without it is an unfinished copy and never used.
//!
//! The install keeps what the module's maker put there, but for the end of
//! its last partition and its loader:
//!   HOM3's four partitions (HOM3BOOT, hom3store, hom3os, hom3linux) go to
//!     the end of the device, where the last partition gives way. On the
//!     module as Forlinx delivers it that is "rootfs", its Linux, which takes
//!     56 of the 58 GiB: it is cut short there and does not run from the
//!     module after this; all of it is in the copy. Rockchip's own default has "userdata" last. Each of the four is
//!     the card's, copied piece by piece, a piece that is there already left
//!     alone, every piece read back at once and the whole of it once more at
//!     the end;
//!   the startup menu among them is made the eMMC's (each entry told its disk
//!     is the eMMC; the entry that starts HOM3 Linux without HOM3OS left out);
//!   the partition table, its second copy first;
//!   last, HOM3's own U-Boot in both places a loader has there: the second
//!     (sector 0x5000) first, then the first (0x4000), each with its first
//!     sector at the very end. The module's first stage starts the first that
//!     checks out; it is never written itself (emmc.rs refuses it).
//! The power can go at any moment: until the last step the module starts its
//! maker's loader (the first copy is whole until HOM3's stands in the second
//! place), and `emmc install` typed again goes on with what is there.
//! With a card in the slot the first stage starts the card, whatever the
//! eMMC holds: the way back from everything here.
//!
//! No card, no slot for one: HOM3OS was started by the loader of the module's
//! maker then, which read it from the stick (its prompt on the serial line:
//! `usb start`, `fatload`, `booti`). This start has no disk, and HOM3 is put
//! together from what the PC put on the stick, each file by its sha256 in the
//! stick's list:
//!   HOM3BOOT    tools/hom3-boot-ok3588c.img: the partition's front, made on
//!               the PC with HOM3OS, HOM3's tree and the startup menu in it
//!   hom3store   tools/store.bin: Python, the app, the engine
//!   hom3os      zeros: no PIN and no files yet
//!   hom3linux   its room, 16 GiB as on a card, and nothing in it
//! The way back from there: until the last step the module starts its maker's
//! loader, and the same steps start HOM3OS from the stick again. After it,
//! `emmc restore` wants HOM3OS started from somewhere else, a card on a board
//! that has the slot; without one it is the chip's own USB loader, and the
//! image a PC makes of the copy.

use crate::emmc::{self, Facts};
use crate::fatw::{self, Dir, Fs};
use crate::sd::{self, Card};
use crate::sha256::{self, Sha256};
use crate::update::{self, Line, List, Stick, R};
use crate::{board, hv, media, overlay, puts, store, time, usb, vault};

pub const CHECK: u8 = 0;
pub const COPY: u8 = 1;
pub const INSTALL: u8 = 2;
pub const RESTORE: u8 = 3;
/// `emmc install over`: also where HOM3 starts from the module already.
pub const OVER: u8 = 4;
/// `emmc loader`: HOM3's boot loader alone, in both its places.
pub const LOADER: u8 = 5;

/// A piece of the device: 1 MiB, in sectors and in words.
const PIECE: u64 = 2048;
const PIECE_WORDS: usize = PIECE as usize * 128;
/// Pieces one file of the copy holds at the most.
const PER_FILE: u64 = 1024;
/// The buffers for data: 8 MiB each.
const DATA_WORDS: usize = 8 * PIECE_WORDS;
/// One bit a piece: devices up to 512 GiB.
const MARK_WORDS: usize = 16 * 1024;
const SUMS_WORDS: usize = 16 * 1024;
const TEXT_WORDS: usize = 256 * 1024;
const WIN_WORDS: usize = 32 * 128;
/// The partition table's sectors that are written: header and entries.
const TABLE_SECS: u64 = 33;
/// Partitions begin on 4 MiB of the device.
const ALIGN: u64 = 8192;
/// The last partition keeps at least this (1 GiB).
const LEFT_MIN: u64 = 2 * 1024 * 1024;
/// The loader's room: up to where its second copy begins (0x5000).
const LOADER_ROOM: u64 = 0x1000;
/// The two places the module's first stage looks for a loader, the one
/// written first in front.
const PLACES: [u64; 2] = [emmc::LOADER_LBA + LOADER_ROOM, emmc::LOADER_LBA];
const LOADER_FILE: &[u8] = b"u-boot-emmc.itb";
/// HOM3 new from the stick (a start with no disk): the front of its boot
/// partition as the PC made it, and the program store.
const BOOT_FILE: &[u8] = b"hom3-boot-ok3588c.img";
const STORE_FILE: &[u8] = b"store.bin";
/// Its four partitions then, in sectors, as HOM3's cards have them: 256 MiB,
/// 1008 MiB, 515 MiB, 16 GiB. The third is what HOM3OS keeps there
/// (overlay.rs), in whole MiB.
const NEW: [u64; 4] = [524_288, 2_064_384, (overlay::OFFSET_SECTORS + 2 * overlay::SLOT_SECTORS).div_ceil(PIECE) * PIECE, 33_554_432];
/// Their kinds in the partition table, as on a card: Microsoft's basic data
/// with a startup menu in it (attribute 2), Linux's reserved twice, Linux's
/// file system.
const KINDS: [([u8; 16], u64); 4] = [
    ([0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7], 1 << 2),
    (RESERVED, 0),
    (RESERVED, 0),
    ([0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4], 0),
];
const RESERVED: [u8; 16] = [0x39, 0x33, 0xA6, 0x8D, 0x07, 0x00, 0xC0, 0x60, 0xC4, 0x36, 0x08, 0x3A, 0xC8, 0x23, 0x09, 0x08];
/// The last partition, whose end HOM3 takes, by the names it is known under:
/// Forlinx's module (its Linux), Rockchip's own default.
const LINUX: &[u8] = b"rootfs";
const LAST_PARTS: [&[u8]; 2] = [LINUX, b"userdata"];
const MAP: &[u8] = b"map.txt";
const SUMS: &[u8] = b"sha256.txt";
const HOT: &str = "the board got too hot: stopped where it was";
/// The console hears of a long read of the module every so many pieces (8 GiB).
const TELL: u64 = 8 * 1024;

/// What a run works with: who speaks, and the screen's step line (its answer
/// false: the board is too hot to go on).
struct Run<'a> {
    who: &'static str,
    show: &'a mut dyn FnMut(&str) -> bool,
    /// HOM3's app was ended for this run
    ended: bool,
}
impl Run<'_> {
    fn say(&self, l: Line) {
        puts(self.who);
        puts(": ");
        puts(l.as_str());
        puts("\n");
    }
    fn step(&mut self, l: Line) -> R<()> {
        if (self.show)(l.as_str()) {
            Ok(())
        } else {
            Err(HOT)
        }
    }
}

/// The staging RAM cut into this run's buffers (saves are held off).
struct Bufs {
    swin: &'static mut [u32],
    sdir: &'static mut [u32],
    ewin: &'static mut [u32],
    edir: &'static mut [u32],
    /// the partition table: its header sector, then its 32 sectors of entries
    tab: &'static mut [u32],
    /// the same for the card's
    ctab: &'static mut [u32],
    data: &'static mut [u32],
    back: &'static mut [u32],
    marks: &'static mut [u32],
    sums: &'static mut [u32],
    text: &'static mut [u32],
}
fn bufs() -> Bufs {
    let r = overlay::staging();
    let (swin, r) = r.split_at_mut(WIN_WORDS);
    let (sdir, r) = r.split_at_mut(128);
    let (ewin, r) = r.split_at_mut(WIN_WORDS);
    let (edir, r) = r.split_at_mut(128);
    let (tab, r) = r.split_at_mut(TABLE_SECS as usize * 128);
    let (ctab, r) = r.split_at_mut(TABLE_SECS as usize * 128);
    let (data, r) = r.split_at_mut(DATA_WORDS);
    let (back, r) = r.split_at_mut(DATA_WORDS);
    let (marks, r) = r.split_at_mut(MARK_WORDS);
    let (sums, r) = r.split_at_mut(SUMS_WORDS);
    let (text, _) = r.split_at_mut(TEXT_WORDS);
    Bufs { swin, sdir, ewin, edir, tab, ctab, data, back, marks, sums, text }
}

/// This start made (or read whole) the copy of the module with this id.
static mut PROVEN: [u8; 8] = [0; 8];

// ---------------------------------------------------------------- small things
fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn le64(b: &[u8], i: usize) -> u64 {
    le32(b, i) as u64 | (le32(b, i + 4) as u64) << 32
}
fn put32(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], i: usize, v: u64) {
    b[i..i + 8].copy_from_slice(&v.to_le_bytes());
}
fn crc(b: &[u8]) -> u32 {
    !b.iter().fold(0xFFFF_FFFFu32, |c, &x| emmc::crc32_step(c, x))
}
/// A sum of words that changes with every one of them and their order.
const SUM0: u64 = 0xCBF2_9CE4_8422_2325;
fn sum(mut h: u64, w: &[u32]) -> u64 {
    for p in w.chunks_exact(2) {
        h = (h ^ (p[0] as u64 | (p[1] as u64) << 32)).wrapping_mul(0x0000_0100_0000_01B3).rotate_left(23);
    }
    h
}
/// "3.4" of a number of sectors, in GiB.
fn gib(l: Line, secs: u64) -> Line {
    let tenths = secs * 10 / (2 * 1024 * 1024);
    l.d(tenths / 10).s(".").d(tenths % 10)
}
/// How long something took and how fast: "in 912 s, 17 MiB/s".
fn pace(l: Line, secs: u64, t0: u64) -> Line {
    let s = (time::us_since(t0) / 1_000_000).max(1);
    l.s(" in ").d(s).s(" s, ").d(secs / 2048 / s).s(" MiB/s")
}
fn id_of(cid: &[u32; 4]) -> [u8; 8] {
    let mut b = [0u8; 16];
    for (k, w) in cid.iter().enumerate() {
        b[k * 4..k * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    let mut x = [0u8; 64];
    update::hex(&sha256::digest(&b), &mut x);
    let mut id = [0u8; 8];
    id.copy_from_slice(&x[..8]);
    id
}
fn folder(id: &[u8; 8], k: u64) -> Line {
    let l = Line::new().s("hom3-module-").b(id);
    if k > 1 {
        l.s("-").d(k)
    } else {
        l
    }
}
fn file(i: u64) -> Line {
    Line::new().s("module-").d(i / 100).d(i / 10 % 10).d(i % 10).s(".bin")
}

// ---------------------------------------------------------------- the disks
/// Sectors of the module from `lba` on; past its end, zeros.
fn dev_read(f: &Facts, lba: u64, buf: &mut [u32]) -> R<()> {
    let n = (buf.len() / 128) as u64;
    let have = f.sectors.saturating_sub(lba).min(n) as usize;
    if have > 0 {
        emmc::read_sectors(lba, &mut buf[..have * 128])?;
    }
    for w in buf[have * 128..].iter_mut() {
        *w = 0;
    }
    Ok(())
}
/// Sectors of the card from `lba` on.
fn card_read(c: &Card, lba: u64, buf: &mut [u32]) -> R<()> {
    let n = buf.len() / 128;
    let mut k = 0usize;
    while k < n {
        let m = (n - k).min(256);
        sd::read_blocks(c, lba + k as u64, m, &mut buf[k * 128..(k + m) * 128]).map_err(|_| "the card could not be read")?;
        k += m;
    }
    Ok(())
}

/// HOM3's boot partition on the eMMC, for the FAT writer: nothing outside it.
#[derive(Clone, Copy)]
struct Part {
    first: u64,
    last: u64,
}
impl Part {
    fn holds(&self, lba: u64, n: usize) -> bool {
        n > 0 && lba >= self.first && lba + n as u64 - 1 <= self.last
    }
}
impl fatw::Disk for Part {
    fn read(&mut self, lba: u64, n: usize, buf: &mut [u32]) -> bool {
        self.holds(lba, n) && buf.len() >= n * 128 && emmc::read_sectors(lba, &mut buf[..n * 128]).is_ok()
    }
    fn write(&mut self, lba: u64, n: usize, buf: &mut [u32]) -> bool {
        self.holds(lba, n) && buf.len() >= n * 128 && emmc::write_sectors(lba, &buf[..n * 128]).is_ok()
    }
}

// ---- pure: the pieces, the map ------------------------------------------------
fn marked(marks: &[u32], p: u64) -> bool {
    marks[(p / 32) as usize] & (1 << (p % 32)) != 0
}
fn mark(marks: &mut [u32], p: u64) {
    marks[(p / 32) as usize] |= 1 << (p % 32);
}
/// The next pieces that hold something, from `p` on: (the first, how many in a row).
fn next_run(marks: &[u32], mut p: u64, total: u64) -> Option<(u64, u64)> {
    while p < total && !marked(marks, p) {
        p += 1;
    }
    if p >= total {
        return None;
    }
    let mut n = 1;
    while p + n < total && marked(marks, p + n) {
        n += 1;
    }
    Some((p, n))
}
/// A decimal number at the start of `t`, and what follows it.
fn number(t: &[u8]) -> Option<(u64, &[u8])> {
    let n = t.iter().take_while(|c| c.is_ascii_digit()).count();
    if n == 0 || n > 18 {
        return None;
    }
    Some((t[..n].iter().fold(0u64, |v, c| v * 10 + (c - b'0') as u64), &t[n..]))
}
fn after<'a>(l: &'a [u8], word: &[u8]) -> Option<&'a [u8]> {
    l.strip_prefix(word)
}
/// The map read into `marks`: (the device's sectors, the pieces it names).
fn read_map(t: &[u8], marks: &mut [u32]) -> Option<(u64, u64)> {
    for w in marks.iter_mut() {
        *w = 0;
    }
    let mut lines = t.split(|&c| c == b'\n');
    if lines.next() != Some(&b"HOM3 module copy 1"[..]) {
        return None;
    }
    let (mut sectors, mut used, mut said, mut size, mut end, mut from) = (0u64, 0u64, 0u64, 0u64, false, 0u64);
    for l in lines {
        if let Some(r) = after(l, b"sectors ") {
            sectors = number(r)?.0;
            if sectors == 0 || sectors.div_ceil(PIECE) > marks.len() as u64 * 32 {
                return None;
            }
        } else if let Some(r) = after(l, b"piece ") {
            size = number(r)?.0;
        } else if let Some(r) = after(l, b"run ") {
            let (p, r) = number(r)?;
            let (n, r) = number(after(r, b" ")?)?;
            // in order, apart, inside the device
            if n == 0 || !r.is_empty() || p < from || (p + n) > sectors.div_ceil(PIECE) {
                return None;
            }
            for k in p..p + n {
                mark(marks, k);
            }
            used += n;
            from = p + n + 1;
        } else if let Some(r) = after(l, b"pieces ") {
            said = number(r)?.0;
        } else if l == b"end" {
            end = true;
        }
    }
    if end && size == PIECE && used == said && sectors != 0 {
        Some((sectors, used))
    } else {
        None
    }
}
/// The sha256 the list gives for `name`.
fn sum_of(t: &[u8], name: &[u8]) -> Option<[u8; 32]> {
    t.split(|&c| c == b'\n').find(|l| l.len() > 66 && &l[64..66] == b"  " && &l[66..] == name).and_then(|l| update::unhex(&l[..64]))
}

// ---- pure: the partition table --------------------------------------------------
fn header_ok(h: &[u8], at: u64) -> bool {
    let size = le32(h, 12) as usize;
    if &h[0..8] != b"EFI PART" || !(92..=512).contains(&size) || le64(h, 24) != at || le32(h, 80) != 128 || le32(h, 84) != 128 {
        return false;
    }
    let mut c = [0u8; 512];
    c[..size].copy_from_slice(&h[..size]);
    put32(&mut c, 16, 0);
    crc(&c[..size]) == le32(h, 16)
}
fn used(e: &[u8]) -> bool {
    e[..16].iter().any(|&x| x != 0)
}
fn named(e: &[u8], want: &[u8]) -> bool {
    (0..36).all(|k| u16::from_le_bytes([e[56 + 2 * k], e[57 + 2 * k]]) == want.get(k).map_or(0, |&c| c as u16))
}
/// An entry's name in plain letters.
fn name_of(e: &[u8], l: Line) -> Line {
    let mut b = [0u8; 36];
    let mut n = 0;
    for k in 0..36 {
        let c = u16::from_le_bytes([e[56 + 2 * k], e[57 + 2 * k]]);
        if c == 0 {
            break;
        }
        b[n] = if (0x21..0x7F).contains(&c) { c as u8 } else { b'?' };
        n += 1;
    }
    l.b(&b[..n])
}

/// Where HOM3's four partitions go: (first, last) each, in vault::ON_EMMC's
/// order, and the entry of the partition that gives way.
#[derive(Clone, Copy)]
struct Plan {
    to: [(u64, u64); 4],
    gives: usize,
}

/// `ents`: the table's 128 entries. HOM3's own from an install before this
/// one are taken out of them first and planned afresh (the same places for
/// the same sizes). `need`: the four partitions' sectors.
fn plan(ents: &mut [u8], sectors: u64, need: &[u64; 4]) -> R<Plan> {
    for e in ents.chunks_exact_mut(128) {
        if used(e) && vault::ON_EMMC.iter().any(|n| named(e, n)) {
            for x in e.iter_mut() {
                *x = 0;
            }
        }
    }
    let mut last: Option<(usize, u64, u64)> = None;
    for (i, e) in ents.chunks_exact(128).enumerate() {
        if !used(e) {
            continue;
        }
        let (a, b) = (le64(e, 32), le64(e, 40));
        if b < a || b >= sectors {
            return Err("a partition on the module reaches past its end: not a table HOM3OS knows; nothing was changed");
        }
        if last.map_or(true, |(_, _, y)| b > y) {
            last = Some((i, a, b));
        }
    }
    let (gives, from, _) = last.ok_or("the module's partition table is empty: not one HOM3OS knows; nothing was changed")?;
    if !LAST_PARTS.iter().any(|n| named(&ents[gives * 128..gives * 128 + 128], n)) {
        return Err("the last partition on the module is neither rootfs nor userdata: not a table HOM3OS knows; nothing was changed");
    }
    for (i, e) in ents.chunks_exact(128).enumerate() {
        if used(e) && i != gives && le64(e, 40) >= from {
            return Err("two partitions on the module overlap: nothing was changed");
        }
    }
    let mut to = [(0u64, 0u64); 4];
    // (the table's second copy takes the device's last 33 sectors)
    let mut top = (sectors - TABLE_SECS) / ALIGN * ALIGN;
    for k in (0..4).rev() {
        if need[k] == 0 || top < need[k] {
            return Err("HOM3 does not fit on the module: nothing was changed");
        }
        let a = (top - need[k]) / ALIGN * ALIGN;
        to[k] = (a, a + need[k] - 1);
        top = a;
    }
    if to[0].0 < from + LEFT_MIN {
        return Err("the module's last partition is too small to give HOM3 its room: nothing was changed");
    }
    if ents.chunks_exact(128).filter(|e| !used(e)).count() < 4 {
        return Err("the module's partition table has no four free entries: nothing was changed");
    }
    Ok(Plan { to, gives })
}

/// The planned table: the last partition ends where HOM3's begin, and HOM3's
/// four take the first free entries, with the card's own type and attributes
/// (`like`) and names of their own (`ids`). `tab`: header sector and entries.
fn lay(tab: &mut [u8], p: &Plan, sectors: u64, like: &[[u8; 128]; 4], ids: &[[u8; 16]; 4]) {
    let (h, ents) = tab.split_at_mut(512);
    put64(ents, p.gives * 128 + 40, p.to[0].0 - 1);
    let mut k = 0;
    for e in ents.chunks_exact_mut(128) {
        if k == 4 {
            break;
        }
        if used(e) {
            continue;
        }
        for x in e.iter_mut() {
            *x = 0;
        }
        e[..16].copy_from_slice(&like[k][..16]);
        e[16..32].copy_from_slice(&ids[k]);
        put64(e, 32, p.to[k].0);
        put64(e, 40, p.to[k].1);
        e[48..56].copy_from_slice(&like[k][48..56]);
        for (j, &c) in vault::ON_EMMC[k].iter().enumerate() {
            e[56 + 2 * j] = c;
        }
        k += 1;
    }
    put64(h, 48, sectors - TABLE_SECS - 1);
    seal(h, ents, 1, sectors);
}
/// A header for the table's copy whose header is at sector `at`: its own
/// place, the other's, where its entries lie, and both checksums.
fn seal(h: &mut [u8], ents: &[u8], at: u64, sectors: u64) {
    let size = le32(h, 12) as usize;
    put64(h, 24, at);
    put64(h, 32, if at == 1 { sectors - 1 } else { 1 });
    put64(h, 72, if at == 1 { 2 } else { sectors - TABLE_SECS });
    put32(h, 88, crc(ents));
    put32(h, 16, 0);
    let c = crc(&h[..size]);
    put32(h, 16, c);
}

// ---- pure: the startup menu -----------------------------------------------------
fn trim(l: &[u8]) -> &[u8] {
    l.trim_ascii()
}
fn first_word(l: &[u8]) -> &[u8] {
    trim(l).split(|c| *c == b' ' || *c == b'\t').next().unwrap_or(b"")
}
struct Out<'a> {
    b: &'a mut [u8],
    n: usize,
}
impl Out<'_> {
    fn put(&mut self, t: &[u8]) -> R<()> {
        if self.n + t.len() > self.b.len() {
            return Err("the startup menu is larger than one can be");
        }
        self.b[self.n..self.n + t.len()].copy_from_slice(t);
        self.n += t.len();
        Ok(())
    }
}
/// The card's startup menu made the eMMC's: `at` is the sector its first
/// bytes will lie at. Each entry that starts HOM3OS is kept, its arguments
/// told that the disk is the eMMC and where the menu's own boot choice lies
/// now; an entry that starts HOM3 Linux without HOM3OS is left out (the tree
/// it names has the eMMC switched off, so it would not find its disk).
fn menu_for_emmc(src: &[u8], at: u64, out: &mut [u8]) -> R<usize> {
    let mut o = Out { b: out, n: 0 };
    let mut kernel = Line::new().s("kernel /");
    kernel = kernel.s(board::IMAGE);
    let label = |l: &[u8]| first_word(l) == b"label";
    // the head: up to the first entry, as it is. Its default is one of the
    // two bootsel.rs knows, in the file's first sector
    for l in src.split_inclusive(|&c| c == b'\n') {
        if label(l) {
            break;
        }
        o.put(l)?;
    }
    let sel = match src[..o.n].windows(15).position(|w| w == b"\ndefault hom3os" || w == b"\ndefault hom3li") {
        Some(p) if p + 15 <= 512 => p + 1,
        _ => return Err("the card's startup menu names no default HOM3OS knows in its first sector"),
    };
    let want = &src[sel + 8..sel + 14];
    let mut kept_default = false;
    // the entries
    let rest = &src[o.n..];
    let mut at_line = 0usize;
    while at_line < rest.len() {
        let mut end = at_line;
        for (k, l) in rest[at_line..].split_inclusive(|&c| c == b'\n').enumerate() {
            if k > 0 && label(l) {
                break;
            }
            end += l.len();
        }
        let block = &rest[at_line..end];
        at_line = end;
        if !block.split(|&c| c == b'\n').any(|l| trim(l) == kernel.bytes()) {
            continue;
        }
        let mut told = false;
        for l in block.split_inclusive(|&c| c == b'\n') {
            if label(l) {
                kept_default |= trim(&trim(l)[5..]) == want;
            }
            if first_word(l) != b"append" {
                o.put(l)?;
                continue;
            }
            told = true;
            let lead = l.len() - l.trim_ascii_start().len();
            o.put(&l[..lead])?;
            o.put(b"append hom3os.disk=emmc")?;
            for w in trim(l)[6..].split(|c| *c == b' ' || *c == b'\t').filter(|w| !w.is_empty()) {
                o.put(b" ")?;
                if w.starts_with(b"hom3os.bootsel=") {
                    let mut d = [b'0'; 14];
                    let mut v = at;
                    for k in (0..10).rev() {
                        d[k] = b'0' + (v % 10) as u8;
                        v /= 10;
                    }
                    d[10] = b':';
                    d[11] = b'0' + (sel / 100) as u8;
                    d[12] = b'0' + (sel / 10 % 10) as u8;
                    d[13] = b'0' + (sel % 10) as u8;
                    o.put(b"hom3os.bootsel=")?;
                    o.put(&d)?;
                } else if !w.starts_with(b"hom3os.disk=") {
                    o.put(w)?;
                }
            }
            o.put(b"\n")?;
        }
        if !told {
            return Err("an entry of the card's startup menu has no arguments: not one HOM3OS knows");
        }
    }
    if !kept_default {
        return Err("the card's startup menu's default does not start this board's HOM3OS");
    }
    Ok(o.n)
}
// ---- end pure

// ---------------------------------------------------------------- the module's table
/// The table into `tab`, by whichever copy's checksums hold: true for the
/// first copy.
fn table(f: &Facts, tab: &mut [u32]) -> R<bool> {
    dev_read(f, 1, tab)?;
    let whole = |t: &[u8], at: u64, ents: u64| header_ok(t, at) && le64(t, 72) == ents && crc(&t[512..]) == le32(t, 88);
    if whole(fatw::bytes(tab), 1, 2) {
        return Ok(true);
    }
    // the second copy: its entries, then its header, at the device's end
    let (h, ents) = tab.split_at_mut(128);
    dev_read(f, f.sectors - TABLE_SECS, ents)?;
    dev_read(f, f.sectors - 1, h)?;
    if whole(fatw::bytes(tab), f.sectors - 1, f.sectors - TABLE_SECS) {
        return Ok(false);
    }
    Err("neither copy of the module's partition table checks out: nothing was changed")
}

/// What lies in a loader's place: a FIT image (a device tree blob) or not,
/// and whether it is HOM3's own for the eMMC.
fn fit_at(f: &Facts, lba: u64, buf: &mut [u32]) -> R<(bool, bool)> {
    let t = &mut buf[..LOADER_ROOM as usize * 128];
    dev_read(f, lba, t)?;
    let t = fatw::bytes(t);
    let fit = t[..4] == FIT;
    Ok((fit, fit && holds(t, b"HOM3BOOT")))
}
const FIT: [u8; 4] = [0xD0, 0x0D, 0xFE, 0xED];
fn holds(t: &[u8], word: &[u8]) -> bool {
    t.windows(word.len()).any(|w| w == word)
}

/// The loader's partition: the one that begins at sector 0x4000, with room
/// for a loader of `secs` sectors.
fn loader_ok(ents: &[u8], secs: u64) -> bool {
    ents.chunks_exact(128).any(|e| used(e) && le64(e, 32) == emmc::LOADER_LBA && le64(e, 40) + 1 >= emmc::LOADER_LBA + secs && (0..5).all(|k| e[56 + 2 * k] == b"uboot"[k]))
}

// ---------------------------------------------------------------- the stick
fn open_stick(b: &mut Bufs) -> R<(Fs<'static, Stick>, usize)> {
    let (dev, base, blocks) = update::find_stick()?;
    // (the windows live in the staging RAM, this run's until it ends)
    let win = unsafe { core::slice::from_raw_parts_mut(b.swin.as_mut_ptr(), b.swin.len()) };
    let dir = unsafe { core::slice::from_raw_parts_mut(b.sdir.as_mut_ptr(), b.sdir.len()) };
    let mut st = Fs::open(Stick { dev, blocks }, base, blocks - base, win, dir).map_err(|_| "the stick labeled HOM3 is not a FAT32 or FAT16 volume HOM3OS writes")?;
    update::set_stamp(&mut st);
    Ok((st, dev))
}

/// A whole copy of this module on the stick.
#[derive(Clone, Copy)]
struct Kept {
    dir: Dir,
    name: Line,
    /// pieces its files hold, and its files
    pieces: u64,
    files: u64,
    /// the bytes of its list in `sums`
    listed: usize,
}

/// The copy of this module on the stick, if a whole one is there: its map in
/// `marks`, its list of checksums in `sums`. (Its data files are there with
/// the sizes the map asks for; `prove_copy` reads them.)
fn kept(st: &mut Fs<Stick>, f: &Facts, id: &[u8; 8], b: &mut Bufs) -> R<Option<Kept>> {
    let root = st.root();
    for k in 1..=9u64 {
        let name = folder(id, k);
        let dir = match st.find(root, name.bytes())? {
            Some(e) if e.dir => Dir::Chain(e.first),
            _ => continue,
        };
        let (s, m) = match (st.find(dir, SUMS)?, st.find(dir, MAP)?) {
            (Some(s), Some(m)) if !s.dir && !m.dir && SUMS_WORDS * 4 >= s.size as usize && TEXT_WORDS * 4 >= m.size as usize => (s, m),
            _ => continue, // an unfinished one
        };
        let listed = update::read_small(st, s.first, s.size, b.data, fatw::bytes_mut(b.sums))?;
        let mn = update::read_small(st, m.first, m.size, b.data, fatw::bytes_mut(b.text))?;
        if sum_of(&fatw::bytes(b.sums)[..listed], MAP) != Some(sha256::digest(&fatw::bytes(b.text)[..mn])) {
            continue;
        }
        let pieces = match read_map(&fatw::bytes(b.text)[..mn], b.marks) {
            Some((sectors, n)) if sectors == f.sectors => n,
            _ => continue,
        };
        let files = pieces.div_ceil(PER_FILE);
        let mut whole = true;
        for i in 0..files {
            let size = (pieces - i * PER_FILE).min(PER_FILE) * PIECE * 512;
            whole &= matches!(st.find(dir, file(i).bytes())?, Some(e) if !e.dir && e.size as u64 == size);
        }
        if whole {
            return Ok(Some(Kept { dir, name, pieces, files, listed }));
        }
    }
    Ok(None)
}

/// Every data file of the copy read whole from the stick, each by its sha256.
fn prove_copy(run: &mut Run, st: &mut Fs<Stick>, k: &Kept, b: &mut Bufs) -> R<()> {
    let t0 = time::cntpct();
    let total = k.pieces * PIECE;
    let mut done = 0u64;
    for i in 0..k.files {
        let name = file(i);
        let e = st.find(k.dir, name.bytes())?.ok_or("a file of the copy is not on the stick any more")?;
        let want = sum_of(&fatw::bytes(b.sums)[..k.listed], name.bytes()).ok_or("the copy's list does not name one of its files")?;
        let mut h = Sha256::new();
        let mut hot = false;
        st.read_chain(e.first, e.size as u64, false, b.data, &mut |x| {
            h.update(x);
            done += x.len() as u64 / 512;
            hot = run.step(gib(gib(Line::new().s("reading the copy back: "), done).s(" of "), total).s(" GiB")).is_err();
            if hot { Err(HOT) } else { Ok(()) }
        })?;
        if h.finish() != want {
            return Err("the copy does not read back from the stick as it was written (the stick may be worn, or smaller than it says): not to be relied on");
        }
    }
    run.say(pace(Line::new().s("the copy read back from the stick, every file by its sha256: ").d(k.pieces).s(" MiB"), total, t0));
    Ok(())
}

// ---------------------------------------------------------------- emmc copy
fn copy(run: &mut Run, f: &Facts, id: &[u8; 8], b: &mut Bufs) -> R<()> {
    let (mut st, dev) = open_stick(b)?;
    if usb::msc_write_protected(dev) == Some(true) {
        return Err("the stick is write-protected");
    }
    if let Some(k) = kept(&mut st, f, id, b)? {
        run.say(Line::new().s("a whole copy of this module is on the stick already: ").b(k.name.bytes()).s(" (").d(k.pieces).s(" MiB)"));
        prove_copy(run, &mut st, &k, b)?;
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(PROVEN), *id) };
        return Ok(());
    }
    // what of the device is not empty
    let total = f.sectors.div_ceil(PIECE);
    if total > MARK_WORDS as u64 * 32 {
        return Err("the eMMC is larger than the copy can map (512 GiB)");
    }
    for w in b.marks.iter_mut() {
        *w = 0;
    }
    run.say(Line::new().s("reading all of the module's eMMC (").size(f.sectors * 512).s("), to see what is not empty"));
    let t0 = time::cntpct();
    let mut pieces = 0u64;
    let mut p = 0u64;
    while p < total {
        let n = (total - p).min((DATA_WORDS / PIECE_WORDS) as u64);
        dev_read(f, p * PIECE, &mut b.data[..n as usize * PIECE_WORDS])?;
        for (k, w) in b.data[..n as usize * PIECE_WORDS].chunks_exact(PIECE_WORDS).enumerate() {
            if w.iter().any(|&x| x != 0) {
                mark(b.marks, p + k as u64);
                pieces += 1;
            }
        }
        p += n;
        let l = gib(gib(Line::new().s("reading the module: "), p * PIECE).s(" of "), f.sectors).s(" GiB");
        run.step(l)?;
        if p % TELL < n && p < total {
            run.say(l);
        }
    }
    if pieces == 0 {
        return Err("the module's eMMC reads as empty: nothing to copy");
    }
    run.say(pace(Line::new().s("the module read whole"), f.sectors, t0).s("; not empty: ").d(pieces).s(" MiB"));
    // room for all of it, before the first byte
    let files = pieces.div_ceil(PER_FILE);
    let mut need = 0u32;
    for i in 0..files {
        need += st.clusters_for((pieces - i * PER_FILE).min(PER_FILE) * PIECE * 512);
    }
    if !st.has_room(need + st.clusters_for(TEXT_WORDS as u64 * 4) + 8)? {
        return Err("no room on the stick for the copy: nothing was written");
    }
    // a folder of its own (one that is there already is an unfinished copy: left as it is)
    let root = st.root();
    let mut name = folder(id, 1);
    let mut k = 1u64;
    while st.find(root, name.bytes())?.is_some() {
        k += 1;
        if k > 9 {
            return Err("nine folders of unfinished copies of this module are on the stick: delete them on the PC, then again");
        }
        name = folder(id, k);
    }
    let dir = Dir::Chain(st.mkdir(root, name.bytes())?);
    run.say(Line::new().s("copying it to the stick: ").b(name.bytes()).s(", ").d(files).s(if files == 1 { " file" } else { " files" }));
    // the data files, each hashed as it goes out
    let t0 = time::cntpct();
    let (mut at, mut within, mut done) = (0u64, 0u64, 0u64);
    let mut listed = 0usize;
    for i in 0..files {
        let size = (pieces - i * PER_FILE).min(PER_FILE) * PIECE * 512;
        let mut h = Sha256::new();
        let marks = &*b.marks;
        let first = st.write_new(size, b.data, &mut |_, w, bytes| {
            let secs = (bytes / 512) as u64;
            let mut k = 0u64;
            while k < secs {
                let (p, n) = next_run(marks, at, total).ok_or("the module's pieces ended early")?;
                let m = (n * PIECE - within).min(secs - k);
                dev_read(f, p * PIECE + within, &mut w[k as usize * 128..(k + m) as usize * 128])?;
                at = p + (within + m) / PIECE;
                within = (within + m) % PIECE;
                k += m;
            }
            h.update(&fatw::bytes(w)[..bytes]);
            done += secs;
            run.step(gib(gib(Line::new().s("copying to the stick: "), done).s(" of "), pieces * PIECE).s(" GiB"))
        })?;
        let fname = file(i);
        if let Err(e) = st.add(dir, fname.bytes(), first, size as u32, fatw::ATTR_FILE) {
            let _ = st.free_chain(first);
            return Err(e);
        }
        listed += sum_line(&mut fatw::bytes_mut(b.sums)[listed..], &h.finish(), fname.bytes())?;
        if i + 1 < files {
            run.say(gib(gib(Line::new().b(fname.bytes()).s(" is written: "), done).s(" of "), pieces * PIECE).s(" GiB"));
        }
    }
    st.finish()?;
    usb::msc_sync(dev);
    run.say(pace(Line::new().s("on the stick: ").d(pieces).s(" MiB"), pieces * PIECE, t0));
    // read back whole, before the list that makes it a copy
    let k = Kept { dir, name, pieces, files, listed };
    prove_copy(run, &mut st, &k, b)?;
    let mn = write_map(f, b, total, pieces)?;
    let mh = sha256::digest(&fatw::bytes(b.text)[..mn]);
    small_file(&mut st, dir, MAP, b.text, mn, b.data)?;
    let listed = listed + sum_line(&mut fatw::bytes_mut(b.sums)[listed..], &mh, MAP)?;
    small_file(&mut st, dir, SUMS, b.sums, listed, b.data)?;
    st.finish()?;
    usb::msc_sync(dev);
    if kept(&mut st, f, id, b)?.is_none() {
        return Err("the copy's map or list does not read back from the stick: not to be relied on");
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(PROVEN), *id) };
    run.say(Line::new().s("done: what is on the module is on the stick, read back: ").b(name.bytes()));
    Ok(())
}

/// "sha256  name\n" into `t`: its length.
fn sum_line(t: &mut [u8], h: &[u8; 32], name: &[u8]) -> R<usize> {
    let mut x = [0u8; 64];
    update::hex(h, &mut x);
    let l = Line::new().b(&x).s("  ").b(name).s("\n");
    let n = l.bytes().len();
    if t.len() < n {
        return Err("the copy has more files than its list can name");
    }
    t[..n].copy_from_slice(l.bytes());
    Ok(n)
}

/// The map of the pieces marked, as text in `text`: its length.
fn write_map(f: &Facts, b: &mut Bufs, total: u64, pieces: u64) -> R<usize> {
    let mut o = Out { b: fatw::bytes_mut(b.text), n: 0 };
    let name = core::str::from_utf8(&f.name).unwrap_or("?").trim_end();
    for l in [
        Line::new().s("HOM3 module copy 1\n"),
        Line::new().s("name ").s(name).s("\n"),
        Line::new().s("maker ").d(f.mid as u64).s("\n"),
        Line::new().s("sectors ").d(f.sectors).s("\n"),
        Line::new().s("piece ").d(PIECE).s("\n"),
    ] {
        o.put(l.bytes()).map_err(|_| "the module's map does not fit its room")?;
    }
    let mut p = 0u64;
    while let Some((a, n)) = next_run(b.marks, p, total) {
        o.put(Line::new().s("run ").d(a).s(" ").d(n).s("\n").bytes()).map_err(|_| "the module's map does not fit its room")?;
        p = a + n;
    }
    o.put(Line::new().s("pieces ").d(pieces).s("\nend\n").bytes()).map_err(|_| "the module's map does not fit its room")?;
    Ok(o.n)
}

/// A small new file of `n` bytes from `from`, read back.
fn small_file(st: &mut Fs<Stick>, dir: Dir, name: &[u8], from: &[u32], n: usize, buf: &mut [u32]) -> R<()> {
    let first = st.write_new(n as u64, buf, &mut |off, w, bytes| {
        let off = off as usize;
        fatw::bytes_mut(w)[..bytes].copy_from_slice(&fatw::bytes(from)[off..off + bytes]);
        Ok(())
    })?;
    if update::hash_chain(st, first, n as u64, true, buf)? != sha256::digest(&fatw::bytes(from)[..n]) {
        let _ = st.free_chain(first);
        return Err("a file of the copy did not read back from the stick");
    }
    if let Err(e) = st.add(dir, name, first, n as u32, fatw::ATTR_FILE) {
        let _ = st.free_chain(first);
        return Err(e);
    }
    Ok(())
}

// ---------------------------------------------------------------- where HOM3 comes from
/// HOM3's four partitions on the card: (first, sectors) each, and their
/// entries as the card's table has them.
fn on_card(c: &Card, b: &mut Bufs) -> R<([(u64, u64); 4], [[u8; 128]; 4])> {
    let bad = "the card's partition table could not be read";
    let part = |name: &[u8]| -> R<Option<(u64, u64)>> { vault::gpt_part(c, name).map_err(|_| bad) };
    let got = [vault::boot_part(c).map_err(|_| bad)?, part(b"hom3store")?, part(b"hom3os")?, part(b"hom3linux")?];
    let mut from = [(0u64, 0u64); 4];
    for (k, g) in got.iter().enumerate() {
        let (a, z) = g.ok_or("this card is not a whole HOM3 card (HOM3's boot partition, hom3store, hom3os and hom3linux): nothing was changed")?;
        if z < a || z >= c.blocks {
            return Err("a partition of this card is outside it: nothing was changed");
        }
        from[k] = (a, z + 1 - a);
    }
    card_read(c, 1, b.ctab)?;
    let t = fatw::bytes(b.ctab);
    if &t[..8] != b"EFI PART" || le64(t, 72) != 2 || le32(t, 84) != 128 {
        return Err("the card's partition table is not laid out as HOM3's cards are: nothing was changed");
    }
    let mut like = [[0u8; 128]; 4];
    for k in 0..4 {
        let e = t[512..].chunks_exact(128).find(|e| used(e) && le64(e, 32) == from[k].0).ok_or(bad)?;
        like[k].copy_from_slice(e);
    }
    Ok((from, like))
}

/// The program store's sectors in use, from its partition's start.
fn store_used(c: &Card, room: u64) -> R<u64> {
    let mut all = [store::Entry { name: [0; 64], name_len: 0, lba: 0, size: 0, sha: [0; 32] }; store::SLOTS];
    let n = store::list(c, &mut all).map_err(|_| "the card's program store could not be read")?;
    let mut end = store::SLOTS as u64 * 8;
    for e in all[..n].iter() {
        end = end.max(e.lba.saturating_sub(store::base()) + e.size.div_ceil(512));
    }
    let end = end.div_ceil(PIECE) * PIECE;
    if n == 0 || end > room {
        return Err("the card's program store is not whole: nothing was changed");
    }
    Ok(end)
}

/// The stick's tools folder and its list of what is in there.
fn listed(st: &mut Fs<Stick>, b: &mut Bufs) -> R<(Dir, List)> {
    let root = st.root();
    let tools = match st.find(root, b"tools")? {
        Some(e) if e.dir => Dir::Chain(e.first),
        _ => return Err("the stick has no tools folder: nothing of HOM3's on it"),
    };
    let le = st.find(tools, update::LIST)?.ok_or("the stick has no list of its files (tools/hom3-stick.sha256): fill the stick again")?;
    let mut lt = [0u8; 4096];
    let ln = update::read_small(st, le.first, le.size, b.back, &mut lt).map_err(|_| "the stick's list of its files could not be read")?;
    Ok((tools, List::parse(&lt[..ln])))
}

/// A file HOM3 is put together from: its chain, its bytes, the list's sha256.
#[derive(Clone, Copy)]
struct Piece {
    first: u32,
    size: u64,
    sha: [u8; 32],
}
/// HOM3 on the stick, for a module that has no card to take it from: the boot
/// partition's front and the program store, on the list, there, and of a size
/// they can have. (Their bytes are held to the list's sha256 as they are read.)
fn on_stick(st: &mut Fs<Stick>, b: &mut Bufs) -> R<[Piece; 2]> {
    let (tools, list) = listed(st, b)?;
    let mut piece = |name: &[u8], room: u64, none: &'static str, bad: &'static str| -> R<Piece> {
        let sha = list.sha_of(name).ok_or(none)?;
        match st.find(tools, name)? {
            Some(e) if !e.dir && e.size >= 65536 && (e.size as u64) <= room * 512 => Ok(Piece { first: e.first, size: e.size as u64, sha }),
            Some(e) if !e.dir => Err(bad),
            _ => Err("a file the stick's list names is not on it: fill the stick again"),
        }
    };
    Ok([
        piece(BOOT_FILE, NEW[0], "the stick carries no HOM3 for a module without a card (tools/hom3-boot-ok3588c.img): fill it again", "the stick's hom3-boot-ok3588c.img is not of a size it can have")?,
        piece(STORE_FILE, NEW[1], "the stick carries no program store (tools/store.bin): fill it again", "the stick's store.bin is not of a size it can have")?,
    ])
}

/// The eMMC's boot loader from the stick's tools folder, by the stick's own
/// list, whole into `data`: its bytes.
fn loader(st: &mut Fs<Stick>, b: &mut Bufs) -> R<(usize, [u8; 32])> {
    let (tools, list) = listed(st, b)?;
    let want = list.sha_of(LOADER_FILE).ok_or("the stick carries no boot loader for the eMMC (tools/u-boot-emmc.itb)")?;
    let e = match st.find(tools, LOADER_FILE)? {
        Some(e) if !e.dir => e,
        _ => return Err("the stick's list names u-boot-emmc.itb, but the file is not there: fill the stick again"),
    };
    let n = e.size as usize;
    if n < 4096 || n as u64 > LOADER_ROOM * 512 {
        return Err("the stick's boot loader for the eMMC is not of a size one can have");
    }
    for w in b.data[..LOADER_ROOM as usize * 128].iter_mut() {
        *w = 0;
    }
    update::read_small(st, e.first, e.size, b.back, &mut fatw::bytes_mut(b.data)[..n])?;
    let t = &fatw::bytes(b.data)[..n];
    if sha256::digest(t) != want {
        return Err("the stick's boot loader for the eMMC is not the one its list names: fill the stick again");
    }
    // a FIT image, and the one that looks for HOM3's boot partition by its name
    if t[..4] != FIT || !holds(t, b"HOM3BOOT") {
        return Err("the stick's u-boot-emmc.itb is not HOM3's boot loader for the eMMC");
    }
    Ok((n, want))
}

/// HOM3's boot loader, whole in `from` (`secs` sectors), at one of its two
/// places, read back; false when it stood there already. Its first sector is
/// what makes it a FIT image: gone first, there again last, so that what
/// begins like HOM3's loader is all of it.
fn put_loader(lba: u64, from: &[u32], secs: usize, back: &mut [u32], bad: &'static str) -> R<bool> {
    let n = secs * 128;
    emmc::read_sectors(lba, &mut back[..n])?;
    if from[..n] == back[..n] {
        return Ok(false);
    }
    put_back(lba, &[0u32; 128], back, bad)?;
    put_back(lba + 1, &from[128..n], back, bad)?;
    put_back(lba, &from[..128], back, bad)?;
    Ok(true)
}

// ---------------------------------------------------------------- emmc loader
/// The first place as `emmc install` of an earlier HOM3OS left it, the second
/// its maker's: HOM3's in both, one after the other, so that one of the two is
/// whole at every moment. HOM3OS may be running from this very device: then
/// the disk is held while the loader is written (well under a second), and
/// HOM3's own partitions stay open for everybody else's writes after it.
fn both_places(run: &mut Run, c: Option<&Card>, f: &Facts, id: &[u8; 8], b: &mut Bufs) -> R<()> {
    let own = match c {
        Some(c) if emmc::is_disk() => Some(vault::own_spans(c)?),
        _ => None,
    };
    let (mut st, _) = open_stick(b)?;
    let k = kept(&mut st, f, id, b)?.ok_or("there is no whole copy of this module on the stick (its maker's loader is in it, the way back): nothing was changed")?;
    run.say(Line::new().s("the module's copy is on the stick: ").b(k.name.bytes()).s(" (").d(k.pieces).s(" MiB)"));
    let (ln, _) = loader(&mut st, b)?;
    run.say(Line::new().s("HOM3's boot loader for the eMMC is on the stick (").d(ln as u64).s(" bytes)"));
    run.step(Line::new().s("the boot loader"))?;
    let secs = ln.div_ceil(512);
    let mut spans = [(0u64, 0u64); 5];
    if let Some(o) = own {
        spans[..4].copy_from_slice(&o);
    }
    spans[4] = (emmc::LOADER_LBA, emmc::LOADER_LBA + 2 * LOADER_ROOM);
    let mut r: R<[bool; 2]> = Err("the module's eMMC was busy for 10 s: nothing was changed");
    sd::with_disk(10_000, || {
        r = (|| {
            table(f, b.tab)?;
            let ents = &fatw::bytes(b.tab)[512..];
            if !loader_ok(ents, 2 * LOADER_ROOM) {
                return Err("the partition at sector 16384 is not the loader's (uboot, 4 MiB): not a table HOM3OS knows; nothing was changed");
            }
            if !vault::ON_EMMC.iter().all(|n| ents.chunks_exact(128).any(|e| used(e) && named(e, n))) {
                return Err("HOM3 is not on this module: `emmc install` puts it there, its loader with it; nothing was changed");
            }
            emmc::open_for_writing(&spans);
            let mut wrote = [false; 2];
            for (w, &at) in wrote.iter_mut().zip(PLACES.iter()) {
                *w = put_loader(at, b.data, secs, b.back, "HOM3's boot loader does not read back as written in one of its places; the other is whole and starts the module: type `emmc loader` again")?;
            }
            Ok(wrote)
        })();
        // whatever came of it: HOM3's own partitions stay open where HOM3OS
        // runs from them, nothing else
        match own.as_ref() {
            Some(o) => emmc::open_for_writing(o),
            None => emmc::open_for_writing(&[]),
        }
    });
    for (w, at) in r?.iter().zip(PLACES.iter()) {
        run.say(Line::new().s("sector ").d(*at).s(if *w { ": HOM3's boot loader is there now, read back" } else { ": HOM3's boot loader was there already" }));
    }
    run.say(Line::new().s("done: both places the module's first stage looks hold HOM3's boot loader"));
    Ok(())
}

// ---------------------------------------------------------------- emmc install
/// `d` onto the eMMC at `lba`: left alone when it is there already, else
/// written and read back at once (`r`). True when it was written.
fn lay_down(lba: u64, d: &[u32], r: &mut [u32]) -> R<bool> {
    let r = &mut r[..d.len()];
    emmc::read_sectors(lba, r)?;
    if d == &*r {
        return Ok(false);
    }
    // once more when it does not read back: a bus error the checksums let
    // through would not repeat itself
    for _ in 0..2 {
        emmc::write_sectors(lba, d)?;
        emmc::read_sectors(lba, r)?;
        if d == &*r {
            return Ok(true);
        }
    }
    Err("what was written on the eMMC does not read back as written: the module still starts its maker's loader")
}

/// `n` sectors of the eMMC from `to` on, read whole once more: their sum.
fn sum_there(run: &mut Run, what: &str, to: u64, n: u64, b: &mut Bufs) -> R<u64> {
    let mut g = SUM0;
    let mut at = 0u64;
    while at < n {
        let k = (n - at).min((DATA_WORDS / 128) as u64) as usize;
        emmc::read_sectors(to + at, &mut b.back[..k * 128])?;
        g = sum(g, &b.back[..k * 128]);
        at += k as u64;
        run.step(gib(gib(Line::new().s(what).s(", read back: "), at).s(" of "), n).s(" GiB"))?;
    }
    Ok(g)
}
const NOT_THERE: &str = "a partition read whole at the end is not what was written: the module still starts its maker's loader";

/// `n` sectors of the card from `from` onto the eMMC from `to`. A piece that
/// is there already is left alone; one that is written is read back and
/// compared with the card's while those are in hand; at the end the whole of
/// it is read once more and summed against what the card gave.
fn carry(run: &mut Run, c: &Card, what: &str, from: u64, to: u64, n: u64, b: &mut Bufs) -> R<()> {
    let t0 = time::cntpct();
    let (mut at, mut wrote, mut told) = (0u64, 0u64, 0u64);
    let mut h = SUM0;
    while at < n {
        let k = (n - at).min((DATA_WORDS / 128) as u64) as usize;
        let d = &mut b.data[..k * 128];
        card_read(c, from + at, d)?;
        h = sum(h, d);
        if lay_down(to + at, d, b.back)? {
            wrote += k as u64;
        }
        at += k as u64;
        run.step(gib(gib(Line::new().s(what).s(": "), at).s(" of "), n).s(" GiB"))?;
        if at - told >= 2 * 1024 * 1024 && at < n {
            told = at;
            run.say(pace(gib(gib(Line::new().s(what).s(": "), at).s(" of "), n).s(" GiB"), at, t0));
        }
    }
    let l = pace(Line::new().s(what).s(": ").d(n.div_ceil(2048)).s(" MiB"), n, t0);
    // the whole of it as it lies there now
    if sum_there(run, what, to, n, b)? != h {
        return Err(NOT_THERE);
    }
    run.say(l.s(" (").d(wrote.div_ceil(2048)).s(" MiB of it written), read back whole"));
    Ok(())
}

/// A file of the stick's onto the eMMC from `to` on: each piece read back as
/// it is written, the file held to the list's sha256 by what came off the
/// stick, and the whole of it read from the eMMC once more at the end.
fn pour(run: &mut Run, st: &mut Fs<Stick>, what: &str, p: &Piece, to: u64, b: &mut Bufs) -> R<()> {
    let t0 = time::cntpct();
    let n = p.size.div_ceil(512);
    let mut r = st.reader(p.first, p.size);
    let (mut at, mut wrote) = (0u64, 0u64);
    let (mut h, mut s) = (Sha256::new(), SUM0);
    while at < n {
        let got = st.read_next(&mut r, b.data)?;
        if got == 0 {
            return Err("a file on the stick ended early: the module still starts its maker's loader");
        }
        h.update(&fatw::bytes(b.data)[..got]);
        let k = got.div_ceil(512);
        // the last sector's bytes past the file: zeros, not the stick's slack
        for x in fatw::bytes_mut(b.data)[got..k * 512].iter_mut() {
            *x = 0;
        }
        let d = &b.data[..k * 128];
        s = sum(s, d);
        if lay_down(to + at, d, b.back)? {
            wrote += k as u64;
        }
        at += k as u64;
        run.step(gib(gib(Line::new().s(what).s(": "), at).s(" of "), n).s(" GiB"))?;
    }
    if h.finish() != p.sha {
        return Err("a file on the stick is not the one its list names (worn, or a filling cut short): fill the stick again; the module still starts its maker's loader");
    }
    let l = pace(Line::new().s(what).s(": ").d(n.div_ceil(2048)).s(" MiB"), n, t0);
    if sum_there(run, what, to, n, b)? != s {
        return Err(NOT_THERE);
    }
    run.say(l.s(" (").d(wrote.div_ceil(2048)).s(" MiB of it written), by its sha256, read back whole"));
    Ok(())
}

/// `n` sectors of the eMMC from `to` on made zeros, each piece read back.
fn blank(run: &mut Run, what: &str, to: u64, n: u64, b: &mut Bufs) -> R<()> {
    for w in b.data.iter_mut() {
        *w = 0;
    }
    let mut at = 0u64;
    while at < n {
        let k = (n - at).min((DATA_WORDS / 128) as u64) as usize;
        lay_down(to + at, &b.data[..k * 128], b.back)?;
        at += k as u64;
        run.step(gib(gib(Line::new().s(what).s(", emptied: "), at).s(" of "), n).s(" GiB"))?;
    }
    Ok(())
}

/// The first bytes ever written to this eMMC by HOM3OS, at the last place
/// HOM3 will fill: 8 MiB of a pattern no other place holds, read back.
fn first_write(run: &mut Run, lba: u64, b: &mut Bufs) -> R<()> {
    for (i, w) in b.data.iter_mut().enumerate() {
        *w = (i as u32).wrapping_mul(0x9E37_79B9) ^ (lba as u32).rotate_left(7) ^ (i as u32 >> 9);
    }
    let n = (DATA_WORDS / 128) as u64;
    let t0 = time::cntpct();
    emmc::write_sectors(lba, b.data)?;
    let us = time::us_since(t0).max(1);
    emmc::read_sectors(lba, b.back)?;
    if b.data != b.back {
        return Err("the first bytes written on the eMMC do not read back as written: nothing of what starts the module was touched");
    }
    run.say(Line::new().s("writing works: 8 MiB written and read back in ").s(emmc::mode_name()).s(", written at ").d(n * 512 / us).s(" MB/s"));
    Ok(())
}

/// HOM3's boot partition on the eMMC made its own: its place in its boot
/// sector, and the startup menu for a start from the eMMC (the card's stays
/// beside it as ok3588c.conf.card).
fn own_menu(run: &mut Run, p: Part, b: &mut Bufs) -> R<()> {
    use crate::fatw::Disk;
    let mut d = p;
    let bad = "HOM3's boot partition on the eMMC could not be made its own";
    // BPB_HiddSec, the partition's first sector, in its boot sector (and in
    // the second one FAT32 keeps)
    let mut s = [0u32; 128];
    let mut at = 0u64;
    loop {
        if !d.read(p.first + at, 1, &mut s) {
            return Err(bad);
        }
        let t = fatw::bytes_mut(&mut s);
        if t[510..512] != [0x55, 0xAA] {
            return Err("the card's boot partition has no FAT boot sector: nothing that starts the module was touched");
        }
        let second = if t[22] == 0 && t[23] == 0 { u16::from_le_bytes([t[50], t[51]]) as u64 } else { 0 };
        put32(t, 28, p.first as u32);
        if !d.write(p.first + at, 1, &mut s) {
            return Err(bad);
        }
        if at != 0 || second == 0 {
            break;
        }
        at = second;
    }
    let mut fs = Fs::open(p, p.first, p.last + 1 - p.first, b.ewin, b.edir).map_err(|_| "HOM3's boot partition on the eMMC is not a FAT volume HOM3OS writes")?;
    update::set_stamp(&mut fs);
    let root = fs.root();
    let ext = match fs.find(root, b"extlinux")? {
        Some(e) if e.dir => Dir::Chain(e.first),
        _ => return Err("the card has no startup menu for this board (extlinux): nothing that starts the module was touched"),
    };
    let old = match fs.find(ext, b"ok3588c.conf")? {
        Some(e) if !e.dir && e.size <= 16384 => e,
        _ => return Err("the card has no startup menu for this board (extlinux/ok3588c.conf): nothing that starts the module was touched"),
    };
    let (src, new) = fatw::bytes_mut(b.text).split_at_mut(32768);
    let sn = update::read_small(&mut fs, old.first, old.size, b.data, src)?;
    // its length first (the place it will lie at takes as many digits anywhere),
    // then a chain for it, then its words for that very place
    let n = menu_for_emmc(&src[..sn], 0, new)?;
    if n as u64 > fs.cluster_bytes() {
        return Err("the startup menu does not fit one cluster of HOM3's boot partition");
    }
    let first = fs.write_new(n as u64, b.data, &mut |_, w, k| {
        for x in fatw::bytes_mut(w)[..k].iter_mut() {
            *x = b' ';
        }
        Ok(())
    })?;
    let at = fs.sector_of(first);
    let r = (|| -> R<()> {
        if menu_for_emmc(&src[..sn], at, new)? != n {
            return Err(bad);
        }
        let secs = n.div_ceil(512);
        for w in b.data[..secs * 128].iter_mut() {
            *w = 0;
        }
        fatw::bytes_mut(b.data)[..n].copy_from_slice(&new[..n]);
        if !d.write(at, secs, &mut b.data[..secs * 128]) || update::hash_chain(&mut fs, first, n as u64, true, b.data)? != sha256::digest(&new[..n]) {
            return Err("the eMMC's startup menu did not read back as written: nothing that starts the module was touched");
        }
        let kept = fs.add(ext, b"ok3588c.conf.card", 0, 0, fatw::ATTR_FILE)?;
        fs.point(old.at, first, n as u32)?;
        fs.point(kept.at, old.first, old.size)
    })();
    if let Err(e) = r {
        return Err(e);
    }
    fs.finish()?;
    run.say(Line::new().s("HOM3BOOT: its startup menu is the eMMC's now (the card's beside it: extlinux/ok3588c.conf.card)"));
    Ok(())
}

/// Sectors written at `lba`, read back and compared.
fn put_back(lba: u64, from: &[u32], back: &mut [u32], bad: &'static str) -> R<()> {
    emmc::write_sectors(lba, from)?;
    emmc::read_sectors(lba, &mut back[..from.len()])?;
    if from != &back[..from.len()] {
        return Err(bad);
    }
    Ok(())
}

/// What an install would do, said; its plan, what it takes from the card, and
/// the table it starts from in `tab`.
struct Look {
    plan: Plan,
    from: [(u64, u64); 4],
    like: [[u8; 128]; 4],
    store: u64,
    /// the module starts HOM3 already
    there: bool,
}
fn look(run: &mut Run, c: Option<&Card>, f: &Facts, id: &[u8; 8], b: &mut Bufs) -> R<Look> {
    run.step(Line::new().s("reading the module's partition table"))?;
    run.say(Line::new().s("the module: \"").s(core::str::from_utf8(&f.name).unwrap_or("?").trim_end()).s("\", ").size(f.sectors * 512).s(", ").d(f.sectors).s(" sectors; its id here: ").b(id));
    let mut s = [0u32; 128];
    dev_read(f, 0, &mut s)?;
    {
        let t = fatw::bytes(&s);
        if t[510..512] != [0x55, 0xAA] || !(0..4).any(|k| t[446 + 16 * k + 4] == 0xEE) {
            return Err("the module's first sector is not the one a partition table goes with: not a table HOM3OS knows; nothing was changed");
        }
    }
    let first = table(f, b.tab)?;
    if !first {
        run.say(Line::new().s("the partition table's first copy does not check out (a write cut short); its second does, and is used"));
    }
    let mut hom3 = 0;
    let mut l = Line::new().s("its partitions:");
    let mut on = 0;
    for e in fatw::bytes(b.tab)[512..].chunks_exact(128).filter(|e| used(e)) {
        l = name_of(e, l.s(" ")).s(" ").d(le64(e, 32)).s("-").d(le64(e, 40));
        hom3 += vault::ON_EMMC.iter().filter(|n| named(e, n)).count();
        on += 1;
        if on % 4 == 0 {
            run.say(l);
            l = Line::new().s("  ");
        }
    }
    if on % 4 != 0 {
        run.say(l);
    }
    let (one, ours) = fit_at(f, emmc::LOADER_LBA, b.data)?;
    let (two, too) = fit_at(f, emmc::LOADER_LBA + LOADER_ROOM, b.data)?;
    let there = hom3 == 4 && ours;
    run.say(Line::new().s("its first stage starts the loader at sector 16384: ").s(if ours { "HOM3's is there" } else if one { "its maker's is there" } else { "NO loader is there" }).s(if too { "; in the second place, 20480: HOM3's too" } else if two { "; in the second place, 20480: the maker's" } else { "; no second one at 20480" }));
    slots(run, f, b)?;
    if !one && !two {
        return Err("no loader is where the module's first stage looks for one: not a module HOM3OS knows; nothing was changed");
    }
    let (from, like, store) = match c {
        Some(c) => {
            let (from, like) = on_card(c, b)?;
            (from, like, store_used(c, from[1].1)?)
        }
        // no disk at this start: HOM3 new, from the stick's files
        None => {
            let (mut from, mut like) = ([(0u64, 0u64); 4], [[0u8; 128]; 4]);
            for k in 0..4 {
                from[k].1 = NEW[k];
                like[k][..16].copy_from_slice(&KINDS[k].0);
                put64(&mut like[k], 48, KINDS[k].1);
            }
            (from, like, 0)
        }
    };
    let need = [from[0].1, from[1].1, from[2].1, from[3].1];
    let ents = &mut fatw::bytes_mut(b.tab)[512..];
    if !loader_ok(ents, 2 * LOADER_ROOM) {
        return Err("the partition at sector 16384 is not the loader's (uboot, 4 MiB or more): not a table HOM3OS knows; nothing was changed");
    }
    let plan = plan(ents, f.sectors, &need)?;
    let mut l = Line::new().s(if hom3 == 4 { "HOM3 is on it already, at:" } else { "HOM3 goes to:" });
    for k in 0..4 {
        l = l.s(" ").b(vault::ON_EMMC[k]).s(" ").d(plan.to[k].0).s("-").d(plan.to[k].1);
    }
    run.say(l);
    let g = &fatw::bytes(b.tab)[512 + plan.gives * 128..][..128];
    let l = name_of(g, gib(Line::new().s("that is "), need.iter().sum::<u64>()).s(" GiB at the end of its last partition, ")).s(", which keeps ");
    run.say(gib(l, plan.to[0].0 - le64(g, 32)).s(" GiB"));
    if hom3 != 4 && named(g, LINUX) {
        run.say(Line::new().s("rootfs is its maker's Linux: cut short, it does not run from the module after `emmc install`"));
        run.say(Line::new().s(if c.is_some() { "all of it is in the module's copy on the stick; `emmc restore` puts it back" } else { "all of it is in the module's copy on the stick" }));
    }
    if hom3 != 4 && c.is_none() {
        // (the loader that read HOM3OS from the stick for this start is the
        // maker's: after the install HOM3's stands in both its places)
        run.say(Line::new().s("no card at this start: after `emmc install` the way back is the chip's own USB loader and a PC, with the image a PC makes of the copy"));
    }
    if there {
        run.say(Line::new().s("the module starts HOM3 already, with files of its own by now"));
        run.say(Line::new().s("to bring HOM3OS up to date there: start it from the eMMC, stick in, type `update`"));
        if !too {
            run.say(Line::new().s("`emmc loader` puts HOM3's boot loader in the second place too"));
        }
    }
    Ok(Look { plan, from, like, store, there })
}

/// The first stage's own record of which loader slot to start, said (it
/// starts slot a when there is none; nothing here writes it).
fn slots(run: &mut Run, f: &Facts, b: &mut Bufs) -> R<()> {
    let at = match fatw::bytes(b.tab)[512..].chunks_exact(128).find(|e| used(e) && named(e, b"misc")) {
        Some(e) => le64(e, 32) + 4, // 2 KiB into the partition
        None => {
            run.say(Line::new().s("its first stage's slot record: no misc partition"));
            return Ok(());
        }
    };
    dev_read(f, at, &mut b.data[..128])?;
    let t = fatw::bytes(b.data);
    let l = Line::new().s("its first stage's slot record: ");
    if t[..4] == *b"\0AB0" {
        run.say(l.s("slot a priority ").d(t[8] as u64).s(", tries ").d(t[9] as u64).s(", successful ").d(t[10] as u64).s("; slot b priority ").d(t[12] as u64).s(", tries ").d(t[13] as u64).s(", successful ").d(t[14] as u64));
    } else {
        run.say(l.s("none written (it starts slot a)"));
    }
    Ok(())
}

fn install(run: &mut Run, c: Option<&Card>, vault_lba: u64, f: &Facts, id: &[u8; 8], b: &mut Bufs, over: bool) -> R<()> {
    let (mut st, _) = open_stick(b)?;
    let k = kept(&mut st, f, id, b)?.ok_or("there is no whole copy of this module on the stick yet: type `emmc copy` first; nothing was changed")?;
    run.say(Line::new().s("the module's copy is on the stick: ").b(k.name.bytes()).s(" (").d(k.pieces).s(" MiB)"));
    if unsafe { core::ptr::read_volatile(core::ptr::addr_of!(PROVEN)) } != *id {
        prove_copy(run, &mut st, &k, b)?;
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(PROVEN), *id) };
    }
    let (ln, _) = loader(&mut st, b)?;
    run.say(Line::new().s("HOM3's boot loader for the eMMC is on the stick (").d(ln as u64).s(" bytes)"));
    let w = look(run, c, f, id, b)?;
    if c.is_some() && vault_lba != w.from[2].0 {
        return Err("HOM3OS does not live in this card's hom3os partition: nothing was changed");
    }
    if w.there && !over {
        return Err(match c {
            Some(_) => "HOM3 is on the module already: nothing was changed. `emmc install over` puts this card's HOM3 over it; what was saved there since is then gone (its own `backup` first)",
            None => "HOM3 is on the module already: nothing was changed. `emmc install over` puts a new HOM3 over it; its PIN and what was saved there are then gone (its own `backup` first)",
        });
    }
    // HOM3's parts on the stick, before anything is written
    let parts = match c {
        Some(_) => None,
        None => Some(on_stick(&mut st, b)?),
    };
    // the card is this run's alone from here (the app reads and writes it)
    if c.is_some() {
        run.step(Line::new().s("ending the app"))?;
        run.ended = true;
        update::end_app().map_err(|_| "the app had not ended after 20 s: nothing was changed")?;
    }
    let to = w.plan.to;
    emmc::open_for_writing(&[(to[0].0, to[3].1 + 1)]);
    first_write(run, to[3].0, b)?;
    let boot = Part { first: to[0].0, last: to[0].1 };
    if let Some(c) = c {
        carry(run, c, "HOM3BOOT", w.from[0].0, to[0].0, w.from[0].1, b)?;
        own_menu(run, boot, b)?;
        carry(run, c, "hom3store", w.from[1].0, to[1].0, w.store, b)?;
        carry(run, c, "hom3os", w.from[2].0, to[2].0, w.from[2].1, b)?;
        carry(run, c, "hom3linux", w.from[3].0, to[3].0, w.from[3].1, b)?;
    } else if let Some([front, store]) = parts {
        pour(run, &mut st, "HOM3BOOT", &front, to[0].0, b)?;
        own_menu(run, boot, b)?;
        pour(run, &mut st, "hom3store", &store, to[1].0, b)?;
        blank(run, "hom3os", to[2].0, NEW[2], b)?;
        // (the first write above lies in it, and where it begins nothing may
        // be left that looks like a file system)
        blank(run, "hom3linux", to[3].0, (DATA_WORDS / 128) as u64, b)?;
        run.say(Line::new().s("hom3os: empty (HOM3OS asks for a new PIN); hom3linux: its room kept, HOM3 Linux is not on it"));
    }
    // the table: planned in `tab` (HOM3's own entries of an install before are
    // out of it), its second copy first
    run.step(Line::new().s("the partition table"))?;
    let mut ids = [[0u8; 16]; 4];
    for (i, x) in ids.iter_mut().enumerate() {
        let mut h = Sha256::new();
        for v in f.cid.iter() {
            h.update(&v.to_le_bytes());
        }
        h.update(vault::ON_EMMC[i]);
        x.copy_from_slice(&h.finish()[..16]);
        x[7] = (x[7] & 0x0F) | 0x40;
        x[8] = (x[8] & 0x3F) | 0x80;
    }
    lay(fatw::bytes_mut(b.tab), &w.plan, f.sectors, &w.like, &ids);
    emmc::open_for_writing(&[(1, emmc::TABLE_END), (f.sectors - TABLE_SECS, f.sectors)]);
    {
        let t = &mut b.data[..TABLE_SECS as usize * 128];
        let (h, ents) = b.tab.split_at(128);
        t[..32 * 128].copy_from_slice(ents);
        t[32 * 128..].copy_from_slice(h);
        let tb = fatw::bytes_mut(t);
        let (te, th) = tb.split_at_mut(32 * 512);
        seal(th, te, f.sectors - 1, f.sectors);
        put_back(f.sectors - TABLE_SECS, t, b.back, "the partition table's second copy does not read back as written: its first is untouched, the module starts its maker's loader")?;
    }
    put_back(1, b.tab, b.back, "the partition table's first copy does not read back as written; its second is whole and the module's first stage uses it: type `emmc install` again")?;
    run.say(Line::new().s("the partition table names HOM3's four partitions, both copies read back"));
    // last, the loader, the second place first: the maker's own in the first
    // starts the module meanwhile; then the first, HOM3's in the second
    // starting it. From the first place's end on the module starts HOM3
    run.step(Line::new().s("the boot loader"))?;
    let (ln, _) = loader(&mut st, b)?;
    let secs = ln.div_ceil(512);
    emmc::open_for_writing(&[(emmc::LOADER_LBA, emmc::LOADER_LBA + 2 * LOADER_ROOM)]);
    put_loader(PLACES[0], b.data, secs, b.back, "the boot loader does not read back as written in its second place: type `emmc install` again (or `emmc restore`); the module still starts its maker's loader")?;
    put_loader(PLACES[1], b.data, secs, b.back, "the boot loader does not read back as written in its first place: type `emmc install` again (or `emmc restore`); the module starts HOM3's in the second place, the card starts as ever")?;
    emmc::open_for_writing(&[]);
    run.say(Line::new().s("HOM3's boot loader is in both places the module's first stage looks, sectors 16384 and 20480, read back"));
    if c.is_some() {
        run.say(Line::new().s("done: HOM3 is on the module's eMMC. Type `shutdown`, take the card out, switch on: HOM3OS starts from the eMMC"));
        run.say(Line::new().s("with the card in the slot the module starts the card, as before"));
    } else {
        run.say(Line::new().s("done: HOM3 is on the module's eMMC. Type `shutdown`, take the power away and give it back: HOM3OS starts from the eMMC"));
    }
    Ok(())
}

// ---------------------------------------------------------------- emmc restore
fn restore(run: &mut Run, f: &Facts, id: &[u8; 8], b: &mut Bufs) -> R<()> {
    let (mut st, _) = open_stick(b)?;
    let k = kept(&mut st, f, id, b)?.ok_or("there is no whole copy of this module on the stick: nothing was changed")?;
    run.say(Line::new().s("the module's copy is on the stick: ").b(k.name.bytes()).s(" (").d(k.pieces).s(" MiB)"));
    if unsafe { core::ptr::read_volatile(core::ptr::addr_of!(PROVEN)) } != *id {
        prove_copy(run, &mut st, &k, b)?;
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(PROVEN), *id) };
    }
    run.say(Line::new().s("putting the module back as the copy has it: what differs is written, the rest left"));
    emmc::open_for_writing(&[(0, emmc::TABLE_END), (emmc::LOADER_LBA, f.sectors)]);
    let t0 = time::cntpct();
    let total = f.sectors.div_ceil(PIECE);
    let (mut fi, mut wrote, mut told) = (0u64, 0u64, false);
    let mut r: Option<fatw::Reader> = None;
    for p in 0..total {
        // the piece as the copy has it: the next one of its files, or zeros
        let d = &mut b.data[..PIECE_WORDS];
        if marked(b.marks, p) {
            if r.as_ref().map_or(true, |r| r.left == 0) {
                let e = st.find(k.dir, file(fi).bytes())?.ok_or("a file of the copy is not on the stick any more: type `emmc restore` again with it in")?;
                r = Some(st.reader(e.first, e.size as u64));
                fi += 1;
            }
            let got = match r.as_mut() {
                Some(r) => st.read_next(r, d)?,
                None => 0,
            };
            if got != PIECE_WORDS * 4 {
                return Err("a file of the copy ended early: type `emmc restore` again");
            }
        } else {
            for w in d.iter_mut() {
                *w = 0;
            }
        }
        let have = (f.sectors - p * PIECE).min(PIECE) as usize * 128;
        let now = &mut b.back[..have];
        emmc::read_sectors(p * PIECE, now)?;
        let d = &b.data[..have];
        if d != now {
            // the module's first stage lies between the table and the loader:
            // never written, and never changed by HOM3OS
            let lba = p * PIECE;
            let cut = |s: u64| (s.saturating_sub(lba) as usize * 128).min(have);
            let (a, z) = (cut(emmc::TABLE_END), cut(emmc::LOADER_LBA));
            if lba < emmc::LOADER_LBA && d[a..z] != now[a..z] && !told {
                told = true;
                run.say(Line::new().s("the module's first stage is not what the copy holds: it is left as it is (HOM3OS never writes it)"));
            }
            for (x, y) in [(0, a), (z, have)] {
                if y > x && d[x..y] != b.back[x..y] {
                    let at = lba + x as u64 / 128;
                    emmc::write_sectors(at, &d[x..y])?;
                    emmc::read_sectors(at, &mut b.back[x..y])?;
                    if d[x..y] != b.back[x..y] {
                        return Err("what was put back does not read back as written: type `emmc restore` again");
                    }
                    wrote += (y - x) as u64 / 128;
                }
            }
        }
        let l = gib(gib(Line::new().s("putting the module back: "), (p + 1) * PIECE).s(" of "), f.sectors).s(" GiB");
        run.step(l)?;
        if (p + 1) % TELL == 0 && p + 1 < total {
            run.say(l);
        }
    }
    run.say(pace(Line::new().s("done: the module's eMMC is as the copy has it, compared whole"), f.sectors, t0).s("; ").d(wrote.div_ceil(2048)).s(" MiB written back"));
    Ok(())
}

// ---------------------------------------------------------------- the way in
/// `emmc check`, `emmc copy`, `emmc install` (`over`), `emmc loader`,
/// `emmc restore`.
pub fn run(card: Option<&Card>, vault_lba: u64, what: u8, show: &mut dyn FnMut(&str) -> bool) {
    let mut run = Run {
        who: match what {
            CHECK => "emmc check",
            COPY => "emmc copy",
            RESTORE => "emmc restore",
            LOADER => "emmc loader",
            _ => "emmc install",
        },
        show,
        ended: false,
    };
    let r = (|| -> R<()> {
        let f = if what == LOADER { emmc::ready_or_disk()? } else { emmc::ready()? };
        if hv::running() || hv::loading() {
            return Err("HOM3 Linux runs inside HOM3OS: stop it first (BOOT > Stop HOM3 Linux inside HOM3OS)");
        }
        overlay::hold(30_000)?;
        let r = held(&mut run, card, vault_lba, what, &f);
        // (as the disk of this start it goes on: HOM3's partitions stay open)
        if !emmc::is_disk() {
            emmc::done();
        }
        overlay::release();
        r
    })();
    if let Err(e) = r {
        puts(run.who);
        puts(": STOP: ");
        puts(e);
        puts("\n");
        if run.ended {
            run.say(Line::new().s("HOM3's app was ended for this: `reboot` brings it back"));
        }
    }
}

fn held(run: &mut Run, c: Option<&Card>, vault_lba: u64, what: u8, f: &Facts) -> R<()> {
    // the save first: it stages into the same RAM the buffers below are cut from
    if let (Some(c), INSTALL | OVER, false) = (c, what, overlay::dropped()) {
        run.step(Line::new().s("saving your files first"))?;
        overlay::save_held(c, vault_lba, false)?;
    }
    let id = id_of(&f.cid);
    let mut b = bufs();
    let r = match what {
        CHECK => check(run, c, f, &id, &mut b),
        COPY => copy(run, f, &id, &mut b),
        RESTORE => restore(run, f, &id, &mut b),
        LOADER => both_places(run, c, f, &id, &mut b),
        _ => install(run, c, vault_lba, f, &id, &mut b, what == OVER),
    };
    if let Ok((dev, _, _)) = update::find_stick() {
        media::written(dev);
    }
    r
}

/// All there is to say in one go: a module HOM3OS does not know is the last
/// line, after what the stick holds.
fn check(run: &mut Run, c: Option<&Card>, f: &Facts, id: &[u8; 8], b: &mut Bufs) -> R<()> {
    let seen = look(run, c, f, id, b).map(|_| ());
    match open_stick(b) {
        Ok((mut st, _)) => {
            match kept(&mut st, f, id, b) {
                Ok(Some(k)) => run.say(Line::new().s("its copy is on the stick: ").b(k.name.bytes()).s(" (").d(k.pieces).s(" MiB)")),
                Ok(None) => run.say(Line::new().s("no whole copy of it is on the stick yet: `emmc copy` makes one")),
                Err(e) => run.say(Line::new().s(e)),
            }
            match loader(&mut st, b) {
                Ok((n, _)) => run.say(Line::new().s("HOM3's boot loader for the eMMC is on the stick (").d(n as u64).s(" bytes)")),
                Err(e) => run.say(Line::new().s(e)),
            }
            if c.is_none() {
                match on_stick(&mut st, b) {
                    Ok([front, store]) => run.say(Line::new().s("no card at this start: HOM3 comes new from the stick, HOM3OS ").size(front.size).s(", the program store ").size(store.size).s("; HOM3 Linux is not part of it")),
                    Err(e) => run.say(Line::new().s(e)),
                }
            }
        }
        Err(e) => run.say(Line::new().s(e)),
    }
    run.say(Line::new().s("nothing was written"));
    seen
}
