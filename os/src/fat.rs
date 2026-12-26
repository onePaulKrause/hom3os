//! A small FAT16 / FAT32 reader for the boot partition (HOM3BOOT): 8.3 names
//! only (the files HOM3OS reads are named to fit), cluster chains followed and
//! read in long runs. Read-only.

use crate::sd::{self, Card};

pub struct Fat {
    spc: u64,          // sectors per cluster
    fat_lba: u64,      // first FAT
    root_lba: u64,     // FAT16 root directory
    root_sectors: u64, // FAT16 root directory size
    root_clus: u32,    // FAT32 root directory cluster
    data_lba: u64,     // cluster 2
    fat32: bool,
}

/// A directory entry that matched: (first cluster, size in bytes, is a directory).
pub type Entry = (u32, u32, bool);

fn b(s: &[u32; 128], i: usize) -> u8 {
    ((s[i / 4] >> ((i % 4) * 8)) & 0xFF) as u8
}
fn le16(s: &[u32; 128], i: usize) -> u32 {
    b(s, i) as u32 | ((b(s, i + 1) as u32) << 8)
}
fn le32(s: &[u32; 128], i: usize) -> u32 {
    le16(s, i) | (le16(s, i + 2) << 16)
}

/// "name.ext" (or "name") as the directory stores it: 11 upper-case bytes.
pub fn name83(name: &str) -> [u8; 11] {
    let mut out = [b' '; 11];
    let (base, ext) = match name.find('.') {
        Some(p) => (&name[..p], &name[p + 1..]),
        None => (name, ""),
    };
    for (i, ch) in base.bytes().take(8).enumerate() {
        out[i] = ch.to_ascii_uppercase();
    }
    for (i, ch) in ext.bytes().take(3).enumerate() {
        out[8 + i] = ch.to_ascii_uppercase();
    }
    out
}

impl Fat {
    /// The filesystem whose boot sector is at `part` (the partition's first sector).
    pub fn open(c: &Card, part: u64) -> Result<Fat, &'static str> {
        let mut s = [0u32; 128];
        sd::read_block(c, part, &mut s).map_err(|_| "boot sector unreadable")?;
        if b(&s, 510) != 0x55 || b(&s, 511) != 0xAA || le16(&s, 11) != 512 {
            return Err("not a FAT boot sector");
        }
        let spc = b(&s, 13) as u64;
        let reserved = le16(&s, 14) as u64;
        let nfats = b(&s, 16) as u64;
        let root_entries = le16(&s, 17) as u64;
        let total = if le16(&s, 19) != 0 { le16(&s, 19) as u64 } else { le32(&s, 32) as u64 };
        let fat_sz = if le16(&s, 22) != 0 { le16(&s, 22) as u64 } else { le32(&s, 36) as u64 };
        if spc == 0 || nfats == 0 || fat_sz == 0 || total == 0 {
            return Err("FAT geometry");
        }
        let root_sectors = (root_entries * 32 + 511) / 512;
        let fat_lba = part + reserved;
        let root_lba = fat_lba + nfats * fat_sz;
        let data_lba = root_lba + root_sectors;
        let clusters = (total - (reserved + nfats * fat_sz + root_sectors)) / spc;
        if clusters < 4085 {
            return Err("FAT12 is not supported");
        }
        Ok(Fat { spc, fat_lba, root_lba, root_sectors, root_clus: le32(&s, 44), data_lba, fat32: clusters >= 65525 })
    }

    fn cluster_lba(&self, n: u32) -> u64 {
        self.data_lba + (n as u64 - 2) * self.spc
    }

    /// The cluster after `n` in its chain, or None at the chain's end.
    fn next(&self, c: &Card, n: u32) -> Result<Option<u32>, &'static str> {
        let off = if self.fat32 { n as u64 * 4 } else { n as u64 * 2 };
        let mut s = [0u32; 128];
        sd::read_block(c, self.fat_lba + off / 512, &mut s).map_err(|_| "FAT unreadable")?;
        let i = (off % 512) as usize;
        let v = if self.fat32 { le32(&s, i) & 0x0FFF_FFFF } else { le16(&s, i) };
        let end = if self.fat32 { v >= 0x0FFF_FFF8 } else { v >= 0xFFF8 };
        if end || v < 2 {
            Ok(None)
        } else {
            Ok(Some(v))
        }
    }

    /// Look `name` (8.3) up in a directory: the root (None) or one given by its
    /// first cluster.
    pub fn find(&self, c: &Card, dir: Option<u32>, name: &str) -> Result<Option<Entry>, &'static str> {
        let want = name83(name);
        let mut s = [0u32; 128];
        let scan = |s: &[u32; 128]| -> Option<Option<Entry>> {
            for e in 0..16 {
                let o = e * 32;
                let first = b(s, o);
                if first == 0 {
                    return Some(None); // end of the directory
                }
                let attr = b(s, o + 11);
                if first == 0xE5 || attr & 0x0F == 0x0F || attr & 0x08 != 0 {
                    continue; // deleted, a long-name piece, the volume label
                }
                if (0..11).all(|i| b(s, o + i) == want[i]) {
                    let mut clus = le16(s, o + 26);
                    if self.fat32 {
                        clus |= le16(s, o + 20) << 16;
                    }
                    return Some(Some((clus, le32(s, o + 28), attr & 0x10 != 0)));
                }
            }
            None
        };
        match (dir, self.fat32) {
            (None, false) => {
                for k in 0..self.root_sectors {
                    sd::read_block(c, self.root_lba + k, &mut s).map_err(|_| "directory unreadable")?;
                    if let Some(r) = scan(&s) {
                        return Ok(r);
                    }
                }
            }
            (d, _) => {
                let mut clus = match d {
                    Some(n) => n,
                    None => self.root_clus,
                };
                loop {
                    for k in 0..self.spc {
                        sd::read_block(c, self.cluster_lba(clus) + k, &mut s).map_err(|_| "directory unreadable")?;
                        if let Some(r) = scan(&s) {
                            return Ok(r);
                        }
                    }
                    match self.next(c, clus)? {
                        Some(n) => clus = n,
                        None => break,
                    }
                }
            }
        }
        Ok(None)
    }

    /// A file's bytes into memory at `dst` (4-byte aligned, `cap` bytes available,
    /// at least the size rounded up to a cluster): follows the chain, reading
    /// consecutive clusters in one go. Returns the bytes read.
    pub fn read_to(&self, c: &Card, first: u32, size: u32, dst: usize, cap: usize) -> Result<usize, &'static str> {
        let cluster_bytes = (self.spc * 512) as usize;
        let need = (size as usize + cluster_bytes - 1) / cluster_bytes * cluster_bytes;
        if need > cap {
            return Err("file larger than the space for it");
        }
        if size == 0 {
            return Ok(0);
        }
        let mut done = 0usize;
        let mut clus = first;
        loop {
            // a run of consecutive clusters
            let mut run = 1u32;
            let mut last = clus;
            let mut after = self.next(c, clus)?;
            while let Some(n) = after {
                if n != last + 1 || done + (run as usize + 1) * cluster_bytes > need {
                    break;
                }
                run += 1;
                last = n;
                after = self.next(c, n)?;
            }
            let mut lba = self.cluster_lba(clus);
            let mut left = run as u64 * self.spc;
            while left > 0 {
                let n = left.min(256) as usize;
                let buf = unsafe { core::slice::from_raw_parts_mut((dst + done) as *mut u32, n * 128) };
                sd::read_blocks(c, lba, n, buf).map_err(|_| "file unreadable")?;
                lba += n as u64;
                left -= n as u64;
                done += n * 512;
            }
            if done >= need {
                break;
            }
            match after {
                Some(n) => clus = n,
                None => break,
            }
        }
        Ok(done.min(size as usize))
    }
}
