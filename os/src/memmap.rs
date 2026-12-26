//! The board's DRAM as the firmware's DDR init recorded it, for HOM3 Linux.
//!
//! Rockchip's DDR init (the rkbin TPL) leaves records ("ATAGs") in the 8 KiB
//! below 2 MiB; ATAG_DDR_MEM lists the DRAM banks: addresses first, then
//! sizes, then an optional hash over the tag. HOM3OS's own boot loader reports
//! only the low 4 GiB, so HOM3 Linux, started by HOM3OS, gets its memory map
//! from this record instead: all of the board's DRAM (16 GiB here), minus the
//! first 2 MiB (BL31's), the device window at 0xF000_0000, and the two small
//! areas the vendor boot loader leaves out as well (this gives the very map a
//! Linux started by that loader has). Anything that does not check out
//! (no record, a wrong hash, banks out of order or range) gives None, and the
//! caller keeps the boot device tree's map.
//!
//! Sources: U-Boot arch/arm/mach-rockchip/sdram.c (rockchip: sdram: Support
//! getting banks from TPL for rk3568 and rk3588), Rockchip's rk_atags.h.

use crate::mmio::rd;

pub const ATAGS_BASE: usize = 0x0020_0000 - 0x2000;
pub const ATAGS_END: usize = 0x0020_0000;
pub const ATAG_NONE: u32 = 0;
pub const ATAG_CORE: u32 = 0x5441_0001;
pub const ATAG_SERIAL: u32 = 0x5441_0050;
pub const ATAG_DDR_MEM: u32 = 0x5441_0052;
pub const ATAG_MAX: u32 = 0x5441_00FF;
const BANKS: usize = 20;
/// tag_ddr_mem: count, version, bank[20] (u64), flags, data[2], hash
const DDR_MEM_WORDS: usize = 2 + 2 * BANKS + 1 + 2 + 1;

/// Kept out of the map: BL31's first 2 MiB, the device window, and the two
/// areas the vendor boot loader leaves out.
pub const HOLES: [(u64, u64); 4] = [
    (0, 0x0020_0000),
    (0xF000_0000, 0x1_0000_0000),
    (0x3_FC00_0000, 0x3_FC50_0000),
    (0x3_FFF0_0000, 0x4_0000_0000),
];

/// Rockchip's js_hash over `len` bytes.
pub fn js_hash(bytes: impl Iterator<Item = u8>) -> u32 {
    let mut h: u32 = 0x47C6_A7E6;
    for b in bytes {
        h ^= (h << 5).wrapping_add(b as u32).wrapping_add(h >> 2);
    }
    h
}

fn w(a: usize) -> u32 {
    rd(a)
}

/// A u64 at `a` as two 32-bit reads (the record need not be 8-byte aligned,
/// and this window is mapped as device memory: aligned 32-bit reads only).
fn q(a: usize) -> u64 {
    (w(a) as u64) | ((w(a + 4) as u64) << 32)
}

/// Find ATAG_DDR_MEM: the tag's word address, or why not.
fn find_ddr_mem() -> Result<usize, &'static str> {
    let mut a = ATAGS_BASE;
    if w(a + 4) != ATAG_CORE {
        return Err("no core tag at the record's address");
    }
    while a + 8 <= ATAGS_END {
        let size = w(a) as usize;
        let magic = w(a + 4);
        if size == 0 {
            return Err("the tag list ends before a DDR tag");
        }
        if a + size * 4 > ATAGS_END {
            return Err("a tag runs past the record area");
        }
        if magic == ATAG_DDR_MEM {
            return if size >= 2 + DDR_MEM_WORDS { Ok(a) } else { Err("the DDR tag is too short") };
        }
        if !(magic == ATAG_NONE || magic == ATAG_CORE || (ATAG_SERIAL..=ATAG_MAX).contains(&magic)) {
            return Err("an unknown tag in the record");
        }
        a += size * 4;
    }
    Err("no DDR tag in the record")
}

/// The first words at the record's address, for the log when it is refused.
pub fn dump_head() {
    crate::puts("    memmap: words at the record's address:");
    for i in 0..8 {
        crate::puts(" ");
        crate::put_hex(w(ATAGS_BASE + i * 4) as u64);
    }
    crate::puts("\n");
}

/// The DRAM map for HOM3 Linux from the firmware's record, clipped by HOLES,
/// into `out` (at most 8 ranges, base and size). `floor` is the total the boot
/// device tree reports: a record claiming less is not used.
pub fn firmware_banks(out: &mut [(u64, u64); 8], floor: u64) -> Result<usize, &'static str> {
    let t = find_ddr_mem()?;
    let size_words = w(t) as usize;
    let hash = w(t + (size_words - 1) * 4);
    if hash != 0 {
        let len = (size_words - 1) * 4;
        let calc = js_hash((0..len).map(|i| (w(t + (i & !3)) >> ((i & 3) * 8)) as u8));
        if calc != hash {
            return Err("the DDR tag's hash does not match");
        }
    }
    let d = t + 8;
    let count = w(d) as usize;
    let mut banks = [(0u64, 0u64); BANKS];
    if count == 0 || count > 10 {
        return Err("the DDR tag's bank count is not 1 to 10");
    }
    for i in 0..count {
        banks[i] = (q(d + 8 + i * 8), q(d + 8 + (count + i) * 8));
    }
    crate::puts("    memmap: the firmware's DDR record, version ");
    crate::put_dec(w(d + 4));
    crate::puts(":");
    for &(b, s) in banks[..count].iter() {
        crate::puts(" ");
        crate::put_hex(b);
        crate::puts("+");
        crate::put_hex(s);
    }
    crate::puts("\n");
    clip(&banks[..count], floor, out)
}

/// True if the firmware's DDR record (hash checked) has one bank holding all of
/// [base, base + size): read at boot, quietly, before HOM3OS maps memory above
/// 4 GiB for HOM3 Linux inside HOM3OS (mmu.rs). No record, a wrong hash or a
/// bad count: false, and nothing above 4 GiB is mapped.
pub fn covers(base: u64, size: u64) -> bool {
    let t = match find_ddr_mem() {
        Ok(t) => t,
        Err(_) => return false,
    };
    let size_words = w(t) as usize;
    if size_words < 3 {
        return false;
    }
    let hash = w(t + (size_words - 1) * 4);
    if hash != 0 {
        let len = (size_words - 1) * 4;
        let calc = js_hash((0..len).map(|i| (w(t + (i & !3)) >> ((i & 3) * 8)) as u8));
        if calc != hash {
            return false;
        }
    }
    let d = t + 8;
    let count = w(d) as usize;
    if count == 0 || count > 10 {
        return false;
    }
    let end = match base.checked_add(size) {
        Some(e) => e,
        None => return false,
    };
    (0..count).any(|i| {
        let (b, s) = (q(d + 8 + i * 8), q(d + 8 + (count + i) * 8));
        b <= base && b.checked_add(s).map_or(false, |e| end <= e)
    }) && !HOLES.iter().any(|&(hs, he)| base < he && hs < end)
}

/// Validate the banks and cut HOLES out of them.
pub fn clip(banks: &[(u64, u64)], floor: u64, out: &mut [(u64, u64); 8]) -> Result<usize, &'static str> {
    let mut prev_end = 0u64;
    let mut total = 0u64;
    for &(base, size) in banks {
        // the firmware works in 1 MiB units (its first bank may begin inside
        // BL31's 2 MiB, which the holes cut away); the holes keep 2 MiB edges
        if size == 0 || base % 0x10_0000 != 0 || size % 0x10_0000 != 0 || base < prev_end {
            return Err("a bank is empty, not 1 MiB aligned, or out of order");
        }
        let end = base.checked_add(size).ok_or("a bank overflows")?;
        if end > 0x10_0000_0000 {
            return Err("a bank lies above 64 GiB");
        }
        prev_end = end;
        total += size;
    }
    if total < floor {
        return Err("the record claims less than the boot device tree");
    }
    let mut n = 0usize;
    for &(base, size) in banks {
        // the bank minus every hole, as up to a few pieces
        let mut pieces = [(base, base + size); 6];
        let mut np = 1usize;
        for &(hs, he) in HOLES.iter() {
            let mut next = [(0u64, 0u64); 6];
            let mut nn = 0usize;
            for &(s, e) in &pieces[..np] {
                if he <= s || hs >= e {
                    if nn < 6 {
                        next[nn] = (s, e);
                        nn += 1;
                    }
                    continue;
                }
                if hs > s && nn < 6 {
                    next[nn] = (s, hs);
                    nn += 1;
                }
                if he < e && nn < 6 {
                    next[nn] = (he, e);
                    nn += 1;
                }
            }
            pieces = next;
            np = nn;
        }
        for &(s, e) in &pieces[..np] {
            if e > s {
                if n >= out.len() {
                    return Err("more than 8 ranges after the holes");
                }
                out[n] = (s, e - s);
                n += 1;
            }
        }
    }
    if n == 0 {
        Err("nothing is left after the holes")
    } else {
        Ok(n)
    }
}
