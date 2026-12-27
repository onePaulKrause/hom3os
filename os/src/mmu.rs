//! MMU and caches. Identity map of the low 4 GB at 2 MB granularity.
//! Normal-cacheable where the device tree's /memory node says RAM lives,
//! Device-nGnRnE (no-execute) everywhere else. Works at EL2 (non-VHE, which
//! is how U-Boot hands over) and EL1. One window is Normal NON-cacheable: the
//! framebuffer, because the VOP reads DRAM directly and must see CPU writes
//! without cache maintenance.
//!
//! 4K granule, T0SZ=28 -> a 64 GB VA space walked from level 1 (64 entries):
//!   L1 0-3 -> four L2 tables for the low 4 GB; L2: 512 x 2 MB blocks each.
//!   L1 4-6 -> the 3 GB of DRAM from 0x1_0000_0000 as 1 GB blocks, normal
//!   memory, never executed: HOM3 Linux inside HOM3OS keeps most of its memory
//!   there (hv.rs), and its devices (vblk.rs, vinput.rs) reach its buffers
//!   through this map. Mapped only at EL2 and only when the firmware's DDR
//!   record (memmap.rs) shows that memory is there; otherwise those entries
//!   stay empty and the guest keeps 512 MiB.

#[repr(C, align(4096))]
pub struct Table(pub [u64; 512]);

static mut L1: Table = Table([0; 512]);
static mut L2: [Table; 4] = [Table([0; 512]), Table([0; 512]), Table([0; 512]), Table([0; 512])];

const DESC_TABLE: u64 = 0b11;
const DESC_BLOCK: u64 = 0b01;
const ATTR_DEVICE: u64 = 0 << 2;   // MAIR index 0
const ATTR_NORMAL: u64 = 1 << 2;   // MAIR index 1
const ATTR_NORMAL_NC: u64 = 2 << 2; // MAIR index 2
/// AP[1]: has to be 1 where one level has the tables to itself (EL2). At EL1 it
/// would let programs below write there, and the kernel could not run from
/// memory they can write to.
static mut AP_RW: u64 = 1 << 6;
fn ap_rw() -> u64 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(AP_RW)) }
}
/// Where an address of HOM3OS's lies in the machine: the same place on a board
/// (an identity map), another one in a virtual machine (virt.rs).
#[inline]
fn at(a: u64) -> u64 {
    if crate::board::VM {
        crate::virt::place(a)
    } else {
        a
    }
}
const SH_INNER: u64 = 0b11 << 8;
const AF: u64 = 1 << 10;
const XN: u64 = 1 << 54;
const BLOCK: u64 = 2 << 20;

// idx0 Device-nGnRnE (0x00), idx1 Normal WB RWA (0xFF), idx2 Normal non-cacheable (0x44).
// In a virtual machine the third is the second: its devices are a program's
// view of the same memory through the same caches, and memory kept out of them
// here would be another memory to the two (virt.rs)
pub const MAIR: u64 = ((if crate::board::VM { 0xFF } else { 0x44 }) << 16) | (0xFF << 8);
// EL2 non-VHE: T0SZ=28 (64 GB, level-1 start), IRGN0/ORGN0 WBWA, SH0 inner, TG0 4K,
// PS 40-bit, RES1 bits 23 & 31
pub const TCR_EL2: u64 = (1 << 31) | (1 << 23) | (0b010 << 16) | (0b11 << 12) | (0b01 << 10) | (0b01 << 8) | 28;
/// The DRAM above 4 GiB HOM3OS maps for the guest (L1 entries 4..4+HIGH_GIB).
pub const HIGH_BASE: u64 = 0x1_0000_0000;
pub const HIGH_GIB: u64 = 3;
static mut HIGH_ON: bool = false;

/// True once the memory above 4 GiB is mapped (EL2, the DDR record agreeing).
pub fn high_ram() -> bool {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(HIGH_ON)) }
}
// EL1: same for TTBR0, EPD1=1 (no TTBR1 walks), IPS 40-bit
pub const TCR_EL1: u64 = (0b010u64 << 32) | (1 << 23) | (0b11 << 12) | (0b01 << 10) | (0b01 << 8) | 32;

// ---- guard pages ------------------------------------------------------------
// Two regions are mapped with 4 KB pages from the start (the tables are built
// before the MMU is on, so no live 2 MB block is ever split): the guarded area
// at the top of the program pool, where PROT_NONE mappings go (musl reserves a
// thread's stack and its guard that way), and the lowest 2 MB of the program's
// main stack. Taking a page away there makes it a guard: a thread that runs
// off its stack faults instead of writing into whatever lies below.
pub const GUARD_BASE: u64 = 0x7700_0000;
pub const GUARD_TOP: u64 = 0x7F00_0000; // = proc::POOL_TOP
pub const STACK_SPLIT: u64 = 0x7F80_0000; // = proc::STACK_BOTTOM, one 2 MB block
const SPLIT_BLOCKS: usize = ((GUARD_TOP - GUARD_BASE) / BLOCK) as usize + 1;
const DESC_PAGE: u64 = 0b11;

#[repr(C, align(4096))]
struct L3Tables([[u64; 512]; SPLIT_BLOCKS]);
static mut L3: L3Tables = L3Tables([[0; 512]; SPLIT_BLOCKS]);
/// The EL whose translation regime the tables serve (for TLB maintenance); 0 = MMU off.
static mut MMU_EL: u64 = 0;

/// Which L3 table maps the 2 MB block at `blk` (block-aligned), if any.
fn split_index(blk: u64) -> Option<usize> {
    if blk >= GUARD_BASE && blk < GUARD_TOP {
        Some(((blk - GUARD_BASE) / BLOCK) as usize)
    } else if blk == STACK_SPLIT {
        Some(SPLIT_BLOCKS - 1)
    } else {
        None
    }
}

/// A present 4 KB page: the attributes the 2 MB RAM blocks have (Normal, write-back,
/// inner shareable, executable: programs run from the pool).
fn page_desc(pa: u64) -> u64 {
    at(pa) | DESC_PAGE | ATTR_NORMAL | ap_rw() | SH_INNER | AF
}

/// Make the 4 KB pages of [va, va + len) that lie in the split regions present
/// (`valid`) or absent (guards); pages elsewhere are untouched. Absent pages are
/// invalidated in every core's TLB. False when the MMU is off or nothing was in
/// a split region.
pub fn set_pages(va: u64, len: u64, valid: bool) -> bool {
    let el = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(MMU_EL)) };
    if el == 0 || len == 0 {
        return false;
    }
    let start = va & !0xFFF;
    let end = (va + len + 0xFFF) & !0xFFF;
    let mut n = 0u64;
    let mut a = start;
    while a < end {
        if let Some(k) = split_index(a & !(BLOCK - 1)) {
            let i = ((a & (BLOCK - 1)) >> 12) as usize;
            let d = if valid { page_desc(a) } else { 0 };
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(L3.0[k][i]), d) };
            n += 1;
        }
        a += 0x1000;
    }
    if n == 0 {
        return false;
    }
    unsafe { core::arch::asm!("dsb ishst") };
    if !valid {
        if n > 256 {
            unsafe {
                match el {
                    2 => core::arch::asm!("tlbi alle2is"),
                    _ => core::arch::asm!("tlbi vmalle1is"),
                }
            }
        } else {
            a = start;
            while a < end {
                if split_index(a & !(BLOCK - 1)).is_some() {
                    let x = a >> 12;
                    unsafe {
                        match el {
                            2 => core::arch::asm!("tlbi vae2is, {}", in(reg) x),
                            _ => core::arch::asm!("tlbi vaae1is, {}", in(reg) x),
                        }
                    }
                }
                a += 0x1000;
            }
        }
    }
    unsafe { core::arch::asm!("dsb ish", "isb") };
    true
}

/// Present (true) or absent (false) for a page in a split region; None elsewhere.
pub fn page_valid(va: u64) -> Option<bool> {
    let k = split_index(va & !(BLOCK - 1))?;
    let i = ((va & (BLOCK - 1)) >> 12) as usize;
    Some(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(L3.0[k][i])) } != 0)
}

/// True if the 2 MB block at `pa` lies entirely inside one RAM range.
fn is_ram(pa: u64, ranges: &[(u64, u64)]) -> bool {
    ranges.iter().any(|&(start, size)| pa >= start && pa + BLOCK <= start + size)
}

/// True if the 2 MB block at `pa` lies inside one of the [start, end) spans.
fn is_nc(pa: u64, nc: &[(u64, u64)]) -> bool {
    nc.iter().any(|r| r.1 > r.0 && pa >= r.0 && pa + BLOCK <= r.1)
}

fn build(ranges: &[(u64, u64)], nc: &[(u64, u64)], high: bool) -> u64 {
    unsafe {
        let l1 = core::ptr::addr_of_mut!(L1);
        for i in 0..4usize {
            let l2 = core::ptr::addr_of_mut!(L2[i]);
            for j in 0..512usize {
                let pa = ((i as u64) << 30) | ((j as u64) << 21);
                (*l2).0[j] = if is_ram(pa, ranges) && is_nc(pa, nc) {
                    at(pa) | DESC_BLOCK | ATTR_NORMAL_NC | ap_rw() | SH_INNER | AF | XN
                } else if is_ram(pa, ranges) {
                    match split_index(pa) {
                        // 4 KB pages, all present, the same attributes as the block
                        Some(k) => {
                            let t = core::ptr::addr_of_mut!(L3.0[k]);
                            for p in 0..512usize {
                                (*t)[p] = page_desc(pa + ((p as u64) << 12));
                            }
                            at(t as u64) | DESC_TABLE
                        }
                        None => at(pa) | DESC_BLOCK | ATTR_NORMAL | ap_rw() | SH_INNER | AF,
                    }
                } else {
                    at(pa) | DESC_BLOCK | ATTR_DEVICE | ap_rw() | AF | XN
                };
            }
            (*l1).0[i] = at(l2 as u64) | DESC_TABLE;
        }
        // above 4 GiB: the guest's memory, 1 GiB blocks, or nothing
        for g in 0..HIGH_GIB as usize {
            let pa = HIGH_BASE + ((g as u64) << 30);
            (*l1).0[4 + g] = if high { pa | DESC_BLOCK | ATTR_NORMAL | ap_rw() | SH_INNER | AF | XN } else { 0 };
        }
        at(l1 as u64)
    }
}

/// The translation table base every core uses (the one L1 table).
pub fn ttbr() -> u64 {
    at(core::ptr::addr_of!(L1) as u64)
}

pub fn is_on(el: u64) -> bool {
    let s: u64;
    unsafe {
        match el {
            2 => core::arch::asm!("mrs {}, sctlr_el2", out(reg) s),
            1 => core::arch::asm!("mrs {}, sctlr_el1", out(reg) s),
            _ => return false,
        }
    }
    s & 1 != 0
}

/// Build tables and switch on MMU + I/D caches. `nc` = [start, end) mapped
/// Normal non-cacheable (2 MB aligned). Never returns Err after the switch has
/// been attempted; the checks all happen before.
pub fn enable(ranges: &[(u64, u64)], nc: &[(u64, u64)], el: u64) -> Result<(), &'static str> {
    if ranges.is_empty() {
        return Err("no /memory ranges in DTB");
    }
    if el == 2 {
        let hcr: u64;
        unsafe { core::arch::asm!("mrs {}, hcr_el2", out(reg) hcr) };
        if hcr & (1 << 34) != 0 {
            return Err("HCR_EL2.E2H is set (VHE layout) — not handled");
        }
    } else if el != 1 {
        return Err("unsupported EL");
    }

    if nc.iter().any(|r| r.1 > r.0 && ((r.0 | r.1) & (BLOCK - 1)) != 0) {
        return Err("non-cacheable window not 2 MB aligned");
    }
    let high = el == 2 && crate::memmap::covers(HIGH_BASE, HIGH_GIB << 30);
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(AP_RW), if el == 1 { 0 } else { 1 << 6 }) };
    let ttbr = build(ranges, nc, high);
    unsafe {
        match el {
            2 => {
                core::arch::asm!(
                    "dsb ish",
                    "msr mair_el2, {m}",
                    "msr tcr_el2, {t}",
                    "msr ttbr0_el2, {b}",
                    "isb",
                    "tlbi alle2",
                    "dsb ish",
                    "ic iallu",
                    "dsb ish",
                    "isb",
                    m = in(reg) MAIR, t = in(reg) TCR_EL2, b = in(reg) ttbr,
                );
                let mut s: u64;
                core::arch::asm!("mrs {}, sctlr_el2", out(reg) s);
                s |= (1 << 0) | (1 << 2) | (1 << 12); // M, C, I
                core::arch::asm!("msr sctlr_el2, {}", "isb", in(reg) s);
                core::ptr::write_volatile(core::ptr::addr_of_mut!(MMU_EL), 2);
                core::ptr::write_volatile(core::ptr::addr_of_mut!(HIGH_ON), high);
            }
            _ => {
                core::arch::asm!(
                    "dsb ish",
                    "msr mair_el1, {m}",
                    "msr tcr_el1, {t}",
                    "msr ttbr0_el1, {b}",
                    "isb",
                    "tlbi vmalle1",
                    "dsb ish",
                    "ic iallu",
                    "dsb ish",
                    "isb",
                    m = in(reg) MAIR, t = in(reg) TCR_EL1, b = in(reg) ttbr,
                );
                let mut s: u64;
                core::arch::asm!("mrs {}, sctlr_el1", out(reg) s);
                s |= (1 << 0) | (1 << 2) | (1 << 12);
                core::arch::asm!("msr sctlr_el1, {}", "isb", in(reg) s);
                core::ptr::write_volatile(core::ptr::addr_of_mut!(MMU_EL), 1);
            }
        }
    }
    Ok(())
}
