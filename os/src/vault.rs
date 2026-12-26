//! The vault: one 512-byte record on the disk, in HOM3OS's own region behind
//! every partition. It holds the PIN's check value (salted, iterated SHA-256)
//! and the theme. The PIN closes the screen; it encrypts nothing. Nothing else
//! on the disk is touched; the region lies after the last partition with a
//! margin of 1 GiB, or in HOM3OS's own partition where the table has one, and
//! never inside another.

use crate::sd::{self, Card};
use crate::sha256;

const MAGIC: [u8; 8] = *b"HOM3KVL1";
const ITER: u32 = 20_000;
const MARGIN_SECTORS: u64 = 2 * 1024 * 1024; // 1 GiB

#[derive(Clone, Copy)]
pub struct Record {
    pub salt: [u8; 16],
    pub check: [u8; 32],
    pub theme: u8,
}

fn bytes(sec: &[u32; 128], i: usize) -> u8 {
    ((sec[i / 4] >> ((i % 4) * 8)) & 0xFF) as u8
}

fn le64(sec: &[u32; 128], i: usize) -> u64 {
    let mut v = 0u64;
    for k in 0..8 {
        v |= (bytes(sec, i + k) as u64) << (8 * k);
    }
    v
}

/// Highest LBA used by a GPT partition (header at LBA 1), or 0 without GPT.
/// Sectors HOM3OS's region needs: the vault record, then two snapshot slots.
const REGION_SECTORS: u64 = crate::overlay::OFFSET_SECTORS + 2 * crate::overlay::SLOT_SECTORS;

/// GPT entry name (UTF-16LE, 72 bytes at entry offset 56) equal to `want`.
fn gpt_named(s: &[u32; 128], off: usize, want: &[u8]) -> bool {
    let n = want.len();
    if 2 * n + 2 > 72 {
        return false;
    }
    for i in 0..n {
        if bytes(s, off + 2 * i) != want[i] || bytes(s, off + 2 * i + 1) != 0 {
            return false;
        }
    }
    bytes(s, off + 2 * n) == 0 && bytes(s, off + 2 * n + 1) == 0
}

/// The GPT behind a protective MBR: the end of the last partition, and the
/// partition named "hom3os" (first, last) if the card has one (the dual image
/// gives HOM3OS's region its own partition so other systems' partitions can
/// sit after it and grow).
fn gpt_scan(c: &Card) -> Result<(u64, Option<(u64, u64)>), sd::SdErr> {
    gpt_scan_named(c, b"hom3os")
}

/// The GPT partition named `want` (first, last), if the card has one.
pub fn gpt_part(c: &Card, want: &[u8]) -> Result<Option<(u64, u64)>, sd::SdErr> {
    Ok(gpt_scan_named(c, want)?.1)
}

/// HOM3's boot partition: the one named "HOM3BOOT", else, on a card, the one
/// named "boot" (what the cards' base image calls it). On the module's eMMC
/// "boot" is Forlinx's own partition and never taken for HOM3's.
pub fn boot_part(c: &Card) -> Result<Option<(u64, u64)>, sd::SdErr> {
    match gpt_part(c, b"HOM3BOOT")? {
        Some(p) => Ok(Some(p)),
        None if c.emmc => Ok(None),
        None => gpt_part(c, b"boot"),
    }
}

/// HOM3's own partitions on the module's eMMC, by their names, in the order
/// the install lays them out.
pub const ON_EMMC: [&[u8]; 4] = [b"HOM3BOOT", b"hom3store", b"hom3os", b"hom3linux"];

/// Where HOM3OS may write on the eMMC it was started from: the four above
/// (first, one past the last), each there, inside the device, past the
/// module's first stage and its loader, none reaching into another. An error
/// says what is wrong, and nothing is to be written then.
pub fn own_spans(c: &Card) -> Result<[(u64, u64); 4], &'static str> {
    let mut out = [(0u64, 0u64); 4];
    for (k, name) in ON_EMMC.iter().enumerate() {
        let (first, last) = gpt_part(c, name).map_err(|_| "the partition table could not be read")?.ok_or("one of HOM3's four partitions is not in the table")?;
        if last < first || last >= c.blocks || first < 2 * crate::emmc::LOADER_LBA {
            return Err("one of HOM3's partitions is not where one can be");
        }
        out[k] = (first, last + 1);
    }
    for a in 0..4 {
        for b in 0..4 {
            if a != b && out[a].0 < out[b].1 && out[b].0 < out[a].1 {
                return Err("two of HOM3's partitions overlap");
            }
        }
    }
    Ok(out)
}

/// The card's first GPT partition (lowest first sector), if there is one.
pub fn gpt_first(c: &Card) -> Result<Option<(u64, u64)>, sd::SdErr> {
    let mut s = [0u32; 128];
    sd::read_block(c, 1, &mut s)?;
    if &[bytes(&s, 0), bytes(&s, 1), bytes(&s, 2), bytes(&s, 3), bytes(&s, 4), bytes(&s, 5), bytes(&s, 6), bytes(&s, 7)] != b"EFI PART" {
        return Ok(None);
    }
    let entries_lba = le64(&s, 72);
    let n = (le64(&s, 80) & 0xFFFF_FFFF) as usize;
    let esize = (le64(&s, 84) & 0xFFFF_FFFF) as usize;
    if esize < 128 || esize > 512 {
        return Ok(None);
    }
    let per_sector = 512 / esize;
    let sectors = (n.min(128) + per_sector - 1) / per_sector;
    let mut best: Option<(u64, u64)> = None;
    for k in 0..sectors as u64 {
        sd::read_block(c, entries_lba + k, &mut s)?;
        for e in 0..per_sector {
            let off = e * esize;
            let mut used = false;
            for i in 0..16 {
                if bytes(&s, off + i) != 0 {
                    used = true;
                }
            }
            if used {
                let first = le64(&s, off + 32);
                let last = le64(&s, off + 40);
                if best.map_or(true, |(f, _)| first < f) {
                    best = Some((first, last));
                }
            }
        }
    }
    Ok(best)
}

fn gpt_scan_named(c: &Card, want: &[u8]) -> Result<(u64, Option<(u64, u64)>), sd::SdErr> {
    let mut s = [0u32; 128];
    sd::read_block(c, 1, &mut s)?;
    if &[bytes(&s, 0), bytes(&s, 1), bytes(&s, 2), bytes(&s, 3), bytes(&s, 4), bytes(&s, 5), bytes(&s, 6), bytes(&s, 7)] != b"EFI PART" {
        return Ok((0, None));
    }
    let entries_lba = le64(&s, 72);
    let n = (le64(&s, 80) & 0xFFFF_FFFF) as usize;
    let esize = (le64(&s, 84) & 0xFFFF_FFFF) as usize;
    if esize < 128 || esize > 512 {
        return Ok((0, None));
    }
    let per_sector = 512 / esize;
    let sectors = (n.min(128) + per_sector - 1) / per_sector;
    let mut end = 0u64;
    let mut named = None;
    for k in 0..sectors as u64 {
        sd::read_block(c, entries_lba + k, &mut s)?;
        for e in 0..per_sector {
            let off = e * esize;
            // type GUID all zero = unused entry
            let mut used = false;
            for i in 0..16 {
                if bytes(&s, off + i) != 0 {
                    used = true;
                }
            }
            if used {
                let first = le64(&s, off + 32);
                let last = le64(&s, off + 40);
                if last + 1 > end {
                    end = last + 1;
                }
                if gpt_named(&s, off + 56, want) {
                    named = Some((first, last));
                }
            }
        }
    }
    Ok((end, named))
}

/// Where the record lives: the partition named "hom3os" if the card has one;
/// otherwise after the partitions plus the margin, 1 MiB aligned.
pub fn region_lba(c: &Card, sector0: &[u32; 128]) -> Result<u64, sd::SdErr> {
    let mut end = sd::mbr_end(sector0);
    for (t, _, _) in sd::mbr_partitions(sector0).iter() {
        if *t == 0xEE {
            let (e, named) = gpt_scan(c)?;
            if let Some((first, last)) = named {
                // the card names HOM3OS's region: exactly there, and only if it fits
                if last < first || last + 1 - first < REGION_SECTORS || last >= c.blocks {
                    return Err(sd::SdErr::Unsupported);
                }
                return Ok(first);
            }
            end = e;
        }
    }
    let lba = (end + MARGIN_SECTORS + 2047) & !2047;
    if lba + 8 > c.blocks {
        return Err(sd::SdErr::Unsupported);
    }
    Ok(lba)
}

fn check_value(pin: &[u8], salt: &[u8; 16]) -> [u8; 32] {
    let mut h = sha256::Sha256::new();
    h.update(salt);
    h.update(pin);
    let mut d = h.finish();
    for _ in 1..ITER {
        let mut h = sha256::Sha256::new();
        h.update(&d);
        h.update(salt);
        d = h.finish();
    }
    d
}

pub fn load(c: &Card, lba: u64) -> Result<Option<Record>, sd::SdErr> {
    let mut s = [0u32; 128];
    sd::read_block(c, lba, &mut s)?;
    for i in 0..8 {
        if bytes(&s, i) != MAGIC[i] {
            return Ok(None);
        }
    }
    let mut r = Record { salt: [0; 16], check: [0; 32], theme: bytes(&s, 60) };
    for i in 0..16 {
        r.salt[i] = bytes(&s, 12 + i);
    }
    for i in 0..32 {
        r.check[i] = bytes(&s, 28 + i);
    }
    Ok(Some(r))
}

pub fn save(c: &Card, lba: u64, r: &Record) -> Result<(), sd::SdErr> {
    let mut b = [0u8; 512];
    b[..8].copy_from_slice(&MAGIC);
    b[8] = 1; // version
    b[12..28].copy_from_slice(&r.salt);
    b[28..60].copy_from_slice(&r.check);
    b[60] = r.theme;
    let d = sha256::digest(&b[..64]);
    b[64..96].copy_from_slice(&d); // record checksum
    let mut s = [0u32; 128];
    for i in 0..128 {
        s[i] = u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
    }
    sd::write_block(c, lba, &s)
}

pub fn erase(c: &Card, lba: u64) -> Result<(), sd::SdErr> {
    sd::write_block(c, lba, &[0u32; 128])
}

/// Salt from the counter and the card serial: unique enough for a PIN check.
pub fn new_record(c: &Card, pin: &[u8], theme: u8) -> Record {
    let t = crate::time::cntpct();
    let mut salt = [0u8; 16];
    salt[..8].copy_from_slice(&t.to_le_bytes());
    salt[8..12].copy_from_slice(&c.cid[0].to_le_bytes());
    salt[12..16].copy_from_slice(&c.cid[1].to_le_bytes());
    let d = sha256::digest(&salt);
    salt.copy_from_slice(&d[..16]);
    Record { salt, check: check_value(pin, &salt), theme }
}

pub fn verify(r: &Record, pin: &[u8]) -> bool {
    check_value(pin, &r.salt) == r.check
}
