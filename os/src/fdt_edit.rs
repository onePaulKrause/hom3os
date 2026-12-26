//! Give a flattened device tree a /chosen node with the kernel command line
//! and the initial ramdisk's place, as a boot loader does before starting
//! Linux. The tree is rewritten into a second buffer; any bootargs or
//! linux,initrd-start/end already in /chosen are replaced; everything else is
//! copied as it is.
//!
//! The panel's backlight: when /backlight is a pwm-backlight, its level table
//! becomes 256 levels (brightness-levels <0 255>, 255 interpolated steps,
//! default 200). The board's own tree gives it two levels, off and on, so any
//! brightness setting (a restored one, a desktop dimming by percent) lands on
//! off and the panel goes dark while its picture is being sent (seen on the
//! board: brightness 0 of 1, the panel connected and enabled).

const MAGIC: u32 = 0xD00D_FEED;
const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;

fn be32(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

struct Out<'a> {
    b: &'a mut [u8],
    n: usize,
}

impl<'a> Out<'a> {
    fn put(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        if self.n + bytes.len() > self.b.len() {
            return Err("device tree does not fit");
        }
        self.b[self.n..self.n + bytes.len()].copy_from_slice(bytes);
        self.n += bytes.len();
        Ok(())
    }
    fn u32(&mut self, v: u32) -> Result<(), &'static str> {
        self.put(&v.to_be_bytes())
    }
    fn pad4(&mut self) -> Result<(), &'static str> {
        while self.n % 4 != 0 {
            self.put(&[0])?;
        }
        Ok(())
    }
}

/// Whether /backlight (a child of the root) has compatible "pwm-backlight":
/// only then is its level table replaced.
fn backlight_is_pwm(src: &[u8], start: usize, end: usize, strings: &[u8]) -> Result<bool, &'static str> {
    let mut p = start;
    let mut depth = 0i32;
    let mut inside = false;
    while p + 4 <= end {
        match be32(src, p) {
            BEGIN_NODE => {
                let n = cstr_len(src, p + 4);
                depth += 1;
                inside = depth == 2 && &src[p + 4..p + 4 + n] == b"backlight";
                p = (p + 4 + n + 1 + 3) & !3;
            }
            END_NODE => {
                if inside && depth == 2 {
                    return Ok(false);
                }
                depth -= 1;
                p += 4;
            }
            PROP => {
                let len = be32(src, p + 4) as usize;
                let noff = be32(src, p + 8) as usize;
                if noff >= strings.len() || p + 12 + len > end {
                    return Err("structure block");
                }
                if inside && &strings[noff..noff + cstr_len(strings, noff)] == b"compatible" {
                    let v = &src[p + 12..p + 12 + len];
                    return Ok(v.split(|&c| c == 0).any(|s| s == b"pwm-backlight"));
                }
                p = (p + 12 + len + 3) & !3;
            }
            NOP => p += 4,
            _ => return Ok(false),
        }
    }
    Ok(false)
}

fn cstr_len(b: &[u8], i: usize) -> usize {
    let mut n = 0;
    while i + n < b.len() && b[i + n] != 0 {
        n += 1;
    }
    n
}

/// `src` rewritten into `dst` with /chosen { bootargs = `bootargs`;
/// linux,initrd-start = initrd.0; linux,initrd-end = initrd.1; } and the
/// memory map `mem` (base, size) as the /memory node's reg (replacing what the
/// tree has, or adding memory@<base> with device_type "memory" if it has none):
/// what U-Boot fills in when it boots Linux itself. The root must use two
/// address and two size cells (RK3588 trees do). Returns the new tree's size.
///
/// `off`: top-level nodes handed over switched off (status = "disabled",
/// whatever the tree says): the plain handoff passes the panel's DSI output
/// and backlight this way, so HOM3 Linux starts on the monitor even when the
/// card's tree names the panel as its main screen (left on, the login went to
/// a panel nobody had set up: dark).
///
/// `on`: top-level nodes handed over switched on (status = "okay"): the
/// module's eMMC, off in HOM3's tree, when HOM3 runs from it and HOM3
/// Linux's own disk is there.
pub fn with_chosen(src: &[u8], dst: &mut [u8], bootargs: &[u8], initrd: (u64, u64), mem: &[(u64, u64)], off: &[&[u8]], on: &[&[u8]]) -> Result<usize, &'static str> {
    if mem.is_empty() || mem.len() > 8 {
        return Err("no memory map to hand to Linux");
    }
    if src.len() < 40 || be32(src, 0) != MAGIC {
        return Err("not a device tree");
    }
    let total = be32(src, 4) as usize;
    let off_struct = be32(src, 8) as usize;
    let off_strings = be32(src, 12) as usize;
    let off_rsv = be32(src, 16) as usize;
    let size_strings = be32(src, 32) as usize;
    let size_struct = be32(src, 36) as usize;
    if total > src.len() || off_struct + size_struct > total || off_strings + size_strings > total {
        return Err("device tree sizes");
    }
    let strings = &src[off_strings..off_strings + size_strings];
    let names: [&[u8]; 9] = [b"bootargs", b"linux,initrd-start", b"linux,initrd-end", b"reg", b"device_type",
                             b"brightness-levels", b"num-interpolated-steps", b"default-brightness-level", b"status"];
    let mut nameoff = [0u32; 9];
    let mut extra = 0usize;
    for (k, n) in names.iter().enumerate() {
        nameoff[k] = (size_strings + extra) as u32;
        extra += n.len() + 1;
    }
    let mut out = Out { b: dst, n: 40 };
    // memory reservation block: copied entry by entry up to its (0, 0) end
    let mut i = off_rsv;
    loop {
        if i + 16 > total {
            return Err("reservation block");
        }
        out.put(&src[i..i + 16])?;
        if src[i..i + 16].iter().all(|&x| x == 0) {
            break;
        }
        i += 16;
    }
    let new_struct = out.n;
    let end_p = off_struct + size_struct;
    let bl_pwm = backlight_is_pwm(src, off_struct, end_p, strings)?;
    let mut p = off_struct;
    let mut depth = 0i32;
    let mut in_chosen = false;
    let mut chosen_done = false;
    let mut in_memory = false;
    let mut memory_done = false;
    let mut in_backlight = false;
    let mut in_status = false;
    // the replacement properties of the node being edited are written before its
    // first child node (a node's properties come before its subnodes), or at its end
    let mut emitted = false;
    let emit_backlight = |out: &mut Out| -> Result<(), &'static str> {
        out.u32(PROP)?;
        out.u32(8)?;
        out.u32(nameoff[5])?;
        out.u32(0)?;
        out.u32(255)?;
        for (k, v) in [(6usize, 255u32), (7, 200)] {
            out.u32(PROP)?;
            out.u32(4)?;
            out.u32(nameoff[k])?;
            out.u32(v)?;
        }
        Ok(())
    };
    let mut cells_ok = (false, false); // the root's #address-cells and #size-cells are 2
    let emit_reg = |out: &mut Out| -> Result<(), &'static str> {
        out.u32(PROP)?;
        out.u32((mem.len() * 16) as u32)?;
        out.u32(nameoff[3])?;
        for &(base, size) in mem {
            out.put(&base.to_be_bytes())?;
            out.put(&size.to_be_bytes())?;
        }
        Ok(())
    };
    let emit_props = |out: &mut Out| -> Result<(), &'static str> {
        out.u32(PROP)?;
        out.u32(bootargs.len() as u32 + 1)?;
        out.u32(nameoff[0])?;
        out.put(bootargs)?;
        out.put(&[0])?;
        out.pad4()?;
        for (k, v) in [(1usize, initrd.0), (2, initrd.1)] {
            out.u32(PROP)?;
            out.u32(8)?;
            out.u32(nameoff[k])?;
            out.put(&v.to_be_bytes())?;
        }
        Ok(())
    };
    loop {
        if p + 4 > end_p {
            return Err("structure block ends early");
        }
        let tok = be32(src, p);
        match tok {
            BEGIN_NODE => {
                let name_len = cstr_len(src, p + 4);
                let node = &src[p + 4..p + 4 + name_len];
                if depth == 2 && !emitted && (in_chosen || in_memory || in_backlight) {
                    if in_chosen {
                        emit_props(&mut out)?;
                    }
                    if in_memory {
                        emit_reg(&mut out)?;
                    }
                    if in_backlight {
                        emit_backlight(&mut out)?;
                    }
                    emitted = true;
                }
                depth += 1;
                if depth == 2 && node == b"chosen" {
                    in_chosen = true;
                }
                if depth == 2 && bl_pwm && node == b"backlight" {
                    in_backlight = true;
                }
                if depth == 2 && !memory_done && (node == b"memory" || node.starts_with(b"memory@")) {
                    if !(cells_ok.0 && cells_ok.1) {
                        return Err("the root does not use 2 address and 2 size cells");
                    }
                    in_memory = true;
                }
                let q = (p + 4 + name_len + 1 + 3) & !3;
                out.put(&src[p..q])?;
                p = q;
                let word: Option<&[u8]> = if depth != 2 {
                    None
                } else if off.iter().any(|n| *n == node) {
                    Some(b"disabled\0")
                } else if on.iter().any(|n| *n == node) {
                    Some(b"okay\0")
                } else {
                    None
                };
                if let Some(w) = word {
                    // first in the node: its own status is dropped below
                    in_status = true;
                    out.u32(PROP)?;
                    out.u32(w.len() as u32)?;
                    out.u32(nameoff[8])?;
                    out.put(w)?;
                    out.pad4()?;
                }
            }
            END_NODE => {
                if depth == 2 {
                    in_status = false;
                }
                if depth == 2 && in_chosen {
                    if !emitted {
                        emit_props(&mut out)?;
                    }
                    in_chosen = false;
                    chosen_done = true;
                    emitted = false;
                } else if depth == 2 && in_memory {
                    if !emitted {
                        emit_reg(&mut out)?;
                    }
                    in_memory = false;
                    memory_done = true;
                    emitted = false;
                } else if depth == 2 && in_backlight {
                    if !emitted {
                        emit_backlight(&mut out)?;
                    }
                    in_backlight = false;
                    emitted = false;
                } else if depth == 1 {
                    if !chosen_done {
                        out.u32(BEGIN_NODE)?;
                        out.put(b"chosen\0\0")?;
                        emit_props(&mut out)?;
                        out.u32(END_NODE)?;
                        chosen_done = true;
                    }
                    if !memory_done {
                        if !(cells_ok.0 && cells_ok.1) {
                            return Err("the root does not use 2 address and 2 size cells");
                        }
                        // memory@<base in hex>
                        let mut name = [0u8; 32];
                        let mut k = 0;
                        for &ch in b"memory@" {
                            name[k] = ch;
                            k += 1;
                        }
                        let base = mem[0].0;
                        let mut digits = [0u8; 16];
                        let mut nd = 0;
                        let mut v = base;
                        loop {
                            digits[nd] = b"0123456789abcdef"[(v & 0xF) as usize];
                            nd += 1;
                            v >>= 4;
                            if v == 0 {
                                break;
                            }
                        }
                        while nd > 0 {
                            nd -= 1;
                            name[k] = digits[nd];
                            k += 1;
                        }
                        out.u32(BEGIN_NODE)?;
                        out.put(&name[..k])?;
                        out.put(&[0])?;
                        out.pad4()?;
                        out.u32(PROP)?;
                        out.u32(7)?;
                        out.u32(nameoff[4])?;
                        out.put(b"memory\0")?;
                        out.pad4()?;
                        emit_reg(&mut out)?;
                        out.u32(END_NODE)?;
                        memory_done = true;
                    }
                }
                depth -= 1;
                out.u32(END_NODE)?;
                p += 4;
            }
            PROP => {
                let len = be32(src, p + 4) as usize;
                let noff = be32(src, p + 8) as usize;
                let q = (p + 12 + len + 3) & !3;
                let pname = &strings[noff..noff + cstr_len(strings, noff)];
                if depth == 1 && len == 4 && (pname == b"#address-cells" || pname == b"#size-cells") {
                    let two = be32(src, p + 12) == 2;
                    if pname == b"#address-cells" {
                        cells_ok.0 = two;
                    } else {
                        cells_ok.1 = two;
                    }
                }
                // only the edited node's own properties; its children's are copied
                let own = depth == 2;
                let drop_chosen = own && in_chosen && names[..3].iter().any(|n| *n == pname);
                let drop_memory = own && in_memory && pname == b"reg";
                let drop_backlight = own && in_backlight && names[5..8].iter().any(|n| *n == pname);
                let drop_status = own && in_status && pname == b"status";
                if !(drop_chosen || drop_memory || drop_backlight || drop_status) {
                    out.put(&src[p..q])?;
                }
                p = q;
            }
            NOP => {
                out.u32(NOP)?;
                p += 4;
            }
            END => {
                out.u32(END)?;
                break;
            }
            _ => return Err("unknown structure token"),
        }
    }
    let new_size_struct = out.n - new_struct;
    let new_strings = out.n;
    out.put(strings)?;
    for n in names.iter() {
        out.put(n)?;
        out.put(&[0])?;
    }
    let new_size_strings = out.n - new_strings;
    let n = out.n;
    let h = out.b;
    h[0..4].copy_from_slice(&MAGIC.to_be_bytes());
    h[4..8].copy_from_slice(&(n as u32).to_be_bytes());
    h[8..12].copy_from_slice(&(new_struct as u32).to_be_bytes());
    h[12..16].copy_from_slice(&(new_strings as u32).to_be_bytes());
    h[16..20].copy_from_slice(&40u32.to_be_bytes());
    h[20..24].copy_from_slice(&17u32.to_be_bytes());
    h[24..28].copy_from_slice(&16u32.to_be_bytes());
    h[28..32].copy_from_slice(&src[28..32]);
    h[32..36].copy_from_slice(&(new_size_strings as u32).to_be_bytes());
    h[36..40].copy_from_slice(&(new_size_struct as u32).to_be_bytes());
    Ok(n)
}
