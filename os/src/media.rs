//! Removable media for programs: a USB stick's files under /media/usb1 (…4),
//! read-only. FAT12/16/32 with long names and exFAT, the formats sticks come
//! as. Sectors come from usb::msc_read; a small sector cache keeps FAT-chain
//! walks cheap. Names are matched case-insensitively (ASCII) against the long
//! name and the short one; directory listings give long names in UTF-8.
//!
//! Sources: Microsoft's FAT32 File System Specification (BPB, directory
//! entries, long file names, cluster chains) and exFAT file system
//! specification (boot sector, directory entry set: file 0x85, stream
//! extension 0xC0, file name 0xC1, NoFatChain).

use crate::{put_dec, puts};

pub const MAX_MEDIA: usize = 4;
const SECTOR_MAX: usize = 4096;
const CACHE_N: usize = 8;
const KIND_FAT: u8 = 1;
const KIND_EXFAT: u8 = 2;

#[derive(Clone, Copy)]
pub struct Vol {
    pub live: bool,
    pub dev: u8,
    kind: u8,
    lba0: u64,
    bps: u32,
    spc: u32,
    fat_lba: u64,
    data_lba: u64,
    root_clus: u32,
    fat_bits: u8,
    root_lba: u64,
    root_sectors: u32,
    clusters: u32,
    pub label: [u8; 12],
    pub label_len: usize,
    pub bytes: u64,
    /// which mount this is (a new number at every mount): a view of a stick
    /// that was pulled and replaced by another in the same slot can tell
    pub gen: u32,
}

const NO_VOL: Vol = Vol { live: false, dev: 0, kind: 0, lba0: 0, bps: 512, spc: 1, fat_lba: 0, data_lba: 0, root_clus: 0, fat_bits: 32, root_lba: 0, root_sectors: 0, clusters: 0, label: [0; 12], label_len: 0, bytes: 0, gen: 0 };

impl Vol {
    /// The filesystem, for people.
    pub fn fs_name(&self) -> &'static str {
        if self.kind == KIND_EXFAT {
            "exFAT"
        } else if self.fat_bits == 32 {
            "FAT32"
        } else if self.fat_bits == 16 {
            "FAT16"
        } else {
            "FAT12"
        }
    }
}

static mut GEN: u32 = 0;

/// A file or directory on a volume.
#[derive(Clone, Copy)]
pub struct Node {
    pub vol: u8,
    pub dir: bool,
    pub first: u32,
    pub size: u64,
    /// exFAT: the clusters are contiguous (no FAT chain)
    pub nofat: bool,
    /// the volume's root
    pub root: bool,
}

/// One directory entry as a listing or lookup sees it.
pub struct Ent {
    pub name: [u8; 255],
    pub len: usize,
    pub node: Node,
}

static mut VOLS: [Vol; MAX_MEDIA] = [NO_VOL; MAX_MEDIA];
static mut CACHE_TAG: [(u8, u64); CACHE_N] = [(0xFF, 0); CACHE_N];
static mut CACHE: [[u8; SECTOR_MAX]; CACHE_N] = [[0; SECTOR_MAX]; CACHE_N];
static mut CACHE_NEXT: usize = 0;
static mut SECTOR: [u8; SECTOR_MAX] = [0; SECTOR_MAX];

fn vol(i: usize) -> Vol {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(VOLS[i])) }
}

fn le16(b: &[u8], o: usize) -> u32 {
    b[o] as u32 | ((b[o + 1] as u32) << 8)
}
fn le32(b: &[u8], o: usize) -> u32 {
    le16(b, o) | (le16(b, o + 2) << 16)
}
fn le64(b: &[u8], o: usize) -> u64 {
    le32(b, o) as u64 | ((le32(b, o + 4) as u64) << 32)
}

/// A sector of volume `v` into `out` (bps bytes), through the cache.
fn sector(v: &Vol, lba: u64, out: &mut [u8]) -> bool {
    let vi = v.dev;
    let tags = unsafe { &mut *core::ptr::addr_of_mut!(CACHE_TAG) };
    let cache = unsafe { &mut *core::ptr::addr_of_mut!(CACHE) };
    let n = v.bps as usize;
    for i in 0..CACHE_N {
        if tags[i] == (vi, lba) {
            out[..n].copy_from_slice(&cache[i][..n]);
            return true;
        }
    }
    let slot = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(CACHE_NEXT)) } % CACHE_N;
    tags[slot] = (0xFF, 0);
    if !crate::usb::msc_read(v.dev as usize, v.lba0 + lba, 1, &mut cache[slot][..n]) {
        return false;
    }
    tags[slot] = (vi, lba);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(CACHE_NEXT), slot + 1) };
    out[..n].copy_from_slice(&cache[slot][..n]);
    true
}

fn drop_cache_of(dev: u8) {
    let tags = unsafe { &mut *core::ptr::addr_of_mut!(CACHE_TAG) };
    for t in tags.iter_mut() {
        if t.0 == dev {
            *t = (0xFF, 0);
        }
    }
}

// ---------------------------------------------------------------- chains
const EOC: u32 = 0x0FFF_FFF7;

/// The cluster after `c`, or EOC (a value past the volume's clusters is EOC too).
fn next_cluster(v: &Vol, c: u32) -> u32 {
    let n = next_cluster_raw(v, c);
    if n != EOC && n >= v.clusters.saturating_add(2) { EOC } else { n }
}

fn next_cluster_raw(v: &Vol, c: u32) -> u32 {
    let mut s = [0u8; SECTOR_MAX];
    let bps = v.bps as u64;
    match v.kind {
        KIND_EXFAT => {
            let off = c as u64 * 4;
            if !sector(v, v.fat_lba + off / bps, &mut s) {
                return EOC;
            }
            let n = le32(&s, (off % bps) as usize);
            if n >= 0xFFFF_FFF7 || n < 2 { EOC } else { n }
        }
        _ => match v.fat_bits {
            32 => {
                let off = c as u64 * 4;
                if !sector(v, v.fat_lba + off / bps, &mut s) {
                    return EOC;
                }
                let n = le32(&s, (off % bps) as usize) & 0x0FFF_FFFF;
                if n >= 0x0FFF_FFF7 || n < 2 { EOC } else { n }
            }
            16 => {
                let off = c as u64 * 2;
                if !sector(v, v.fat_lba + off / bps, &mut s) {
                    return EOC;
                }
                let n = le16(&s, (off % bps) as usize);
                if n >= 0xFFF7 || n < 2 { EOC } else { n }
            }
            _ => {
                let off = c as u64 * 3 / 2;
                if !sector(v, v.fat_lba + off / bps, &mut s) {
                    return EOC;
                }
                let i = (off % bps) as usize;
                let lo = s[i] as u32;
                let hi = if i + 1 < bps as usize {
                    s[i + 1] as u32
                } else {
                    let mut s2 = [0u8; SECTOR_MAX];
                    if !sector(v, v.fat_lba + off / bps + 1, &mut s2) {
                        return EOC;
                    }
                    s2[0] as u32
                };
                let raw = lo | (hi << 8);
                let n = if c & 1 == 1 { raw >> 4 } else { raw & 0xFFF };
                if n >= 0xFF7 || n < 2 { EOC } else { n }
            }
        },
    }
}

fn cluster_lba(v: &Vol, c: u32) -> u64 {
    v.data_lba + (c as u64 - 2) * v.spc as u64
}

/// The `idx`-th cluster of a node's chain (contiguous when nofat).
fn cluster_at(v: &Vol, n: &Node, idx: u32) -> u32 {
    if n.nofat {
        return n.first + idx;
    }
    let mut c = n.first;
    for _ in 0..idx {
        c = next_cluster(v, c);
        if c == EOC {
            return EOC;
        }
    }
    c
}

// ---------------------------------------------------------------- directories
/// Walk a directory's entries: `f` sees each 32-byte raw entry and its
/// index; stops when `f` returns true (found) or the directory ends.
fn walk_raw(v: &Vol, d: &Node, f: &mut dyn FnMut(&[u8], u32) -> bool) {
    let mut s = [0u8; SECTOR_MAX];
    let bps = v.bps as usize;
    let mut idx = 0u32;
    if v.kind == KIND_FAT && d.root && v.fat_bits != 32 {
        for k in 0..v.root_sectors as u64 {
            if !sector(v, v.root_lba + k, &mut s) {
                return;
            }
            for e in 0..bps / 32 {
                let raw = &s[e * 32..e * 32 + 32];
                if raw[0] == 0 {
                    return;
                }
                if f(raw, idx) {
                    return;
                }
                idx += 1;
            }
        }
        return;
    }
    let mut c = d.first;
    let mut hops = 0u32;
    while c != EOC && hops < 1_000_000 {
        let lba = cluster_lba(v, c);
        for k in 0..v.spc as u64 {
            if !sector(v, lba + k, &mut s) {
                return;
            }
            for e in 0..bps / 32 {
                let raw = &s[e * 32..e * 32 + 32];
                if raw[0] == 0 {
                    return;
                }
                if f(raw, idx) {
                    return;
                }
                idx += 1;
            }
        }
        c = if d.nofat { if (hops + 1) as u64 * (v.spc as u64 * v.bps as u64) >= d.size { EOC } else { c + 1 } } else { next_cluster(v, c) };
        hops += 1;
    }
}

/// UTF-16 code unit into UTF-8 (BMP; surrogates become '?').
fn put_utf8(out: &mut [u8; 255], len: &mut usize, u: u32) {
    let push = |out: &mut [u8; 255], len: &mut usize, b: u8| {
        if *len < 255 {
            out[*len] = b;
            *len += 1;
        }
    };
    if u == 0 {
        return;
    }
    if (0xD800..0xE000).contains(&u) {
        push(out, len, b'?');
    } else if u < 0x80 {
        push(out, len, u as u8);
    } else if u < 0x800 {
        push(out, len, 0xC0 | (u >> 6) as u8);
        push(out, len, 0x80 | (u & 0x3F) as u8);
    } else {
        push(out, len, 0xE0 | (u >> 12) as u8);
        push(out, len, 0x80 | ((u >> 6) & 0x3F) as u8);
        push(out, len, 0x80 | (u & 0x3F) as u8);
    }
}

fn eq_nocase(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
}

/// Every listed entry of `d` (files and subdirectories, no dot entries, no
/// labels), in order, through `f(index, entry)`; stops when `f` returns true.
fn walk(v: &Vol, d: &Node, f: &mut dyn FnMut(u32, &Ent) -> bool) {
    let vol_i = d.vol;
    let mut nth = 0u32;
    match v.kind {
        KIND_EXFAT => {
            let mut ent = Ent { name: [0; 255], len: 0, node: Node { vol: vol_i, dir: false, first: 0, size: 0, nofat: false, root: false } };
            let mut secondaries = 0u8;
            let mut names_left = 0usize;
            let mut in_set = false;
            let mut stop = false;
            walk_raw(v, d, &mut |raw, _| {
                match raw[0] {
                    0x85 => {
                        secondaries = raw[1];
                        ent.len = 0;
                        ent.node = Node { vol: vol_i, dir: le16(raw, 4) & 0x10 != 0, first: 0, size: 0, nofat: false, root: false };
                        in_set = true;
                        names_left = 0;
                    }
                    0xC0 if in_set => {
                        ent.node.nofat = raw[1] & 2 != 0;
                        ent.node.first = le32(raw, 20);
                        ent.node.size = le64(raw, 24);
                        names_left = raw[3] as usize;
                        secondaries = secondaries.saturating_sub(1);
                    }
                    0xC1 if in_set => {
                        for k in 0..15 {
                            if names_left == 0 {
                                break;
                            }
                            put_utf8(&mut ent.name, &mut ent.len, le16(raw, 2 + k * 2));
                            names_left -= 1;
                        }
                        secondaries = secondaries.saturating_sub(1);
                        if secondaries == 0 {
                            in_set = false;
                            if ent.node.first >= 2 || ent.node.size == 0 {
                                if ent.node.size == 0 && !ent.node.dir {
                                    ent.node.nofat = true;
                                }
                                stop = f(nth, &ent);
                                nth += 1;
                            }
                        }
                    }
                    _ => {}
                }
                stop
            });
        }
        _ => {
            let mut lfn = [0u32; 260];
            let mut lfn_len = 0usize;
            let mut have_lfn = false;
            let mut stop = false;
            walk_raw(v, d, &mut |raw, _| {
                if raw[0] == 0xE5 {
                    have_lfn = false;
                    return false;
                }
                let attr = raw[11];
                if attr & 0x0F == 0x0F {
                    // long name piece: sequence 1 is the first 13 characters
                    let seq = (raw[0] & 0x1F) as usize;
                    if raw[0] & 0x40 != 0 {
                        lfn = [0; 260];
                        lfn_len = seq * 13;
                    }
                    if seq >= 1 && seq <= 20 {
                        let base = (seq - 1) * 13;
                        let offs = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
                        for (k, o) in offs.iter().enumerate() {
                            lfn[base + k] = le16(raw, *o);
                        }
                        have_lfn = true;
                    }
                    return false;
                }
                if attr & 0x08 != 0 || raw[0] == b'.' {
                    have_lfn = false;
                    return false;
                }
                let mut ent = Ent { name: [0; 255], len: 0, node: Node { vol: vol_i, dir: attr & 0x10 != 0, first: (le16(raw, 20) << 16) | le16(raw, 26), size: le32(raw, 28) as u64, nofat: false, root: false } };
                if have_lfn {
                    for k in 0..lfn_len.min(260) {
                        if lfn[k] == 0 || lfn[k] == 0xFFFF {
                            break;
                        }
                        put_utf8(&mut ent.name, &mut ent.len, lfn[k]);
                    }
                }
                if ent.len == 0 {
                    // the short name: 8 + 3, trailing blanks dropped, lower case as sticks show it
                    for k in 0..8 {
                        if raw[k] != b' ' {
                            put_utf8(&mut ent.name, &mut ent.len, raw[k].to_ascii_lowercase() as u32);
                        }
                    }
                    if raw[8] != b' ' {
                        put_utf8(&mut ent.name, &mut ent.len, b'.' as u32);
                        for k in 8..11 {
                            if raw[k] != b' ' {
                                put_utf8(&mut ent.name, &mut ent.len, raw[k].to_ascii_lowercase() as u32);
                            }
                        }
                    }
                }
                have_lfn = false;
                if v.fat_bits != 32 {
                    ent.node.first &= 0xFFFF;
                }
                stop = f(nth, &ent);
                nth += 1;
                stop
            });
        }
    }
}

// ---------------------------------------------------------------- the API
pub fn volume(i: usize) -> Option<Vol> {
    if i < MAX_MEDIA && vol(i).live { Some(vol(i)) } else { None }
}

fn root_of(i: usize) -> Node {
    let v = vol(i);
    Node { vol: i as u8, dir: true, first: v.root_clus, size: 0, nofat: false, root: true }
}

/// The root folder of volume `i`, while it is mounted.
pub fn root(i: usize) -> Option<Node> {
    if i < MAX_MEDIA && vol(i).live { Some(root_of(i)) } else { None }
}

/// Entries `start..start + max` of a directory through `f`, in one walk;
/// true when the directory has more after them.
pub fn list(d: &Node, start: u32, max: u32, f: &mut dyn FnMut(&Ent)) -> bool {
    if d.vol as usize >= MAX_MEDIA {
        return false;
    }
    let v = vol(d.vol as usize);
    if !v.live {
        return false;
    }
    let mut more = false;
    walk(&v, d, &mut |n, e| {
        if n < start {
            return false;
        }
        if n >= start.saturating_add(max) {
            more = true;
            return true;
        }
        f(e);
        false
    });
    more
}

/// "usbN" -> the volume index; "usb" -> the first stick in.
fn vol_index(name: &[u8]) -> Option<usize> {
    if name == b"usb" {
        return (0..MAX_MEDIA).find(|&i| vol(i).live);
    }
    if name.len() == 4 && &name[..3] == b"usb" && (b'1'..=b'4').contains(&name[3]) {
        let i = (name[3] - b'1') as usize;
        if vol(i).live {
            return Some(i);
        }
    }
    None
}

/// The node at a normalized path below /media ("usb1/docs/a.txt"); an empty
/// path is /media itself (None here: the caller lists the volumes).
pub fn lookup(path: &[u8]) -> Option<Node> {
    let mut parts = path.split(|&b| b == b'/').filter(|p| !p.is_empty());
    let first = parts.next()?;
    let vi = vol_index(first)?;
    let mut cur = root_of(vi);
    let v = vol(vi);
    for p in parts {
        if !cur.dir {
            return None;
        }
        let mut found: Option<Node> = None;
        walk(&v, &cur, &mut |_, e| {
            if eq_nocase(&e.name[..e.len], p) {
                found = Some(e.node);
                true
            } else {
                false
            }
        });
        cur = found?;
    }
    Some(cur)
}

/// The `idx`-th entry of a directory, for listings.
pub fn entry_at(d: &Node, idx: u32) -> Option<Ent> {
    let v = vol(d.vol as usize);
    let mut out: Option<Ent> = None;
    walk(&v, d, &mut |n, e| {
        if n == idx {
            out = Some(Ent { name: e.name, len: e.len, node: e.node });
            true
        } else {
            false
        }
    });
    out
}

/// Bytes of a file from `off`, into `buf`; short at the end of the file.
pub fn read(n: &Node, off: u64, buf: &mut [u8]) -> usize {
    if n.dir || off >= n.size {
        return 0;
    }
    let v = vol(n.vol as usize);
    let cb = v.spc as u64 * v.bps as u64;
    let want = buf.len().min((n.size - off) as usize);
    let mut done = 0usize;
    let mut s = [0u8; SECTOR_MAX];
    while done < want {
        let pos = off + done as u64;
        let c = cluster_at(&v, n, (pos / cb) as u32);
        if c == EOC {
            break;
        }
        let in_c = pos % cb;
        let lba = cluster_lba(&v, c) + in_c / v.bps as u64;
        let in_s = (in_c % v.bps as u64) as usize;
        let take = (v.bps as usize - in_s).min(want - done);
        if in_s == 0 && take == v.bps as usize {
            if !crate::usb::msc_read(v.dev as usize, v.lba0 + lba, 1, &mut buf[done..done + take]) {
                break;
            }
        } else {
            if !sector(&v, lba, &mut s) {
                break;
            }
            buf[done..done + take].copy_from_slice(&s[in_s..in_s + take]);
        }
        done += take;
    }
    done
}

/// The most that one run of neighbouring clusters asks of the stick at once.
const RUN_BYTES: usize = 128 * 1024;

/// A whole file into `out`, in one walk of its chain: clusters that follow
/// each other on the stick come in one request (megabytes in a second or
/// two, where read() walks the chain again for every sector). Returns the
/// bytes read: the file's size when all of it came and fitted, less when the
/// stick stopped answering or the chain ended early.
pub fn read_whole(n: &Node, out: &mut [u8]) -> usize {
    if n.dir || n.vol as usize >= MAX_MEDIA {
        return 0;
    }
    let v = vol(n.vol as usize);
    if !v.live {
        return 0;
    }
    let want = n.size.min(out.len() as u64) as usize;
    let bps = v.bps as usize;
    let cb = v.spc as usize * bps;
    // the first cluster number past the volume: nothing is read from there on
    let top = v.clusters as u64 + 2;
    let after = |last: u32| -> u32 { if n.nofat { last.wrapping_add(1) } else { next_cluster(&v, last) } };
    let mut s = [0u8; SECTOR_MAX];
    let mut done = 0usize;
    let mut c = n.first;
    while done < want {
        if c == EOC || c < 2 || c as u64 >= top {
            break;
        }
        // this cluster and the ones the chain keeps right behind it
        let mut run = 1usize;
        let mut next = after(c);
        while next as u64 == c as u64 + run as u64 && (next as u64) < top && (run + 1) * cb <= RUN_BYTES && done + run * cb < want {
            run += 1;
            next = after(next);
        }
        let bytes = (run * cb).min(want - done);
        let whole = bytes / bps;
        let lba = cluster_lba(&v, c);
        if whole > 0 && !crate::usb::msc_read(v.dev as usize, v.lba0 + lba, whole, &mut out[done..done + whole * bps]) {
            break;
        }
        done += whole * bps;
        let tail = bytes - whole * bps;
        if tail > 0 {
            // the file's last sector, in part: through the sector buffer
            if !sector(&v, lba + whole as u64, &mut s) {
                break;
            }
            out[done..done + tail].copy_from_slice(&s[..tail]);
            done += tail;
        }
        c = next;
    }
    done
}

// ---------------------------------------------------------------- mounting
/// Parse a FAT or exFAT boot sector at `lba0`; Some(volume) when it is one.
pub fn parse_boot(bs: &[u8], lba0: u64, total_sectors_hint: u64) -> Option<Vol> {
    let mut v = NO_VOL;
    v.lba0 = lba0;
    if &bs[3..11] == b"EXFAT   " {
        let bps_shift = bs[108];
        let spc_shift = bs[109];
        if !(9..=12).contains(&bps_shift) || spc_shift > 25 {
            return None;
        }
        v.kind = KIND_EXFAT;
        v.bps = 1 << bps_shift;
        v.spc = 1 << spc_shift;
        v.fat_lba = le32(bs, 80) as u64;
        v.data_lba = le32(bs, 88) as u64;
        v.clusters = le32(bs, 92);
        v.root_clus = le32(bs, 96);
        v.bytes = le64(bs, 72) * v.bps as u64;
        return Some(v);
    }
    if bs[510] != 0x55 || bs[511] != 0xAA {
        return None;
    }
    let bps = le16(bs, 11);
    let spc = bs[13] as u32;
    if !(bps == 512 || bps == 1024 || bps == 2048 || bps == 4096) || spc == 0 || spc & (spc - 1) != 0 {
        return None;
    }
    let reserved = le16(bs, 14);
    let nfats = bs[16] as u32;
    let root_entries = le16(bs, 17);
    let total = if le16(bs, 19) != 0 { le16(bs, 19) } else { le32(bs, 32) };
    let fat_size = if le16(bs, 22) != 0 { le16(bs, 22) } else { le32(bs, 36) };
    if nfats == 0 || fat_size == 0 || reserved == 0 || total == 0 {
        return None;
    }
    v.kind = KIND_FAT;
    v.bps = bps;
    v.spc = spc;
    v.fat_lba = reserved as u64;
    let root_sectors = (root_entries * 32 + bps - 1) / bps;
    v.root_lba = reserved as u64 + nfats as u64 * fat_size as u64;
    v.root_sectors = root_sectors;
    v.data_lba = v.root_lba + root_sectors as u64;
    let data_sectors = total as u64 - v.data_lba;
    v.clusters = (data_sectors / spc as u64) as u32;
    v.fat_bits = if v.clusters < 4085 { 12 } else if v.clusters < 65525 { 16 } else { 32 };
    v.root_clus = if v.fat_bits == 32 { le32(bs, 44) } else { 0 };
    v.bytes = total as u64 * bps as u64;
    let _ = total_sectors_hint;
    Some(v)
}

/// Where the filesystem starts: the sector itself, or the first MBR
/// partition, or the first GPT partition.
fn find_fs(dev: usize) -> Option<Vol> {
    let s = unsafe { &mut *core::ptr::addr_of_mut!(SECTOR) };
    if !crate::usb::msc_read(dev, 0, 1, &mut s[..512]) {
        return None;
    }
    if let Some(v) = parse_boot(&s[..512], 0, 0) {
        return Some(v);
    }
    if s[510] != 0x55 || s[511] != 0xAA {
        return None;
    }
    let mut first_lba = 0u64;
    for p in 0..4 {
        let e = 0x1BE + p * 16;
        let ptype = s[e + 4];
        let lba = le32(s, e + 8) as u64;
        if ptype == 0xEE {
            // GPT: the first entry of the array (LBA 2)
            if crate::usb::msc_read(dev, 2, 1, &mut s[..512]) {
                let start = le64(s, 32);
                if start != 0 {
                    first_lba = start;
                }
            }
            break;
        }
        if ptype != 0 && lba != 0 {
            first_lba = lba;
            break;
        }
    }
    if first_lba == 0 {
        return None;
    }
    if !crate::usb::msc_read(dev, first_lba, 1, &mut s[..512]) {
        return None;
    }
    parse_boot(&s[..512], first_lba, 0)
}

/// A storage device appeared (usb.rs): mount its filesystem on the first
/// free /media/usbN. Logs the result.
pub fn mount(dev: usize) {
    let vols = unsafe { &mut *core::ptr::addr_of_mut!(VOLS) };
    let slot = match vols.iter().position(|v| !v.live) {
        Some(s) => s,
        None => {
            puts("    media: no free /media slot\n");
            return;
        }
    };
    let mut v = match find_fs(dev) {
        Some(v) => v,
        None => {
            puts("    media: no FAT or exFAT filesystem found on the device\n");
            return;
        }
    };
    v.dev = dev as u8;
    v.live = true;
    let g = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(GEN)) }.wrapping_add(1);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(GEN), g) };
    v.gen = g;
    vols[slot] = v;
    // the label, from the root directory
    if v.kind == KIND_FAT {
        let root = root_of(slot);
        let mut label = [0u8; 12];
        let mut n = 0usize;
        walk_raw(&v, &root, &mut |raw, _| {
            if raw[11] & 0x0F != 0x0F && raw[11] & 0x08 != 0 && raw[0] != 0xE5 {
                for k in 0..11 {
                    if raw[k] != b' ' {
                        label[n] = raw[k];
                        n += 1;
                    }
                }
                return true;
            }
            false
        });
        vols[slot].label = label;
        vols[slot].label_len = n;
    }
    puts("    media: /media/usb");
    put_dec(slot as u32 + 1);
    puts(if v.kind == KIND_EXFAT { ": exFAT, " } else if v.fat_bits == 32 { ": FAT32, " } else { ": FAT, " });
    put_dec((v.bytes / (1024 * 1024)) as u32);
    puts(" MiB");
    if vols[slot].label_len > 0 {
        puts(", label ");
        let l = vols[slot].label_len;
        crate::put_bytes(&vols[slot].label[..l]);
    }
    puts(", read-only\n");
}

/// Volume `i`'s place on its device, for HOM3OS's own writes (update.rs):
/// (the device's slot, the volume's first sector). FAT volumes only; for
/// programs every volume stays read-only.
pub fn fat_place(i: usize) -> Option<(usize, u64)> {
    let v = volume(i)?;
    if v.kind != KIND_FAT {
        return None;
    }
    Some((v.dev as usize, v.lba0))
}

/// HOM3OS wrote to the device (update.rs): the sectors cached from it are
/// dropped, so a listing or a program reads what is there now.
pub fn written(dev: usize) {
    drop_cache_of(dev as u8);
}

/// The device went away: its volume unmounted, its cached sectors dropped.
pub fn unmount_dev(dev: usize) {
    let vols = unsafe { &mut *core::ptr::addr_of_mut!(VOLS) };
    for (i, v) in vols.iter_mut().enumerate() {
        if v.live && v.dev as usize == dev {
            *v = NO_VOL;
            puts("    media: /media/usb");
            put_dec(i as u32 + 1);
            puts(" removed\n");
        }
    }
    drop_cache_of(dev as u8);
}
