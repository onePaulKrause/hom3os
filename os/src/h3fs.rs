//! h3fs: HOM3OS's read-only filesystem image on the card (stdlib, packages,
//! the app). Made from a folder when a card is built, stored as the
//! program-store file "h3fs.img". Layout: a 512-byte header, a sorted entry
//! table (loaded into RAM at mount), then file data, each file 512-aligned.
//!
//! Header: "H3FS0001", n_entries u32, table_off u64, table_size u64 (table
//! starts at a 512-byte boundary). Entry: path_len u16, path, kind u8
//! (1 file, 2 dir, 3 symlink), mode u32, size u64, data_off u64, target_len
//! u16, target. Paths have no leading '/', directories no trailing '/'.

use crate::bcache;
use crate::sd::{self, Card};
use crate::store;

const MAGIC: &[u8; 8] = b"H3FS0001";
const TABLE_MAX: usize = 4 * 1024 * 1024; // sorted table kept in RAM

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
}

#[derive(Clone, Copy)]
pub struct Entry {
    pub kind: Kind,
    pub mode: u32,
    pub size: u64,
    pub data_off: u64,
    /// byte range of the path inside TABLE
    pub path: (usize, usize),
    pub target: (usize, usize),
}

static mut TABLE: [u8; TABLE_MAX] = [0; TABLE_MAX];
static mut TABLE_LEN: usize = 0;
static mut INDEX: [usize; 65536] = [0; 65536]; // entry start offsets into TABLE
static mut N: usize = 0;
static mut IMG_LBA: u64 = 0;
static mut IMG_SIZE: u64 = 0;
static mut MOUNTED: bool = false;

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}

/// The image on the card: (its first sector, its sectors). (0, 0) unmounted.
pub fn image_span() -> (u64, u64) {
    if !mounted() {
        return (0, 0);
    }
    (rv(core::ptr::addr_of!(IMG_LBA)), (rv(core::ptr::addr_of!(IMG_SIZE)) + 511) / 512)
}

/// What tells this image from any other: the hash of its table of entries.
pub fn table_id() -> [u8; 32] {
    crate::sha256::digest(table())
}

pub fn mounted() -> bool {
    rv(core::ptr::addr_of!(MOUNTED))
}

/// The program store under the image was replaced (update.rs): nothing is
/// read from this mount again (its table describes the old store) until the
/// restart that mounts the new one.
pub fn retire() {
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(MOUNTED), false);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(N), 0);
    }
}

pub fn count() -> usize {
    rv(core::ptr::addr_of!(N))
}

fn table() -> &'static [u8] {
    unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(TABLE) as *const u8, rv(core::ptr::addr_of!(TABLE_LEN))) }
}

fn le16(b: &[u8], i: usize) -> usize {
    u16::from_le_bytes([b[i], b[i + 1]]) as usize
}
fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn le64(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3], b[i + 4], b[i + 5], b[i + 6], b[i + 7]])
}

/// Parse entry `i`.
pub fn entry(i: usize) -> Option<Entry> {
    if i >= count() {
        return None;
    }
    let t = table();
    let mut o = rv(unsafe { core::ptr::addr_of!(INDEX[i]) });
    if o + 2 > t.len() {
        return None;
    }
    let pl = le16(t, o);
    o += 2;
    let path = (o, o + pl);
    o += pl;
    if o + 1 + 4 + 8 + 8 + 2 > t.len() {
        return None;
    }
    let kind = match t[o] {
        1 => Kind::File,
        2 => Kind::Dir,
        _ => Kind::Symlink,
    };
    o += 1;
    let mode = le32(t, o);
    o += 4;
    let size = le64(t, o);
    o += 8;
    let data_off = le64(t, o);
    o += 8;
    let tl = le16(t, o);
    o += 2;
    let target = (o, o + tl);
    Some(Entry { kind, mode, size, data_off, path, target })
}

pub fn path_of(e: &Entry) -> &'static str {
    core::str::from_utf8(&table()[e.path.0..e.path.1]).unwrap_or("?")
}

pub fn target_of(e: &Entry) -> &'static str {
    core::str::from_utf8(&table()[e.target.0..e.target.1]).unwrap_or("")
}

/// Root directory pseudo-entry.
pub fn root() -> Entry {
    Entry { kind: Kind::Dir, mode: 0o040755, size: 0, data_off: 0, path: (0, 0), target: (0, 0) }
}

/// Binary search by normalized path bytes (no leading '/', no `.`/`..`).
pub fn lookup_norm(p: &[u8]) -> Option<(usize, Entry)> {
    if p.is_empty() {
        return Some((usize::MAX, root()));
    }
    let (mut lo, mut hi) = (0usize, count());
    while lo < hi {
        let mid = (lo + hi) / 2;
        let e = entry(mid)?;
        let ep = path_of(&e).as_bytes();
        if ep == p {
            return Some((mid, e));
        }
        if ep < p {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    None
}

/// Lookup by any path: `.`, `..` and repeated slashes are resolved first.
/// "" and "/" are the root dir.
pub fn lookup(path: &str) -> Option<(usize, Entry)> {
    let mut buf = [0u8; crate::ramfs::PATH_MAX + 1];
    let n = crate::ramfs::normalize(path, &mut buf);
    lookup_norm(&buf[..n])
}

/// Resolve a path, following symlinks (8 hops); `nofollow` returns the
/// symlink entry itself.
pub fn resolve(path: &str, nofollow: bool) -> Option<Entry> {
    if !mounted() {
        return None;
    }
    let mut cur = [0u8; crate::ramfs::PATH_MAX + 1];
    let mut len = crate::ramfs::normalize(path, &mut cur);
    for _ in 0..8 {
        let (_, e) = lookup_norm(&cur[..len])?;
        if e.kind != Kind::Symlink || nofollow {
            return Some(e);
        }
        let t = target_of(&e);
        let mut joined = [0u8; 2 * (crate::ramfs::PATH_MAX + 1)];
        let jl;
        if t.starts_with('/') {
            jl = t.len().min(joined.len());
            joined[..jl].copy_from_slice(&t.as_bytes()[..jl]);
        } else {
            // directory of the link + target
            let s = &cur[..len];
            let dl = match s.iter().rposition(|&c| c == b'/') {
                Some(k) => k,
                None => 0,
            };
            if dl + 1 + t.len() > joined.len() {
                return None;
            }
            joined[..dl].copy_from_slice(&s[..dl]);
            joined[dl] = b'/';
            joined[dl + 1..dl + 1 + t.len()].copy_from_slice(t.as_bytes());
            jl = dl + 1 + t.len();
        }
        let js = core::str::from_utf8(&joined[..jl]).ok()?;
        let mut next = [0u8; crate::ramfs::PATH_MAX + 1];
        let nl = crate::ramfs::normalize(js, &mut next);
        cur = next;
        len = nl;
    }
    None
}

/// Index just past a directory's own entry: where its children start in the
/// sorted table (0 for the root).
pub fn child_start(dir: &[u8]) -> usize {
    if dir.is_empty() {
        return 0;
    }
    match lookup_norm(dir) {
        Some((i, _)) if i != usize::MAX => i + 1,
        _ => 0,
    }
}

/// What `mount` says of a card with no system image on it (HOM3OS alone).
pub const NONE: &str = "no h3fs.img in the program store";

/// Mount from the store entry named h3fs.img: read header + table into RAM.
pub fn mount(c: &Card) -> Result<usize, &'static str> {
    let e = match store::find(c, "h3fs.img") {
        Ok(Some(e)) => e,
        Ok(None) => return Err(NONE),
        Err(_) => return Err("program store unreadable"),
    };
    let mut hdr = [0u32; 128];
    sd::read_block(c, e.lba, &mut hdr).map_err(|_| "header read failed")?;
    let hb = unsafe { core::slice::from_raw_parts(hdr.as_ptr() as *const u8, 512) };
    if &hb[..8] != MAGIC {
        return Err("bad h3fs magic");
    }
    let n = le32(hb, 8) as usize;
    let table_off = le64(hb, 12);
    let table_size = le64(hb, 20) as usize;
    if n > 65536 || table_size > TABLE_MAX || table_off % 512 != 0 {
        return Err("h3fs table too large for this kernel");
    }
    let sectors = (table_size + 511) / 512;
    let dst = unsafe { core::slice::from_raw_parts_mut(core::ptr::addr_of_mut!(TABLE) as *mut u32, sectors * 128) };
    let mut done = 0usize;
    while done < sectors {
        let k = (sectors - done).min(256);
        sd::read_blocks(c, e.lba + table_off / 512 + done as u64, k, &mut dst[done * 128..(done + k) * 128]).map_err(|_| "table read failed")?;
        done += k;
    }
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(TABLE_LEN), table_size);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(IMG_LBA), e.lba);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(IMG_SIZE), e.size);
    }
    // index the entries
    let t = table();
    let mut o = 0usize;
    for i in 0..n {
        if o + 2 > t.len() {
            return Err("truncated h3fs table");
        }
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(INDEX[i]), o) };
        let pl = le16(t, o);
        o += 2 + pl + 1 + 4 + 8 + 8;
        if o + 2 > t.len() {
            return Err("truncated h3fs table");
        }
        let tl = le16(t, o);
        o += 2 + tl;
    }
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(N), n);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(MOUNTED), true);
    }
    Ok(n)
}

/// Read `len` bytes of a file starting at `pos` into `dst`. Sector-aligned
/// pieces go straight from the card; edges go through the bounce buffer.
pub fn read_range(c: &Card, e: &Entry, pos: u64, dst: &mut [u8]) -> Result<usize, &'static str> {
    if pos >= e.size {
        return Ok(0);
    }
    let want = (dst.len() as u64).min(e.size - pos) as usize;
    let base = rv(core::ptr::addr_of!(IMG_LBA)) + e.data_off / 512; // data_off is 512-aligned
    let mut done = 0usize;
    while done < want {
        let cur = pos + done as u64;
        let sector = cur / 512;
        let within = (cur % 512) as usize;
        let remaining = want - done;
        let dptr = unsafe { dst.as_mut_ptr().add(done) };
        if within == 0 && remaining >= 512 && (dptr as usize) % 4 == 0 {
            // direct multi-block read into the destination
            let blocks = (remaining / 512).min(256);
            let out = unsafe { core::slice::from_raw_parts_mut(dptr as *mut u32, blocks * 128) };
            bcache::read_blocks(c, base + sector, blocks, out).map_err(|_| "card read failed")?;
            done += blocks * 512;
        } else {
            let mut bb = [0u32; 128];
            bcache::read_block(c, base + sector, &mut bb).map_err(|_| "card read failed")?;
            let bytes = unsafe { core::slice::from_raw_parts(bb.as_ptr() as *const u8, 512) };
            let n = (512 - within).min(remaining);
            dst[done..done + n].copy_from_slice(&bytes[within..within + n]);
            done += n;
        }
    }
    Ok(done)
}

/// Children of a directory, by index: returns the i-th child (entry index)
/// after `after` whose path is directly under `dir`.
pub fn next_child(dir: &str, after: usize) -> Option<usize> {
    let mut db = [0u8; crate::ramfs::PATH_MAX + 1];
    let dn = crate::ramfs::normalize(dir, &mut db);
    let d = core::str::from_utf8(&db[..dn]).unwrap_or("");
    let n = count();
    let mut i = after;
    while i < n {
        let e = entry(i)?;
        let p = path_of(&e);
        let rest = if d.is_empty() {
            Some(p)
        } else if p.len() > d.len() + 1 && p.starts_with(d) && p.as_bytes()[d.len()] == b'/' {
            Some(&p[d.len() + 1..])
        } else {
            None
        };
        if let Some(r) = rest {
            if !r.contains('/') {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

pub fn name_of(e: &Entry) -> &'static str {
    let p = path_of(e);
    match p.rfind('/') {
        Some(k) => &p[k + 1..],
        None => p,
    }
}
