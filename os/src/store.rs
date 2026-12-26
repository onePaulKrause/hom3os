//! Program store on the SD card: a fixed region from sector 700416, written
//! when the card is made. Layout:
//! one 512-byte header per file slot (up to 8 slots, 4 KiB apart at the
//! start), payloads after them. Header: magic "HOM3KPRG", name (64 bytes),
//! payload LBA (u64), size (u64), sha256 (32). Files are read into the
//! program cache region and verified before they run.
//!
//! The payloads' places in the headers are sectors of a card, where the store
//! begins at sector 700416. On the module's eMMC it begins elsewhere (its
//! partition's first sector, `set_base`), and each place is counted from there.

use crate::sd::{self, Card};
use crate::sha256;
use core::sync::atomic::{AtomicU64, Ordering};

/// Where the store begins on a card, and what its headers count from.
pub const STORE_LBA: u64 = 700_416;
/// Where it begins on this start's disk.
static BASE: AtomicU64 = AtomicU64::new(STORE_LBA);

pub fn base() -> u64 {
    BASE.load(Ordering::Acquire)
}

/// The store begins at this sector (the eMMC's hom3store partition).
pub fn set_base(lba: u64) {
    BASE.store(lba, Ordering::Release);
}
pub const SLOTS: usize = 8;
const MAGIC: &[u8; 8] = b"HOM3KPRG";

#[derive(Clone, Copy)]
pub struct Entry {
    pub name: [u8; 64],
    pub name_len: usize,
    pub lba: u64,
    pub size: u64,
    pub sha: [u8; 32],
}

pub fn cache() -> (usize, usize) {
    (crate::proc::CACHE_BASE, crate::proc::CACHE_END)
}

fn byte(sec: &[u32; 128], i: usize) -> u8 {
    ((sec[i / 4] >> ((i % 4) * 8)) & 0xFF) as u8
}

fn le64(sec: &[u32; 128], i: usize) -> u64 {
    let mut v = 0u64;
    for k in 0..8 {
        v |= (byte(sec, i + k) as u64) << (8 * k);
    }
    v
}

/// Read slot headers; returns the number of valid entries.
pub fn list(c: &Card, out: &mut [Entry; SLOTS]) -> Result<usize, sd::SdErr> {
    let mut n = 0;
    let mut sec = [0u32; 128];
    for slot in 0..SLOTS {
        sd::read_block(c, base() + (slot as u64) * 8, &mut sec)?;
        let mut ok = true;
        for i in 0..8 {
            if byte(&sec, i) != MAGIC[i] {
                ok = false;
            }
        }
        let at = le64(&sec, 72);
        if !ok || at < STORE_LBA {
            continue;
        }
        let mut e = Entry { name: [0; 64], name_len: 0, lba: at - STORE_LBA + base(), size: le64(&sec, 80), sha: [0; 32] };
        for i in 0..64 {
            e.name[i] = byte(&sec, 8 + i);
        }
        e.name_len = e.name.iter().position(|&b| b == 0).unwrap_or(64);
        for i in 0..32 {
            e.sha[i] = byte(&sec, 88 + i);
        }
        out[n] = e;
        n += 1;
    }
    Ok(n)
}

pub fn find(c: &Card, name: &str) -> Result<Option<Entry>, sd::SdErr> {
    let mut all = [Entry { name: [0; 64], name_len: 0, lba: 0, size: 0, sha: [0; 32] }; SLOTS];
    let n = list(c, &mut all)?;
    for e in all.iter().take(n) {
        if &e.name[..e.name_len] == name.as_bytes() {
            return Ok(Some(*e));
        }
    }
    Ok(None)
}

/// Load a store file into the cache and verify it. Tries the fast data clock
/// first and falls back to the safe one on a data error. Returns the slice.
pub fn load(c: &Card, e: &Entry) -> Result<&'static [u8], &'static str> {
    let (cs, ce) = cache();
    if e.size as usize > ce - cs {
        return Err("file larger than the program cache");
    }
    let sectors = ((e.size + 511) / 512) as usize;
    let dst = unsafe { core::slice::from_raw_parts_mut(cs as *mut u32, ((sectors * 512) + 3) / 4) };
    let mut div_try = [sd::data_div(), 4];
    let mut last = "";
    for div in div_try.iter_mut() {
        if sd::set_data_div(*div).is_err() {
            continue;
        }
        let mut done = 0usize;
        let mut good = true;
        while done < sectors {
            let n = (sectors - done).min(256);
            if sd::read_blocks(c, e.lba + done as u64, n, &mut dst[done * 128..(done + n) * 128]).is_err() {
                good = false;
                break;
            }
            done += n;
        }
        if good {
            let data = unsafe { core::slice::from_raw_parts(cs as *const u8, e.size as usize) };
            let d = sha256::digest(data);
            if d == e.sha {
                return Ok(data);
            }
            last = "sha256 mismatch after read";
        } else {
            last = "data error reading the store";
        }
    }
    let _ = sd::set_data_div(4);
    Err(last)
}
