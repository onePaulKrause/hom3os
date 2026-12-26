//! Function names for crash reports. A table of (address, name) is patched
//! into the image after linking (build.sh runs tools/syms.py on the ELF's
//! symbol list); the exception printer (exc.rs) reads it to say which
//! function a faulting address or a return address belongs to. The table
//! is `static mut` so the compiler cannot assume it still holds its
//! initializer (zeros after the magic), and `#[used]` so it stays in the
//! image whether or not anything else reads it.
//!
//! Layout, little-endian: 8 bytes "H3SYMTAB", u32 count, u32 bytes used,
//! then `count` entries of u64 address, u8 name length, the name; entries
//! sorted by address. tools/syms.py writes exactly this.
pub const CAP: usize = 65536;
const MAGIC: [u8; 8] = *b"H3SYMTAB";

#[no_mangle]
#[used]
pub static mut H3SYMS: [u8; CAP] = h3syms_init();

const fn h3syms_init() -> [u8; CAP] {
    let mut a = [0u8; CAP];
    let mut i = 0;
    while i < 8 {
        a[i] = MAGIC[i];
        i += 1;
    }
    a
}

fn table() -> &'static [u8] {
    unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(H3SYMS) as *const u8, CAP) }
}

/// How many names the image carries (0 before build.sh patched any in).
pub fn count() -> usize {
    let t = table();
    if t[..8] != MAGIC {
        return 0;
    }
    u32::from_le_bytes([t[8], t[9], t[10], t[11]]) as usize
}

/// The function `addr` lies in: its name and the offset into it. None
/// without a table or when no entry starts at or below `addr` within 1 MiB.
pub fn lookup(addr: u64) -> Option<(&'static [u8], u64)> {
    let t = table();
    let count = count();
    let mut i = 16usize;
    let mut best: Option<(u64, usize, usize)> = None;
    for _ in 0..count {
        if i + 9 > CAP {
            break;
        }
        let a = u64::from_le_bytes([t[i], t[i + 1], t[i + 2], t[i + 3], t[i + 4], t[i + 5], t[i + 6], t[i + 7]]);
        let len = t[i + 8] as usize;
        if i + 9 + len > CAP {
            break;
        }
        if a > addr {
            break; // sorted: nothing further can contain it
        }
        best = Some((a, i + 9, len));
        i += 9 + len;
    }
    match best {
        Some((a, o, l)) if addr - a < 0x10_0000 => Some((&t[o..o + l], addr - a)),
        _ => None,
    }
}

/// " (name+0xoff)" after an address, when the table knows it.
pub fn put(addr: u64) {
    if let Some((name, off)) = lookup(addr) {
        crate::puts(" (");
        crate::put_bytes(name);
        crate::puts("+");
        crate::put_hex(off);
        crate::puts(")");
    }
}
