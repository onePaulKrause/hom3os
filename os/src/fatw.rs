//! FAT16 and FAT32 written in place, for HOM3OS's own update from a USB
//! stick (update.rs): the card's boot partition takes the new HOM3OS and
//! HOM3's tree, the stick takes the card's old program store and backups.
//!
//! Only what that needs, each step in an order that leaves the volume sound
//! wherever the power goes:
//!   a new file: its data into free clusters, then their chain in every FAT,
//!     then its name (the long-name pieces before the short entry that makes
//!     it a file). A cut before the name leaves clusters that no name owns
//!     (fsck.fat -a gives them back); nothing else is touched.
//!   a file's new contents (update.rs): a new chain as above, named nowhere
//!     and read back through the FAT; an empty file of a new name made for
//!     the old contents; the file's own short entry pointed at the new chain
//!     (one sector's write); the new name pointed at the old chain (one more).
//!     A cut between the two leaves the old chain owned by no name and the
//!     file whole, old or new. Two names never share a chain.
//!   a folder: a zeroed cluster with its dot entries, chained, then named.
//! Never written: a boot sector, an existing file's data, an existing
//! chain's links. Clusters are given back only of a chain this session made
//! (a write that did not read back, a step after it that failed).
//!
//! Sources: Microsoft's "FAT32 File System Specification" (fatgen103, 1.03):
//! the BPB and the FAT type by cluster count; FAT entry values (0 free, end
//! of chain at 0xFFF8 / 0x0FFFFFF8 and up, a FAT32 entry's top four bits
//! kept as they are); BPB_ExtFlags (mirroring) and BPB_FSInfo; FSInfo's
//! signatures, free count and next-free hint; directory entries (attributes,
//! 0xE5 free, 0x00 the end, the first cluster's high and low words, dates
//! and times); long names (ordinals with 0x40 on the last, 13 UCS-2
//! characters an entry, 0x0000 then 0xFFFF after the name, the short name's
//! checksum); the basis-name and numeric-tail algorithm for short names.
//! Every sector here is 512 bytes; a buffer of n sectors is n * 128 words,
//! bytes in the order the disks hand them over (little-endian words).

pub const SECTOR: usize = 512;
/// A long name's most characters (and its most entries: 20 of 13).
pub const NAME_MAX: usize = 255;
const LFN_MAX: usize = 20;
/// The FAT window's most sectors (one dirty bit each in a u64).
pub const WIN_MAX: usize = 64;

pub type R<T> = Result<T, &'static str>;

/// Where the sectors are. Both take at most 256 sectors at a time; a buffer
/// holds n * 128 words. `write` takes its buffer mutably only because the
/// USB transport's does; nothing in it is changed.
pub trait Disk {
    fn read(&mut self, lba: u64, n: usize, buf: &mut [u32]) -> bool;
    fn write(&mut self, lba: u64, n: usize, buf: &mut [u32]) -> bool;
}

fn by(b: &[u32], i: usize) -> u8 {
    (b[i / 4] >> ((i % 4) * 8)) as u8
}
fn set_by(b: &mut [u32], i: usize, v: u8) {
    let s = (i % 4) * 8;
    b[i / 4] = (b[i / 4] & !(0xFF << s)) | ((v as u32) << s);
}
fn le16(b: &[u32], i: usize) -> u32 {
    by(b, i) as u32 | ((by(b, i + 1) as u32) << 8)
}
fn le32(b: &[u32], i: usize) -> u32 {
    le16(b, i) | (le16(b, i + 2) << 16)
}
fn put16(b: &mut [u32], i: usize, v: u32) {
    set_by(b, i, v as u8);
    set_by(b, i + 1, (v >> 8) as u8);
}
fn put32(b: &mut [u32], i: usize, v: u32) {
    put16(b, i, v & 0xFFFF);
    put16(b, i + 2, v >> 16);
}

/// The bytes of a word buffer, in the order the disks hand them over.
pub fn bytes(b: &[u32]) -> &[u8] {
    unsafe { core::slice::from_raw_parts(b.as_ptr() as *const u8, b.len() * 4) }
}
pub fn bytes_mut(b: &mut [u32]) -> &mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u8, b.len() * 4) }
}

/// A folder: the FAT16 root (a fixed area) or a chain of clusters (FAT32's
/// root among them).
#[derive(Clone, Copy, PartialEq)]
pub enum Dir {
    Root16,
    Chain(u32),
}

/// A directory entry's place: its sector (from the volume's start) and byte.
#[derive(Clone, Copy, PartialEq)]
pub struct At {
    pub lba: u64,
    pub off: usize,
}
const NO_AT: At = At { lba: 0, off: 0 };

/// A file or folder found by name.
#[derive(Clone, Copy)]
pub struct Ent {
    pub first: u32,
    pub size: u32,
    pub dir: bool,
    /// its short entry
    pub at: At,
    /// its long-name entries (in the folder's order) then its short entry
    set: [At; LFN_MAX + 1],
    set_n: usize,
}

#[derive(Clone, Copy)]
struct Vol {
    spc: u32,
    fat_lba: u64,
    fat_sz: u64,
    nfats: u32,
    /// every FAT written (BPB_ExtFlags bit 7 clear), else `active` alone
    mirror: bool,
    active: u32,
    root_lba: u64,
    root_secs: u64,
    root_clus: u32,
    data_lba: u64,
    clusters: u32,
    fat32: bool,
    fsinfo: u64,
}

/// One volume, open for a session of reads and writes. `win` is the FAT's
/// window (whole sectors, at most WIN_MAX), `dbuf` one sector for folders.
pub struct Fs<'a, D: Disk> {
    d: D,
    base: u64,
    v: Vol,
    win: &'a mut [u32],
    win_at: u64,
    win_n: usize,
    dirty: u64,
    dbuf: &'a mut [u32],
    dbuf_at: u64,
    /// where the search for free clusters starts (FSInfo's hint) and has got to
    start: u32,
    cur: u32,
    wrapped: bool,
    /// clusters taken and given back this session (FSInfo's count at the end)
    pub taken: u32,
    pub given: u32,
    last_taken: u32,
    /// the date and time new and changed entries carry (FAT's encodings)
    date: u16,
    time: u16,
}

pub const ATTR_DIR: u8 = 0x10;
pub const ATTR_FILE: u8 = 0x20;
const ATTR_LFN: u8 = 0x0F;
const ATTR_LABEL: u8 = 0x08;

/// The FAT encodings of a date and time (from 1980 on; two-second steps).
pub fn fat_stamp(y: u32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> (u16, u16) {
    let y = y.clamp(1980, 2107) - 1980;
    (((y << 9) | (mo.clamp(1, 12) << 5) | d.clamp(1, 31)) as u16, ((h.min(23) << 11) | (mi.min(59) << 5) | (s.min(59) / 2)) as u16)
}

/// The short name's checksum each long-name entry carries.
pub fn lfn_sum(s: &[u8; 11]) -> u8 {
    let mut sum = 0u8;
    for &c in s.iter() {
        sum = ((sum & 1) << 7).wrapping_add(sum >> 1).wrapping_add(c);
    }
    sum
}

/// A character a short name may hold as it is.
fn short_ok(c: u8) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || b"$%'-_@~`!(){}^#&".contains(&c) || c >= 0x80
}

/// A name HOM3OS gives a file: printable ASCII, none of " * / : < > ? \ |,
/// not ending in a space or a period, at most 255 characters.
pub fn name_ok(n: &[u8]) -> bool {
    !n.is_empty()
        && n.len() <= NAME_MAX
        && n.iter().all(|&c| (0x20..0x7F).contains(&c) && !b"\"*/:<>?\\|".contains(&c))
        && n[n.len() - 1] != b' '
        && n[n.len() - 1] != b'.'
        && n != b"."
        && n != b".."
}

/// fatgen103's basis name for a long name (upper case, spaces and leading
/// periods gone, the primary part up to the first period, the extension
/// from the last), and whether the name needs a numeric tail: it is not an
/// 8.3 name as it stands (case aside).
pub fn basis(name: &[u8]) -> ([u8; 11], bool) {
    let mut out = [b' '; 11];
    let mut tail = false;
    let mut t = [0u8; NAME_MAX];
    let mut tn = 0usize;
    for &c in name.iter().take(NAME_MAX) {
        if c == b' ' {
            tail = true;
            continue;
        }
        t[tn] = c.to_ascii_uppercase();
        tn += 1;
    }
    let mut s = 0usize;
    while s < tn && t[s] == b'.' {
        s += 1;
        tail = true;
    }
    let body = &t[s..tn];
    let dots = body.iter().filter(|&&c| c == b'.').count();
    if dots > 1 {
        tail = true;
    }
    let mut bn = 0usize;
    for &c in body.iter() {
        if c == b'.' {
            break;
        }
        if bn == 8 {
            tail = true;
            break;
        }
        out[bn] = if short_ok(c) { c } else { tail = true; b'_' };
        bn += 1;
    }
    if bn == 0 {
        out[0] = b'_';
        tail = true;
    }
    if let Some(p) = body.iter().rposition(|&c| c == b'.') {
        let ext = &body[p + 1..];
        if ext.len() > 3 {
            tail = true;
        }
        for (k, &c) in ext.iter().take(3).enumerate() {
            out[8 + k] = if short_ok(c) { c } else { tail = true; b'_' };
        }
    }
    (out, tail)
}

/// The basis with the numeric tail ~n (1..=999999), the primary part cut
/// to make room for it.
pub fn with_tail(b: &[u8; 11], n: u32) -> [u8; 11] {
    let mut d = [0u8; 7];
    let mut k = 0usize;
    let mut v = n;
    loop {
        d[k] = b'0' + (v % 10) as u8;
        v /= 10;
        k += 1;
        if v == 0 || k == 6 {
            break;
        }
    }
    let mut prim = 0usize;
    while prim < 8 && b[prim] != b' ' {
        prim += 1;
    }
    let keep = prim.min(8 - (k + 1));
    let mut out = [b' '; 11];
    out[..keep].copy_from_slice(&b[..keep]);
    out[keep] = b'~';
    for j in 0..k {
        out[keep + 1 + j] = d[k - 1 - j];
    }
    out[8..11].copy_from_slice(&b[8..11]);
    out
}

/// The short name as people see it: "NAME.EXT", upper case, into `out`.
fn short_text(s: &[u8; 11], out: &mut [u8; 12]) -> usize {
    let mut n = 0usize;
    for k in 0..8 {
        if s[k] != b' ' {
            out[n] = if k == 0 && s[0] == 0x05 { 0xE5 } else { s[k] };
            n += 1;
        }
    }
    if s[8] != b' ' {
        out[n] = b'.';
        n += 1;
        for k in 8..11 {
            if s[k] != b' ' {
                out[n] = s[k];
                n += 1;
            }
        }
    }
    n
}

fn eq_nocase(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
}

/// A long name being put together from its entries, last piece first.
struct Lfn {
    chars: [u16; LFN_MAX * 13],
    want: u8,
    next: u8,
    sum: u8,
    ok: bool,
    at: [At; LFN_MAX],
    n: usize,
}

impl Lfn {
    const fn new() -> Lfn {
        Lfn { chars: [0; LFN_MAX * 13], want: 0, next: 0, sum: 0, ok: false, at: [NO_AT; LFN_MAX], n: 0 }
    }
    fn reset(&mut self) {
        self.ok = false;
        self.n = 0;
    }
    /// A long-name entry at `at`.
    fn piece(&mut self, e: &[u8; 32], at: At) {
        let seq = e[0] & 0x1F;
        if e[0] & 0x40 != 0 {
            self.reset();
            if seq == 0 || seq as usize > LFN_MAX {
                return;
            }
            self.want = seq;
            self.next = seq;
            self.sum = e[13];
            self.ok = true;
        }
        if !self.ok || seq != self.next || e[13] != self.sum || e[12] != 0 || e[26] != 0 || e[27] != 0 {
            self.ok = false;
            return;
        }
        let offs = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        let base = (seq as usize - 1) * 13;
        for (k, o) in offs.iter().enumerate() {
            self.chars[base + k] = e[*o] as u16 | ((e[*o + 1] as u16) << 8);
        }
        self.at[self.n] = at;
        self.n += 1;
        self.next -= 1;
    }
    /// The long name for the short entry `s` that follows, if it is whole and
    /// its checksum is that short name's: its length in `chars`.
    fn name_for(&self, s: &[u8; 11]) -> Option<usize> {
        if !self.ok || self.next != 0 || self.sum != lfn_sum(s) {
            return None;
        }
        let total = self.want as usize * 13;
        let mut n = 0usize;
        while n < total && self.chars[n] != 0 {
            n += 1;
        }
        Some(n)
    }
    fn matches(&self, len: usize, want: &[u8]) -> bool {
        len == want.len() && (0..len).all(|k| self.chars[k] < 0x80 && (self.chars[k] as u8).to_ascii_lowercase() == want[k].to_ascii_lowercase())
    }
}

/// What a scan of a folder learns for a name: the entry if it is there, a
/// run of free slots for a new entry set (inside one sector, so that one
/// write makes the whole set: never a long name without its short entry),
/// where the folder's end marker is, the short names a tail must avoid.
struct Scan<'n> {
    want: &'n [u8],
    found: Option<Ent>,
    need: usize,
    run: [At; 16],
    run_n: usize,
    have_run: bool,
    /// the first 0x00 slot (the folder's end), and the sector after its own
    end: Option<At>,
    after_end: Option<u64>,
    bad_after_end: bool,
    basis: [u8; 11],
    basis_taken: bool,
    /// tails ~1..~1023 already used for this basis (a bit each)
    tails: [u64; 16],
    lfn: Lfn,
}

impl<'n> Scan<'n> {
    fn new(want: &'n [u8], need: usize) -> Scan<'n> {
        let (b, _) = basis(want);
        Scan { want, found: None, need, run: [NO_AT; 16], run_n: 0, have_run: false, end: None, after_end: None, bad_after_end: false, basis: b, basis_taken: false, tails: [0; 16], lfn: Lfn::new() }
    }

    /// A free slot: the run goes on inside its sector, else starts again here.
    fn free_slot(&mut self, at: At) {
        if self.have_run || self.need == 0 || self.need > 16 {
            return;
        }
        if self.run_n > 0 && self.run[0].lba != at.lba {
            self.run_n = 0;
        }
        self.run[self.run_n] = at;
        self.run_n += 1;
        if self.run_n == self.need {
            self.have_run = true;
        }
    }

    /// One slot of the folder. True: stop.
    fn slot(&mut self, e: &[u8; 32], at: At, fat32: bool) -> bool {
        if let Some(end) = self.end {
            if e.iter().any(|&b| b != 0) {
                self.bad_after_end = true;
            }
            // free slots count for a run in the end marker's own sector only
            if at.lba == end.lba {
                self.free_slot(at);
            } else if self.after_end.is_none() {
                self.after_end = Some(at.lba);
            }
            return false;
        }
        if e[0] == 0 {
            self.end = Some(at);
            self.lfn.reset();
            self.free_slot(at);
            return false;
        }
        if e[0] == 0xE5 {
            self.lfn.reset();
            self.free_slot(at);
            return false;
        }
        if !self.have_run {
            self.run_n = 0;
        }
        let attr = e[11];
        if attr & 0x3F == ATTR_LFN {
            self.lfn.piece(e, at);
            return false;
        }
        if attr & ATTR_LABEL != 0 || e[0] == b'.' {
            self.lfn.reset();
            return false;
        }
        let mut s = [0u8; 11];
        s.copy_from_slice(&e[0..11]);
        // the short names a new one must not repeat
        if s == self.basis {
            self.basis_taken = true;
        }
        if s[8..11] == self.basis[8..11] {
            if let Some(p) = s[..8].iter().position(|&c| c == b'~') {
                let mut v = 0u32;
                let mut k = p + 1;
                while k < 8 && s[k].is_ascii_digit() && v < 100_000 {
                    v = v * 10 + (s[k] - b'0') as u32;
                    k += 1;
                }
                if v >= 1 && v < 1024 && with_tail(&self.basis, v) == s {
                    self.tails[(v / 64) as usize] |= 1 << (v % 64);
                }
            }
        }
        let long = self.lfn.name_for(&s);
        let mut st = [0u8; 12];
        let sn = short_text(&s, &mut st);
        let hit = match long {
            Some(n) if self.lfn.matches(n, self.want) => true,
            _ => eq_nocase(&st[..sn], self.want),
        };
        if hit && self.found.is_none() {
            let mut set = [NO_AT; LFN_MAX + 1];
            let mut n = 0usize;
            if long.is_some() {
                for k in 0..self.lfn.n {
                    set[n] = self.lfn.at[k];
                    n += 1;
                }
            }
            set[n] = at;
            n += 1;
            let hi = if fat32 { (e[20] as u32 | ((e[21] as u32) << 8)) << 16 } else { 0 };
            self.found = Some(Ent {
                first: hi | e[26] as u32 | ((e[27] as u32) << 8),
                size: e[28] as u32 | ((e[29] as u32) << 8) | ((e[30] as u32) << 16) | ((e[31] as u32) << 24),
                dir: attr & ATTR_DIR != 0,
                at,
                set,
                set_n: n,
            });
        }
        self.lfn.reset();
        false
    }
}

impl<'a, D: Disk> Fs<'a, D> {
    /// The FAT16 or FAT32 volume whose boot sector is at `base` on `d`, with
    /// `room` sectors from there that it may use (its partition, or the rest
    /// of the stick). Refused: anything else (FAT12, exFAT, sectors but 512
    /// bytes, a volume larger than its room, a FAT too small for its
    /// clusters, a FAT32 of another version).
    pub fn open(mut d: D, base: u64, room: u64, win: &'a mut [u32], dbuf: &'a mut [u32]) -> R<Self> {
        if win.len() < 128 || win.len() > WIN_MAX * 128 || win.len() % 128 != 0 || dbuf.len() < 128 {
            return Err("fat: buffers");
        }
        {
            let s = &mut dbuf[..128];
            if !d.read(base, 1, s) {
                return Err("its first sector could not be read");
            }
        }
        let s = &dbuf[..128];
        if by(s, 510) != 0x55 || by(s, 511) != 0xAA || le16(s, 11) != 512 {
            return Err("not a FAT volume with 512-byte sectors");
        }
        let spc = by(s, 13) as u32;
        if spc == 0 || spc & (spc - 1) != 0 || spc > 128 {
            return Err("not a FAT volume (its cluster size)");
        }
        let reserved = le16(s, 14) as u64;
        let nfats = by(s, 16) as u32;
        let root_ent = le16(s, 17) as u64;
        let total = if le16(s, 19) != 0 { le16(s, 19) as u64 } else { le32(s, 32) as u64 };
        let fz16 = le16(s, 22) as u64;
        let fat_sz = if fz16 != 0 { fz16 } else { le32(s, 36) as u64 };
        if reserved == 0 || nfats == 0 || nfats > 4 || total == 0 || fat_sz == 0 {
            return Err("not a FAT volume (its layout)");
        }
        if total > room {
            return Err("its FAT volume is larger than the space it is in");
        }
        let root_secs = (root_ent * 32 + 511) / 512;
        let meta = reserved + nfats as u64 * fat_sz + root_secs;
        if meta >= total {
            return Err("not a FAT volume (its layout)");
        }
        let clusters = (total - meta) / spc as u64;
        if clusters < 4085 {
            return Err("FAT12 (HOM3OS writes FAT16 and FAT32)");
        }
        let fat32 = clusters >= 65525;
        if clusters > 0x0FFF_FFF5 || (clusters + 2) * if fat32 { 4 } else { 2 } > fat_sz * 512 {
            return Err("its FAT is too small for its clusters");
        }
        let (mirror, active, root_clus, fsinfo) = if fat32 {
            if fz16 != 0 || root_ent != 0 || le16(s, 42) != 0 {
                return Err("a FAT32 of a version HOM3OS does not write");
            }
            let flags = le16(s, 40);
            let rc = le32(s, 44);
            if rc < 2 || rc as u64 >= clusters + 2 {
                return Err("its root folder is outside the volume");
            }
            (flags & 0x80 == 0, flags & 0x0F, rc, le16(s, 48) as u64)
        } else {
            if root_ent == 0 {
                return Err("not a FAT volume (no root folder)");
            }
            (true, 0, 0, 0)
        };
        if !mirror && active >= nfats {
            return Err("its FAT in use is not among its FATs");
        }
        let v = Vol { spc, fat_lba: reserved, fat_sz, nfats, mirror, active, root_lba: reserved + nfats as u64 * fat_sz, root_secs, root_clus, data_lba: meta, clusters: clusters as u32, fat32, fsinfo: 0 };
        let mut fs = Fs { d, base, v, win, win_at: u64::MAX, win_n: 0, dirty: 0, dbuf, dbuf_at: u64::MAX, start: 2, cur: 2, wrapped: false, taken: 0, given: 0, last_taken: 0, date: 0, time: 0 };
        // FSInfo, believed only with its three signatures; its hint where the
        // search for free clusters starts
        if fat32 && fsinfo != 0 && fsinfo < reserved {
            if fs.dread(fsinfo).is_ok() {
                let s = &fs.dbuf[..128];
                if le32(s, 0) == 0x4161_5252 && le32(s, 484) == 0x6141_7272 && le32(s, 508) == 0xAA55_0000 {
                    fs.v.fsinfo = fsinfo;
                    let hint = le32(s, 492);
                    if hint >= 2 && hint <= fs.max_clus() {
                        fs.start = hint;
                        fs.cur = hint;
                    }
                }
            }
        }
        Ok(fs)
    }

    pub fn cluster_bytes(&self) -> u64 {
        self.v.spc as u64 * SECTOR as u64
    }
    /// The sector a cluster begins at, counted on the disk itself.
    pub fn sector_of(&self, c: u32) -> u64 {
        self.base + self.cluster_lba(c)
    }
    /// Clusters needed for `bytes`.
    pub fn clusters_for(&self, bytes: u64) -> u32 {
        ((bytes + self.cluster_bytes() - 1) / self.cluster_bytes()) as u32
    }
    fn max_clus(&self) -> u32 {
        self.v.clusters + 1
    }
    pub fn root(&self) -> Dir {
        if self.v.fat32 { Dir::Chain(self.v.root_clus) } else { Dir::Root16 }
    }
    /// The date and time that new and changed entries carry.
    pub fn set_stamp(&mut self, date: u16, time: u16) {
        self.date = date;
        self.time = time;
    }
    fn cluster_lba(&self, c: u32) -> u64 {
        self.v.data_lba + (c as u64 - 2) * self.v.spc as u64
    }
    fn eoc(&self, v: u32) -> bool {
        if self.v.fat32 { v >= 0x0FFF_FFF8 } else { v >= 0xFFF8 }
    }
    fn eoc_value(&self) -> u32 {
        if self.v.fat32 { 0x0FFF_FFFF } else { 0xFFFF }
    }

    // ------------------------------------------------------------ sectors
    fn dread(&mut self, lba: u64) -> R<()> {
        if self.dbuf_at == lba {
            return Ok(());
        }
        self.dbuf_at = u64::MAX;
        if !self.d.read(self.base + lba, 1, &mut self.dbuf[..128]) {
            return Err("a folder could not be read");
        }
        self.dbuf_at = lba;
        Ok(())
    }
    fn dwrite(&mut self) -> R<()> {
        let lba = self.dbuf_at;
        if lba == u64::MAX || !self.d.write(self.base + lba, 1, &mut self.dbuf[..128]) {
            self.dbuf_at = u64::MAX;
            return Err("a folder could not be written");
        }
        Ok(())
    }
    fn dent(&self, off: usize) -> [u8; 32] {
        let mut e = [0u8; 32];
        for (k, b) in e.iter_mut().enumerate() {
            *b = by(&self.dbuf[..128], off + k);
        }
        e
    }

    // ------------------------------------------------------------ the FAT
    fn fat_place(&self, n: u32) -> (u64, usize) {
        let off = n as u64 * if self.v.fat32 { 4 } else { 2 };
        (off / 512, (off % 512) as usize)
    }
    fn fat_read_copy(&self) -> u64 {
        if self.v.mirror { 0 } else { self.v.active as u64 }
    }
    fn win_load(&mut self, sec: u64) -> R<()> {
        if self.win_at != u64::MAX && sec >= self.win_at && sec < self.win_at + self.win_n as u64 {
            return Ok(());
        }
        self.flush()?;
        let wn = (self.win.len() / 128) as u64;
        let at = sec / wn * wn;
        let n = (self.v.fat_sz - at).min(wn) as usize;
        let lba = self.base + self.v.fat_lba + self.fat_read_copy() * self.v.fat_sz + at;
        self.win_at = u64::MAX;
        if !self.d.read(lba, n, &mut self.win[..n * 128]) {
            return Err("its FAT could not be read");
        }
        self.win_at = at;
        self.win_n = n;
        Ok(())
    }
    /// FAT entry `n` (FAT32's top four bits left out).
    pub fn fat_get(&mut self, n: u32) -> R<u32> {
        let (sec, off) = self.fat_place(n);
        self.win_load(sec)?;
        let i = (sec - self.win_at) as usize * 512 + off;
        Ok(if self.v.fat32 { le32(self.win, i) & 0x0FFF_FFFF } else { le16(self.win, i) })
    }
    fn fat_set(&mut self, n: u32, val: u32) -> R<()> {
        let (sec, off) = self.fat_place(n);
        self.win_load(sec)?;
        let k = (sec - self.win_at) as usize;
        let i = k * 512 + off;
        if self.v.fat32 {
            let keep = le32(self.win, i) & 0xF000_0000;
            put32(self.win, i, keep | (val & 0x0FFF_FFFF));
        } else {
            put16(self.win, i, val & 0xFFFF);
        }
        self.dirty |= 1 << k;
        Ok(())
    }
    /// The FAT's changed sectors to every FAT in use (the mirrors in order).
    pub fn flush(&mut self) -> R<()> {
        if self.dirty == 0 {
            return Ok(());
        }
        let mut k = 0usize;
        while k < self.win_n {
            if self.dirty & (1 << k) == 0 {
                k += 1;
                continue;
            }
            let mut e = k;
            while e < self.win_n && self.dirty & (1 << e) != 0 {
                e += 1;
            }
            for f in 0..self.v.nfats {
                if !self.v.mirror && f != self.v.active {
                    continue;
                }
                let lba = self.base + self.v.fat_lba + f as u64 * self.v.fat_sz + self.win_at + k as u64;
                if !self.d.write(lba, e - k, &mut self.win[k * 128..e * 128]) {
                    return Err("its FAT could not be written");
                }
            }
            k = e;
        }
        self.dirty = 0;
        Ok(())
    }
    /// The next cluster of a chain: Ok(None) at its end; Err when the link
    /// is free, bad or outside the volume (a broken chain).
    fn next(&mut self, c: u32) -> R<Option<u32>> {
        let v = self.fat_get(c)?;
        if self.eoc(v) {
            return Ok(None);
        }
        if v < 2 || v > self.max_clus() {
            return Err("a chain of clusters is broken");
        }
        Ok(Some(v))
    }

    // ------------------------------------------------------------ free clusters
    /// The next free cluster from the search's place (the hint, then round
    /// from cluster 2 up to it once); None when there is none.
    fn take_free(&mut self) -> R<Option<u32>> {
        let max = self.max_clus();
        loop {
            if self.cur > max {
                if self.wrapped || self.start <= 2 {
                    return Ok(None);
                }
                self.wrapped = true;
                self.cur = 2;
            }
            if self.wrapped && self.cur >= self.start {
                return Ok(None);
            }
            let c = self.cur;
            self.cur += 1;
            if self.fat_get(c)? == 0 {
                return Ok(Some(c));
            }
        }
    }
    /// At least `need` free clusters? Counted from the same place the search
    /// starts, up to `need` (a whole FAT only when the volume is that full).
    pub fn has_room(&mut self, need: u32) -> R<bool> {
        let (cur, wrapped) = (self.cur, self.wrapped);
        let mut n = 0u32;
        let mut r = Ok(true);
        while n < need {
            match self.take_free() {
                Ok(Some(_)) => n += 1,
                Ok(None) => {
                    r = Ok(false);
                    break;
                }
                Err(e) => {
                    r = Err(e);
                    break;
                }
            }
        }
        self.cur = cur;
        self.wrapped = wrapped;
        r
    }
    fn took(&mut self, c: u32) {
        self.taken += 1;
        self.last_taken = c;
    }

    /// A chain this session made given back (each link set free), from
    /// `first` to its end or to a link already free.
    pub fn free_chain(&mut self, first: u32) -> R<()> {
        let mut c = first;
        let mut n = 0u32;
        while c >= 2 && c <= self.max_clus() && n <= self.v.clusters {
            let nx = self.fat_get(c)?;
            self.fat_set(c, 0)?;
            self.given += 1;
            n += 1;
            if nx == 0 || self.eoc(nx) {
                break;
            }
            c = nx;
        }
        self.flush()
    }

    // ------------------------------------------------------------ data
    /// A new chain of `size` bytes that `fill(offset, words, bytes)` gives a
    /// piece at a time (a whole number of clusters; `bytes` of it the file's,
    /// the rest zeroed here), written through `buf`. Clusters are found as
    /// it goes, each piece's data written before its links; the chain is
    /// named nowhere (add() or point() does that). Its first cluster; 0 for
    /// no bytes. On any failure the part made is given back.
    pub fn write_new(&mut self, size: u64, buf: &mut [u32], fill: &mut dyn FnMut(u64, &mut [u32], usize) -> R<()>) -> R<u32> {
        if size == 0 {
            return Ok(0);
        }
        if size > 0xFFFF_FFFF {
            return Err("a file over 4 GiB (FAT's limit)");
        }
        let cb = self.cluster_bytes() as usize;
        let per = (buf.len() * 4) / cb;
        if per == 0 {
            return Err("fat: buffer smaller than a cluster");
        }
        let need = self.clusters_for(size);
        let mut first = 0u32;
        let mut prev = 0u32;
        let mut done = 0u32;
        let r = (|| -> R<()> {
            // runs of neighbouring clusters for one piece
            let mut runs = [(0u32, 0u32); 32];
            while done < need {
                let want = ((need - done) as usize).min(per);
                let mut nr = 0usize;
                let mut got = 0usize;
                while got < want {
                    let c = match self.take_free()? {
                        Some(c) => c,
                        None => return Err("no room"),
                    };
                    if nr > 0 && runs[nr - 1].0 + runs[nr - 1].1 == c {
                        runs[nr - 1].1 += 1;
                    } else {
                        if nr == runs.len() {
                            // more runs than a piece keeps: this one waits for the next piece
                            self.cur = c;
                            break;
                        }
                        runs[nr] = (c, 1);
                        nr += 1;
                    }
                    got += 1;
                }
                let off = done as u64 * cb as u64;
                let file_bytes = ((size - off) as usize).min(got * cb);
                let words = got * cb / 4;
                fill(off, &mut buf[..words], file_bytes)?;
                // the cluster's tail past the file's end: zeros
                let b = bytes_mut(&mut buf[..words]);
                for x in b[file_bytes..].iter_mut() {
                    *x = 0;
                }
                let mut at = 0usize; // sectors of the piece written
                for &(c0, len) in runs[..nr].iter() {
                    let mut secs = len as usize * self.v.spc as usize;
                    let mut lba = self.cluster_lba(c0);
                    while secs > 0 {
                        let k = secs.min(256);
                        if !self.d.write(self.base + lba, k, &mut buf[at * 128..(at + k) * 128]) {
                            return Err("could not be written");
                        }
                        at += k;
                        lba += k as u64;
                        secs -= k;
                    }
                }
                // then its links, in order
                for &(c0, len) in runs[..nr].iter() {
                    for c in c0..c0 + len {
                        if prev == 0 {
                            first = c;
                        } else {
                            self.fat_set(prev, c)?;
                        }
                        self.fat_set(c, self.eoc_value())?;
                        self.took(c);
                        prev = c;
                    }
                }
                done += got as u32;
            }
            self.flush()
        })();
        match r {
            Ok(()) => Ok(first),
            Err(e) => {
                if first != 0 {
                    let _ = self.free_chain(first);
                }
                Err(e)
            }
        }
    }

    /// The `size` bytes of the chain from `first`, through `buf`, a piece at a
    /// time to `sink`. The FAT is read again from the volume first (what is
    /// there, not what this session holds). `exact`: the chain must end
    /// right after the file's last cluster (a chain this session wrote).
    pub fn read_chain(&mut self, first: u32, size: u64, exact: bool, buf: &mut [u32], sink: &mut dyn FnMut(&[u8]) -> R<()>) -> R<()> {
        self.flush()?;
        self.win_at = u64::MAX;
        let mut r = self.reader(first, size);
        loop {
            let n = self.read_next(&mut r, buf)?;
            if n == 0 {
                break;
            }
            sink(&bytes(buf)[..n])?;
        }
        if exact && size > 0 && self.fat_get(r.last).map(|v| !self.eoc(v)).unwrap_or(true) {
            return Err("its chain goes on past its end");
        }
        Ok(())
    }

    /// A reader of the file whose chain starts at `first`.
    pub fn reader(&self, first: u32, size: u64) -> Reader {
        Reader { clus: first, sec: 0, left: size, last: first }
    }
    /// The file's next bytes into `buf` (whole sectors; the last ones part
    /// filled): how many of them are the file's; 0 at its end.
    pub fn read_next(&mut self, r: &mut Reader, buf: &mut [u32]) -> R<usize> {
        let cap = buf.len() / 128;
        let mut got = 0usize; // sectors
        let mut bytes_got = 0usize;
        while got < cap && r.left > 0 {
            if r.clus < 2 || r.clus > self.max_clus() {
                return Err("a file's chain ends before its size");
            }
            // this cluster's sectors left, and neighbouring clusters after it
            let spc = self.v.spc as usize;
            let want = ((r.left + 511) / 512) as usize;
            let mut n = (spc - r.sec as usize).min(cap - got).min(want);
            let lba = self.cluster_lba(r.clus) + r.sec as u64;
            let mut clus = r.clus;
            let mut end_sec = r.sec as usize + n;
            while end_sec == spc && got + n < cap && n < want && n < 256 {
                match self.next(clus)? {
                    Some(nx) if nx == clus + 1 => {
                        let more = spc.min(cap - got - n).min(want - n).min(256 - n);
                        clus = nx;
                        n += more;
                        end_sec = more;
                    }
                    _ => break,
                }
            }
            let n = n.min(256);
            if !self.d.read(self.base + lba, n, &mut buf[got * 128..(got + n) * 128]) {
                return Err("a file could not be read");
            }
            got += n;
            let b = ((n * 512) as u64).min(r.left) as usize;
            bytes_got += b;
            r.left -= b as u64;
            r.last = clus;
            if end_sec == spc {
                r.sec = 0;
                if r.left > 0 {
                    match self.next(clus)? {
                        Some(nx) => r.clus = nx,
                        None => return Err("a file's chain ends before its size"),
                    }
                }
            } else {
                r.clus = clus;
                r.sec = end_sec as u32;
            }
        }
        Ok(bytes_got)
    }

    // ------------------------------------------------------------ folders
    /// Every slot of `dir`, in order, to `f(slot, its place)`; f returns true
    /// to stop. The last cluster of a chain folder (0 for the fixed root).
    fn walk(&mut self, dir: Dir, f: &mut dyn FnMut(&[u8; 32], At) -> bool) -> R<u32> {
        match dir {
            Dir::Root16 => {
                for k in 0..self.v.root_secs {
                    let lba = self.v.root_lba + k;
                    self.dread(lba)?;
                    for e in 0..16 {
                        let raw = self.dent(e * 32);
                        if f(&raw, At { lba, off: e * 32 }) {
                            return Ok(0);
                        }
                    }
                }
                Ok(0)
            }
            Dir::Chain(c0) => {
                if c0 < 2 || c0 > self.max_clus() {
                    return Err("a folder's first cluster is outside the volume");
                }
                let mut c = c0;
                // a folder holds at most 65536 entries (2 MiB)
                let most = (2 * 1024 * 1024 / self.cluster_bytes()).max(1) as u32;
                let mut hops = 0u32;
                loop {
                    for k in 0..self.v.spc as u64 {
                        let lba = self.cluster_lba(c) + k;
                        self.dread(lba)?;
                        for e in 0..16 {
                            let raw = self.dent(e * 32);
                            if f(&raw, At { lba, off: e * 32 }) {
                                return Ok(c);
                            }
                        }
                    }
                    match self.next(c)? {
                        Some(nx) => {
                            hops += 1;
                            if hops >= most {
                                return Err("a folder's chain loops");
                            }
                            c = nx;
                        }
                        None => return Ok(c),
                    }
                }
            }
        }
    }

    /// `name` in `dir` (its long name or its short one, case aside).
    pub fn find(&mut self, dir: Dir, name: &[u8]) -> R<Option<Ent>> {
        let fat32 = self.v.fat32;
        let mut sc = Scan::new(name, 0);
        self.walk(dir, &mut |e, at| {
            let stop = sc.slot(e, at, fat32);
            stop || sc.found.is_some() || sc.end.is_some()
        })?;
        Ok(sc.found)
    }
    /// A folder's chain one zeroed cluster longer (its new slots are free and
    /// end the folder).
    fn extend(&mut self, last: u32, buf_zero: &mut [u32; 128]) -> R<()> {
        let c = match self.take_free()? {
            Some(c) => c,
            None => return Err("no room"),
        };
        *buf_zero = [0; 128];
        let lba = self.cluster_lba(c);
        for k in 0..self.v.spc as u64 {
            if !self.d.write(self.base + lba + k, 1, buf_zero) {
                return Err("a folder could not be written");
            }
        }
        if self.dbuf_at >= lba && self.dbuf_at < lba + self.v.spc as u64 {
            self.dbuf_at = u64::MAX;
        }
        // its end of chain on the volume before the folder's link to it
        self.fat_set(c, self.eoc_value())?;
        self.took(c);
        self.flush()?;
        self.fat_set(last, c)?;
        self.flush()
    }

    /// A new name `name` in `dir` for the chain from `first` of `size` bytes
    /// (attribute `attr`): the long-name entries then the short entry, in
    /// free slots of the folder (a chain folder grows by a cluster when it
    /// has none). Refused when the name is there already.
    pub fn add(&mut self, dir: Dir, name: &[u8], first: u32, size: u32, attr: u8) -> R<Ent> {
        if !name_ok(name) {
            return Err("a name HOM3OS does not give");
        }
        let (b, needs_tail) = basis(name);
        let mut st = [0u8; 12];
        let sn = short_text(&b, &mut st);
        let plain = !needs_tail && &st[..sn] == name;
        let nl = if plain { 0 } else { (name.len() + 12) / 13 };
        let need = nl + 1;
        if need > 16 {
            return Err("a name longer than one sector of a folder holds (195 characters)");
        }
        let fat32 = self.v.fat32;
        let mut zero = [0u32; 128];
        let mut sc = Scan::new(name, need);
        let last = self.walk(dir, &mut |e, at| sc.slot(e, at, fat32))?;
        if sc.found.is_some() {
            return Err("that name is there already");
        }
        if sc.bad_after_end {
            return Err("a folder HOM3OS does not understand (entries after its end)");
        }
        // the slots: a free run in one sector; else the sector after the end
        // marker's (the folder grown by a cluster when it has none), the end
        // marker's own free slots marked deleted first so the end moves on
        let mut set = [NO_AT; 16];
        if sc.have_run {
            set[..need].copy_from_slice(&sc.run[..need]);
        } else {
            let next = match sc.after_end {
                Some(lba) => lba,
                None => match dir {
                    Dir::Root16 => return Err("the root folder is full"),
                    Dir::Chain(_) => {
                        self.extend(last, &mut zero)?;
                        self.cluster_lba(self.last_taken)
                    }
                },
            };
            if let Some(end) = sc.end {
                self.dread(end.lba)?;
                let mut o = end.off;
                while o < SECTOR {
                    set_by(self.dbuf, o, 0xE5);
                    o += 32;
                }
                self.dwrite()?;
            }
            for (k, a) in set[..need].iter_mut().enumerate() {
                *a = At { lba: next, off: k * 32 };
            }
        }
        // the short name: the basis as it is, or with the first free tail
        let short = if !needs_tail && !sc.basis_taken {
            b
        } else {
            let mut t = 0u32;
            for v in 1..1024u32 {
                if sc.tails[(v / 64) as usize] & (1 << (v % 64)) == 0 {
                    t = v;
                    break;
                }
            }
            if t == 0 {
                return Err("too many names alike in that folder");
            }
            with_tail(&b, t)
        };
        let sum = lfn_sum(&short);
        // the entries, folder order: long pieces nl..1 then the short entry, in
        // one sector, written once
        self.dread(set[0].lba)?;
        for k in 0..need {
            let off = set[k].off;
            let mut e = [0u8; 32];
            if k < nl {
                let seq = (nl - k) as u8;
                e[0] = seq | if k == 0 { 0x40 } else { 0 };
                e[11] = ATTR_LFN;
                e[13] = sum;
                let offs = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
                for (j, o) in offs.iter().enumerate() {
                    let i = (seq as usize - 1) * 13 + j;
                    let ch: u16 = if i < name.len() { name[i] as u16 } else if i == name.len() { 0 } else { 0xFFFF };
                    e[*o] = ch as u8;
                    e[*o + 1] = (ch >> 8) as u8;
                }
            } else {
                e[0..11].copy_from_slice(&short);
                e[11] = attr;
                e[14..16].copy_from_slice(&self.time.to_le_bytes());
                e[16..18].copy_from_slice(&self.date.to_le_bytes());
                e[18..20].copy_from_slice(&self.date.to_le_bytes());
                if fat32 {
                    e[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
                }
                e[22..24].copy_from_slice(&self.time.to_le_bytes());
                e[24..26].copy_from_slice(&self.date.to_le_bytes());
                e[26..28].copy_from_slice(&(first as u16).to_le_bytes());
                e[28..32].copy_from_slice(&size.to_le_bytes());
            }
            for (j, &x) in e.iter().enumerate() {
                set_by(self.dbuf, off + j, x);
            }
        }
        self.dwrite()?;
        let mut full = [NO_AT; LFN_MAX + 1];
        full[..need].copy_from_slice(&set[..need]);
        Ok(Ent { first, size, dir: attr & ATTR_DIR != 0, at: set[need - 1], set: full, set_n: need })
    }

    /// The short entry at `at` pointed at the chain from `first` of `size`
    /// bytes, its write date and time now: one sector's write.
    pub fn point(&mut self, at: At, first: u32, size: u32) -> R<()> {
        self.dread(at.lba)?;
        let o = at.off;
        if self.v.fat32 {
            put16(self.dbuf, o + 20, first >> 16);
        }
        put16(self.dbuf, o + 22, self.time as u32);
        put16(self.dbuf, o + 24, self.date as u32);
        put16(self.dbuf, o + 18, self.date as u32);
        put16(self.dbuf, o + 26, first & 0xFFFF);
        put32(self.dbuf, o + 28, size);
        self.dwrite()
    }

    /// An entry set this session made taken away: its long-name pieces
    /// first, its short entry last (a cut between leaves a file by its short
    /// name, never a long name alone), each sector written once; its
    /// clusters are not touched.
    pub fn remove(&mut self, e: &Ent) -> R<()> {
        let n = e.set_n;
        let mut k = 0usize;
        while k < n {
            let lba = e.set[k].lba;
            self.dread(lba)?;
            while k < n && e.set[k].lba == lba {
                set_by(self.dbuf, e.set[k].off, 0xE5);
                k += 1;
            }
            self.dwrite()?;
        }
        Ok(())
    }

    /// A new, empty folder `name` in `dir`: a zeroed cluster with its dot
    /// entries, chained, then named. Its first cluster.
    pub fn mkdir(&mut self, dir: Dir, name: &[u8]) -> R<u32> {
        let c = match self.take_free()? {
            Some(c) => c,
            None => return Err("no room"),
        };
        let parent = match dir {
            Dir::Chain(p) if p != self.v.root_clus || !self.v.fat32 => p,
            _ => 0,
        };
        let lba = self.cluster_lba(c);
        for k in 0..self.v.spc as u64 {
            let mut s = [0u32; 128];
            if k == 0 {
                for (i, (nm, cl)) in [(b".          ", c), (b"..         ", parent)].iter().enumerate() {
                    let o = i * 32;
                    for j in 0..11 {
                        set_by(&mut s, o + j, nm[j]);
                    }
                    set_by(&mut s, o + 11, ATTR_DIR);
                    put16(&mut s, o + 14, self.time as u32);
                    put16(&mut s, o + 16, self.date as u32);
                    put16(&mut s, o + 18, self.date as u32);
                    if self.v.fat32 {
                        put16(&mut s, o + 20, *cl >> 16);
                    }
                    put16(&mut s, o + 22, self.time as u32);
                    put16(&mut s, o + 24, self.date as u32);
                    put16(&mut s, o + 26, *cl & 0xFFFF);
                }
            }
            if !self.d.write(self.base + lba + k, 1, &mut s) {
                return Err("a folder could not be written");
            }
        }
        if self.dbuf_at >= lba && self.dbuf_at < lba + self.v.spc as u64 {
            self.dbuf_at = u64::MAX;
        }
        self.fat_set(c, self.eoc_value())?;
        self.took(c);
        self.flush()?;
        match self.add(dir, name, c, 0, ATTR_DIR) {
            Ok(_) => Ok(c),
            Err(e) => {
                let _ = self.free_chain(c);
                Err(e)
            }
        }
    }

    /// The session's end: the FAT written, and FSInfo's free count and hint
    /// brought along by what this session took and gave back (a count it
    /// does not know stays unknown).
    pub fn finish(&mut self) -> R<()> {
        self.flush()?;
        if self.v.fsinfo == 0 || (self.taken == 0 && self.given == 0) {
            return Ok(());
        }
        let lba = self.v.fsinfo;
        self.dread(lba)?;
        let s = &self.dbuf[..128];
        if le32(s, 0) != 0x4161_5252 || le32(s, 484) != 0x6141_7272 || le32(s, 508) != 0xAA55_0000 {
            return Ok(());
        }
        let free = le32(s, 488);
        if free != 0xFFFF_FFFF && free <= self.v.clusters {
            let now = (free as i64 - self.taken as i64 + self.given as i64).clamp(0, self.v.clusters as i64) as u32;
            put32(self.dbuf, 488, now);
        }
        if self.last_taken != 0 {
            let hint = if self.last_taken + 1 > self.max_clus() { 2 } else { self.last_taken + 1 };
            put32(self.dbuf, 492, hint);
        }
        self.dwrite()?;
        self.taken = 0;
        self.given = 0;
        Ok(())
    }
}

/// Where a reader is in its file.
#[derive(Clone, Copy)]
pub struct Reader {
    clus: u32,
    sec: u32,
    pub left: u64,
    last: u32,
}
