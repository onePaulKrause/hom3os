//! A small reader of flattened device trees: no allocation, nothing written.
//! U-Boot passes the tree's address in x0 at entry; HOM3OS keeps it and asks
//! it what the board has to say itself instead of assuming it: the console's
//! UART (/chosen stdout-path, /aliases), a framebuffer a boot loader left
//! (/chosen "simple-framebuffer": address, size, stride, format), the memory,
//! the start's command line, and the nodes the drivers ask for.
//!
//! As much of the format's version 17 as that takes: the header, a walk over
//! the structure block, the string block, properties. Big-endian, as the
//! Devicetree Specification has it.

const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 0x1;
const FDT_END_NODE: u32 = 0x2;
const FDT_PROP: u32 = 0x3;
const FDT_NOP: u32 = 0x4;
const FDT_END: u32 = 0x9;

#[inline]
fn be32(p: *const u8, off: usize) -> u32 {
    unsafe {
        let b = p.add(off);
        (*b as u32) << 24 | (*b.add(1) as u32) << 16 | (*b.add(2) as u32) << 8 | (*b.add(3) as u32)
    }
}
#[inline]
fn be64(p: *const u8, off: usize) -> u64 {
    (be32(p, off) as u64) << 32 | be32(p, off + 4) as u64
}

pub struct Fdt {
    base: *const u8,
    struct_off: usize,
    strings_off: usize,
    struct_size: usize,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct FbSpec {
    pub addr: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bpp: u32, // bits, derived from format string
}

impl Fdt {
    /// Validate header. Returns None if the pointer isn't a DTB (e.g. U-Boot
    /// passed 0 or garbage) so the caller can fall back to consts.
    pub unsafe fn from_ptr(p: *const u8) -> Option<Self> {
        if p.is_null() || be32(p, 0) != FDT_MAGIC {
            return None;
        }
        let struct_off = be32(p, 8) as usize;
        let strings_off = be32(p, 12) as usize;
        let struct_size = be32(p, 36) as usize; // size_dt_struct (v17)
        Some(Fdt { base: p, struct_off, strings_off, struct_size })
    }

    fn str_at(&self, off: usize) -> &str {
        unsafe {
            let start = self.base.add(self.strings_off + off);
            let mut len = 0;
            while *start.add(len) != 0 {
                len += 1;
            }
            core::str::from_utf8_unchecked(core::slice::from_raw_parts(start, len))
        }
    }

    /// Walk the struct block, invoking `visit(path_tail, prop_name, data_ptr,
    /// data_len)` for every property. `path_tail` is the current node's name
    /// (leaf only — enough for our targeted queries). Returns on FDT_END.
    fn walk<F: FnMut(&str, &str, *const u8, usize)>(&self, mut visit: F) {
        let mut off = self.struct_off;
        let end = self.struct_off + self.struct_size;
        // Track only the current (deepest) node name; sufficient for chosen/fb.
        let mut node_name: &str = "";
        // Small manual stack of node-name slices for correctness on exit.
        let mut stack: [&str; 32] = [""; 32];
        let mut depth = 0usize;
        while off < end {
            let tok = be32(self.base, off);
            off += 4;
            match tok {
                FDT_BEGIN_NODE => {
                    unsafe {
                        let np = self.base.add(off);
                        let mut len = 0;
                        while *np.add(len) != 0 {
                            len += 1;
                        }
                        node_name = core::str::from_utf8_unchecked(core::slice::from_raw_parts(np, len));
                    }
                    if depth < stack.len() {
                        stack[depth] = node_name;
                    }
                    depth += 1;
                    // advance past name + null, align to 4
                    let nlen = node_name.len() + 1;
                    off += (nlen + 3) & !3;
                }
                FDT_END_NODE => {
                    depth = depth.saturating_sub(1);
                    node_name = if depth > 0 && depth - 1 < stack.len() {
                        stack[depth - 1]
                    } else {
                        ""
                    };
                }
                FDT_PROP => {
                    let len = be32(self.base, off) as usize;
                    let nameoff = be32(self.base, off + 4) as usize;
                    off += 8;
                    let data = unsafe { self.base.add(off) };
                    visit(node_name, self.str_at(nameoff), data, len);
                    off += (len + 3) & !3;
                }
                FDT_NOP => {}
                FDT_END => break,
                _ => break, // malformed; stop rather than run off
            }
        }
    }

    /// Find a simple-framebuffer node (U-Boot sets this up when it has the
    /// display running) and read the panel's real geometry from it.
    pub fn framebuffer(&self) -> Option<FbSpec> {
        let mut fb = FbSpec::default();
        let mut in_fb = false;
        let mut saw_compatible_fb = false;
        // Two-pass-ish single walk: a simple-framebuffer node has
        // compatible="simple-framebuffer" and props reg/width/height/stride/format.
        self.walk(|node, prop, data, len| {
            let is_fb_node = node.starts_with("framebuffer") || node.contains("framebuffer");
            match prop {
                "compatible" => {
                    let s = unsafe {
                        core::str::from_utf8_unchecked(core::slice::from_raw_parts(data, len.saturating_sub(1)))
                    };
                    if s.contains("simple-framebuffer") {
                        saw_compatible_fb = true;
                        in_fb = true;
                    }
                }
                "reg" if is_fb_node || in_fb => {
                    // #address-cells/#size-cells assumed 2/2 at root for RK3588.
                    if len >= 16 {
                        fb.addr = be64(data, 0);
                    } else if len >= 8 {
                        fb.addr = be32(data, 0) as u64;
                    }
                }
                "width" if is_fb_node || in_fb => fb.width = be32(data, 0),
                "height" if is_fb_node || in_fb => fb.height = be32(data, 0),
                "stride" if is_fb_node || in_fb => fb.stride = be32(data, 0),
                "format" if is_fb_node || in_fb => {
                    let s = unsafe {
                        core::str::from_utf8_unchecked(core::slice::from_raw_parts(data, len.saturating_sub(1)))
                    };
                    // "a8r8g8b8"/"x8r8g8b8" => 32; "r5g6b5" => 16
                    fb.bpp = if s.contains("r5g6b5") { 16 } else { 32 };
                }
                _ => {}
            }
        });
        if saw_compatible_fb && fb.addr != 0 && fb.width != 0 && fb.height != 0 {
            if fb.stride == 0 {
                fb.stride = fb.width * (fb.bpp / 8).max(4);
            }
            if fb.bpp == 0 {
                fb.bpp = 32;
            }
            Some(fb)
        } else {
            None
        }
    }

    /// Console UART, resolved the way Linux does it:
    ///   /chosen stdout-path  ("serial2:1500000n8" or "/pl011@9000000")
    ///   -> /aliases lookup when it is an alias
    ///   -> that node's reg + compatible.
    /// Returns (reg_base, is_pl011). The RK3588 tree has ten serial nodes, so
    /// "first serial node" would silently pick the wrong one.
    pub fn uart(&self) -> Option<(u64, bool)> {
        // 1. /chosen stdout-path, up to (not including) ':'
        let mut target = [0u8; 64];
        let mut tlen = 0usize;
        self.walk(|node, prop, data, len| {
            if node == "chosen" && prop == "stdout-path" && tlen == 0 {
                let n = len.saturating_sub(1).min(target.len());
                let mut i = 0;
                while i < n {
                    let b = unsafe { *data.add(i) };
                    if b == b':' || b == 0 { break; }
                    target[i] = b;
                    i += 1;
                }
                tlen = i;
            }
        });
        if tlen == 0 {
            return None;
        }

        // 2. alias -> full path
        if target[0] != b'/' {
            let mut path = [0u8; 64];
            let mut plen = 0usize;
            self.walk(|node, prop, data, len| {
                if node == "aliases" && plen == 0 && prop.as_bytes() == &target[..tlen] {
                    let n = len.saturating_sub(1).min(path.len());
                    let mut i = 0;
                    while i < n {
                        path[i] = unsafe { *data.add(i) };
                        i += 1;
                    }
                    plen = n;
                }
            });
            if plen == 0 {
                return None;
            }
            target = path;
            tlen = plen;
        }

        // 3. leaf node name = text after the last '/'
        let mut leaf_start = 0usize;
        let mut i = 0;
        while i < tlen {
            if target[i] == b'/' { leaf_start = i + 1; }
            i += 1;
        }
        if leaf_start >= tlen {
            return None;
        }
        let leaf: &[u8] = &target[leaf_start..tlen];

        // 4. that node's compatible + reg
        let mut base = 0u64;
        let mut pl011 = false;
        let mut seen = false;
        self.walk(|node, prop, data, len| {
            if node.as_bytes() != leaf {
                return;
            }
            match prop {
                "compatible" => {
                    let s = unsafe {
                        core::str::from_utf8_unchecked(core::slice::from_raw_parts(data, len.saturating_sub(1)))
                    };
                    if s.contains("pl011") || s.contains("arm,primecell") {
                        pl011 = true;
                    }
                    seen = true;
                }
                "reg" => {
                    base = if len >= 16 { be64(data, 0) } else if len >= 8 { be32(data, 0) as u64 } else { 0 };
                    seen = true;
                }
                _ => {}
            }
        });
        if seen && base != 0 { Some((base, pl011)) } else { None }
    }

    /// GIC interrupt id of the console UART (`interrupts = <GIC_SPI n flags>`
    /// of the stdout-path node): 32 + n. None when the node has no SPI.
    pub fn uart_irq(&self) -> Option<u32> {
        let mut target = [0u8; 64];
        let mut tlen = 0usize;
        self.walk(|node, prop, data, len| {
            if node == "chosen" && prop == "stdout-path" && tlen == 0 {
                let n = len.saturating_sub(1).min(target.len());
                let mut i = 0;
                while i < n {
                    let b = unsafe { *data.add(i) };
                    if b == b':' || b == 0 { break; }
                    target[i] = b;
                    i += 1;
                }
                tlen = i;
            }
        });
        if tlen == 0 {
            return None;
        }
        if target[0] != b'/' {
            let mut path = [0u8; 64];
            let mut plen = 0usize;
            self.walk(|node, prop, data, len| {
                if node == "aliases" && plen == 0 && prop.as_bytes() == &target[..tlen] {
                    let n = len.saturating_sub(1).min(path.len());
                    let mut i = 0;
                    while i < n {
                        path[i] = unsafe { *data.add(i) };
                        i += 1;
                    }
                    plen = n;
                }
            });
            if plen == 0 {
                return None;
            }
            target = path;
            tlen = plen;
        }
        let mut leaf_start = 0usize;
        let mut i = 0;
        while i < tlen {
            if target[i] == b'/' { leaf_start = i + 1; }
            i += 1;
        }
        if leaf_start >= tlen {
            return None;
        }
        let leaf: &[u8] = &target[leaf_start..tlen];
        let mut irq: Option<u32> = None;
        self.walk(|node, prop, data, len| {
            if node.as_bytes() == leaf && prop == "interrupts" && len >= 12 && irq.is_none() {
                let kind = be32(data, 0);
                let num = be32(data, 4);
                if kind == 0 {
                    irq = Some(32 + num);
                }
            }
        });
        irq
    }

    /// /memory reg ranges (address-cells 2, size-cells 2). Fills `out`,
    /// returns how many were found.
    pub fn memory_ranges(&self, out: &mut [(u64, u64); 8]) -> usize {
        let mut n = 0usize;
        self.walk(|node, prop, data, len| {
            if !node.starts_with("memory") || prop != "reg" {
                return;
            }
            let mut off = 0usize;
            while off + 16 <= len && n < out.len() {
                let start = be64(data, off);
                let size = be64(data, off + 8);
                if size != 0 {
                    out[n] = (start, size);
                    n += 1;
                }
                off += 16;
            }
        });
        n
    }

    /// /chosen "bootargs" (the extlinux `append` line U-Boot puts there),
    /// copied into `out`; returns the byte count (0 if absent).
    pub fn bootargs(&self, out: &mut [u8]) -> usize {
        let mut n = 0usize;
        self.walk(|node, prop, data, len| {
            if node == "chosen" && prop == "bootargs" && n == 0 {
                let mut i = 0usize;
                while i < len && i < out.len() {
                    let b = unsafe { *data.add(i) };
                    if b == 0 {
                        break;
                    }
                    out[i] = b;
                    i += 1;
                }
                n = i;
            }
        });
        n
    }

    /// The file the start menu's `initrd` line had the boot loader put in
    /// memory (/chosen linux,initrd-start and -end, one or two cells each).
    pub fn initrd(&self) -> Option<&'static [u8]> {
        let (mut from, mut to) = (0u64, 0u64);
        self.walk(|node, prop, data, len| {
            let v = if node != "chosen" {
                return;
            } else if len >= 8 {
                be64(data, 0)
            } else if len >= 4 {
                be32(data, 0) as u64
            } else {
                return;
            };
            match prop {
                "linux,initrd-start" => from = v,
                "linux,initrd-end" => to = v,
                _ => {}
            }
        });
        let mut mem = [(0u64, 0u64); 8];
        let n = self.memory_ranges(&mut mem);
        // whole, and in the board's memory
        if from == 0 || to <= from || !mem[..n].iter().any(|&(at, size)| from >= at && to <= at + size) {
            return None;
        }
        Some(unsafe { core::slice::from_raw_parts(from as *const u8, (to - from) as usize) })
    }

    /// The tree's whole size in bytes (its header's totalsize).
    pub fn total_size(&self) -> usize {
        be32(self.base, 4) as usize
    }

    /// A text property of the root node (`model`, `compatible`) into `out`,
    /// the separators of a list as spaces, the end trimmed. Returns its length.
    pub fn root_text(&self, name: &str, out: &mut [u8]) -> usize {
        let mut n = 0usize;
        self.walk(|node, prop, data, len| {
            if node.is_empty() && prop == name && n == 0 {
                let mut i = 0usize;
                while i < len && i < out.len() {
                    let b = unsafe { *data.add(i) };
                    out[i] = if (0x20..0x7F).contains(&b) { b } else { b' ' };
                    i += 1;
                }
                while i > 0 && out[i - 1] == b' ' {
                    i -= 1;
                }
                n = i;
            }
        });
        n
    }

    /// True if the root node's compatible list contains `needle`
    /// (e.g. "rockchip,rk3588": gate for touching RK3588 display MMIO).
    pub fn root_compatible(&self, needle: &str) -> bool {
        let mut hit = false;
        self.walk(|node, prop, data, len| {
            if node.is_empty() && prop == "compatible" {
                let s = unsafe {
                    core::str::from_utf8_unchecked(core::slice::from_raw_parts(data, len.saturating_sub(1)))
                };
                if s.contains(needle) {
                    hit = true;
                }
            }
        });
        hit
    }

    /// The board's HYM8563 real-time clock (compatible "haoyu,hym8563"):
    /// (its I2C controller's base, from the parent node's unit address; the
    /// chip's 7-bit address; the controller's pinctrl-0 phandle, 0 if none).
    pub fn rtc_hym8563(&self) -> Option<(u64, u8, u32)> {
        let mut off = self.struct_off;
        let end = self.struct_off + self.struct_size;
        let mut names: [&str; 32] = [""; 32];
        let mut pin = [0u32; 32];
        let mut regv = [u32::MAX; 32];
        let mut is_rtc = [false; 32];
        let mut depth = 0usize;
        let mut found: Option<(u64, u8, u32)> = None;
        while off < end {
            let tok = be32(self.base, off);
            off += 4;
            match tok {
                FDT_BEGIN_NODE => {
                    let name = unsafe {
                        let np = self.base.add(off);
                        let mut len = 0;
                        while *np.add(len) != 0 {
                            len += 1;
                        }
                        core::str::from_utf8_unchecked(core::slice::from_raw_parts(np, len))
                    };
                    if depth < 32 {
                        names[depth] = name;
                        pin[depth] = 0;
                        regv[depth] = u32::MAX;
                        is_rtc[depth] = false;
                    }
                    depth += 1;
                    off += (name.len() + 1 + 3) & !3;
                }
                FDT_END_NODE => {
                    if depth >= 2 && depth <= 32 && found.is_none() {
                        let d = depth - 1;
                        if is_rtc[d] && regv[d] != u32::MAX {
                            if let Some(base) = unit_addr(names[d - 1]) {
                                found = Some((base, regv[d] as u8, pin[d - 1]));
                            }
                        }
                    }
                    depth = depth.saturating_sub(1);
                }
                FDT_PROP => {
                    let len = be32(self.base, off) as usize;
                    let nameoff = be32(self.base, off + 4) as usize;
                    off += 8;
                    let data = unsafe { self.base.add(off) };
                    if depth >= 1 && depth <= 32 {
                        let d = depth - 1;
                        let pname = self.str_at(nameoff);
                        if pname == "compatible" {
                            let s = unsafe { core::slice::from_raw_parts(data, len) };
                            if bytes_contain(s, b"haoyu,hym8563") {
                                is_rtc[d] = true;
                            }
                        } else if pname == "reg" && len >= 4 {
                            regv[d] = be32(data, 0);
                        } else if pname == "pinctrl-0" && len >= 4 {
                            pin[d] = be32(data, 0);
                        }
                    }
                    off += (len + 3) & !3;
                }
                FDT_NOP => {}
                _ => break,
            }
        }
        found
    }

    /// The GIC interrupt ID of the first node with this compatible string
    /// (its first "interrupts" entry: SPI n -> 32 + n, PPI n -> 16 + n).
    pub fn irq_of(&self, compat: &[u8]) -> Option<u32> {
        self.irq_of_at(compat, None)
    }

    /// As irq_of, but only a node whose unit address (name@ADDR) is `at`.
    pub fn irq_of_at(&self, compat: &[u8], at: Option<u64>) -> Option<u32> {
        let mut off = self.struct_off;
        let end = self.struct_off + self.struct_size;
        let mut is_match = [false; 32];
        let mut irq = [u32::MAX; 32];
        let mut addr_ok = [false; 32];
        let mut depth = 0usize;
        while off < end {
            let tok = be32(self.base, off);
            off += 4;
            match tok {
                FDT_BEGIN_NODE => {
                    let name = unsafe {
                        let np = self.base.add(off);
                        let mut len = 0;
                        while *np.add(len) != 0 {
                            len += 1;
                        }
                        core::str::from_utf8_unchecked(core::slice::from_raw_parts(np, len))
                    };
                    if depth < 32 {
                        is_match[depth] = false;
                        irq[depth] = u32::MAX;
                        addr_ok[depth] = match at {
                            None => true,
                            Some(a) => unit_addr(name) == Some(a),
                        };
                    }
                    depth += 1;
                    off += (name.len() + 1 + 3) & !3;
                }
                FDT_END_NODE => {
                    if depth >= 1 && depth <= 32 {
                        let d = depth - 1;
                        if is_match[d] && addr_ok[d] && irq[d] != u32::MAX {
                            return Some(irq[d]);
                        }
                    }
                    depth = depth.saturating_sub(1);
                }
                FDT_PROP => {
                    let len = be32(self.base, off) as usize;
                    let nameoff = be32(self.base, off + 4) as usize;
                    off += 8;
                    let data = unsafe { self.base.add(off) };
                    if depth >= 1 && depth <= 32 {
                        let d = depth - 1;
                        let pname = self.str_at(nameoff);
                        if pname == "compatible" {
                            let s = unsafe { core::slice::from_raw_parts(data, len) };
                            if bytes_contain(s, compat) {
                                is_match[d] = true;
                            }
                        } else if pname == "interrupts" && len >= 12 {
                            let kind = be32(data, 0);
                            let n = be32(data, 4);
                            irq[d] = if kind == 0 { 32 + n } else { 16 + n };
                        }
                    }
                    off += (len + 3) & !3;
                }
                FDT_NOP => {}
                _ => break,
            }
        }
        None
    }

    /// The CPUs (device_type "cpu"): (MPIDR affinity from "reg", is a
    /// Cortex-A76). Returns how many were written to `out`.
    pub fn cpus(&self, out: &mut [(u64, bool); 8]) -> usize {
        let mut off = self.struct_off;
        let end = self.struct_off + self.struct_size;
        let mut is_cpu = [false; 32];
        let mut big = [false; 32];
        let mut reg = [u64::MAX; 32];
        let mut depth = 0usize;
        let mut n = 0usize;
        while off < end {
            let tok = be32(self.base, off);
            off += 4;
            match tok {
                FDT_BEGIN_NODE => {
                    let mut len = 0;
                    unsafe {
                        let np = self.base.add(off);
                        while *np.add(len) != 0 {
                            len += 1;
                        }
                    }
                    if depth < 32 {
                        is_cpu[depth] = false;
                        big[depth] = false;
                        reg[depth] = u64::MAX;
                    }
                    depth += 1;
                    off += (len + 1 + 3) & !3;
                }
                FDT_END_NODE => {
                    if depth >= 1 && depth <= 32 {
                        let d = depth - 1;
                        if is_cpu[d] && reg[d] != u64::MAX && n < out.len() {
                            out[n] = (reg[d], big[d]);
                            n += 1;
                        }
                    }
                    depth = depth.saturating_sub(1);
                }
                FDT_PROP => {
                    let len = be32(self.base, off) as usize;
                    let nameoff = be32(self.base, off + 4) as usize;
                    off += 8;
                    let data = unsafe { self.base.add(off) };
                    if depth >= 1 && depth <= 32 {
                        let d = depth - 1;
                        let pname = self.str_at(nameoff);
                        let s = unsafe { core::slice::from_raw_parts(data, len) };
                        if pname == "device_type" && bytes_contain(s, b"cpu") && !bytes_contain(s, b"cpus") {
                            is_cpu[d] = true;
                        } else if pname == "compatible" && bytes_contain(s, b"cortex-a76") {
                            big[d] = true;
                        } else if pname == "reg" && len == 4 {
                            reg[d] = be32(data, 0) as u64;
                        } else if pname == "reg" && len >= 8 {
                            reg[d] = ((be32(data, 0) as u64) << 32) | be32(data, 4) as u64;
                        }
                    }
                    off += (len + 3) & !3;
                }
                FDT_NOP => {}
                _ => break,
            }
        }
        n
    }

    /// The pins a pinctrl node assigns ("rockchip,pins" = bank, pin, function,
    /// config phandle; repeated), for the node with this phandle. Returns how
    /// many (bank, pin, function) triples were written to `out`.
    pub fn pinctrl_pins(&self, phandle: u32, out: &mut [(u32, u32, u32); 8]) -> usize {
        if phandle == 0 {
            return 0;
        }
        let mut off = self.struct_off;
        let end = self.struct_off + self.struct_size;
        let mut ph = [0u32; 32];
        let mut pins_ptr: [usize; 32] = [0; 32];
        let mut pins_len = [0usize; 32];
        let mut depth = 0usize;
        let mut n = 0usize;
        while off < end {
            let tok = be32(self.base, off);
            off += 4;
            match tok {
                FDT_BEGIN_NODE => {
                    let mut len = 0;
                    unsafe {
                        let np = self.base.add(off);
                        while *np.add(len) != 0 {
                            len += 1;
                        }
                    }
                    if depth < 32 {
                        ph[depth] = 0;
                        pins_ptr[depth] = 0;
                        pins_len[depth] = 0;
                    }
                    depth += 1;
                    off += (len + 1 + 3) & !3;
                }
                FDT_END_NODE => {
                    if depth >= 1 && depth <= 32 && n == 0 {
                        let d = depth - 1;
                        if ph[d] == phandle && pins_ptr[d] != 0 {
                            let p = pins_ptr[d] as *const u8;
                            let quads = pins_len[d] / 16;
                            let mut i = 0;
                            while i < quads && n < out.len() {
                                out[n] = (be32(p, i * 16), be32(p, i * 16 + 4), be32(p, i * 16 + 8));
                                n += 1;
                                i += 1;
                            }
                        }
                    }
                    depth = depth.saturating_sub(1);
                }
                FDT_PROP => {
                    let len = be32(self.base, off) as usize;
                    let nameoff = be32(self.base, off + 4) as usize;
                    off += 8;
                    let data = unsafe { self.base.add(off) };
                    if depth >= 1 && depth <= 32 {
                        let d = depth - 1;
                        let pname = self.str_at(nameoff);
                        if (pname == "phandle" || pname == "linux,phandle") && len >= 4 {
                            ph[d] = be32(data, 0);
                        } else if pname == "rockchip,pins" && len >= 16 {
                            pins_ptr[d] = data as usize;
                            pins_len[d] = len;
                        }
                    }
                    off += (len + 3) & !3;
                }
                FDT_NOP => {}
                _ => break,
            }
        }
        n
    }

    /// /psci "method" property: true => hvc, false => smc (default).
    pub fn psci_hvc(&self) -> bool {
        let mut hvc = false;
        self.walk(|node, prop, data, len| {
            if node.starts_with("psci") && prop == "method" {
                let s = unsafe {
                    core::str::from_utf8_unchecked(core::slice::from_raw_parts(data, len.saturating_sub(1)))
                };
                if s == "hvc" {
                    hvc = true;
                }
            }
        });
        hvc
    }
}

/// The hex unit address of a node name ("i2c@fec80000" -> 0xfec80000).
fn unit_addr(name: &str) -> Option<u64> {
    let at = name.find('@')?;
    let hex = &name[at + 1..];
    if hex.is_empty() {
        return None;
    }
    let mut v = 0u64;
    for c in hex.bytes() {
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            b',' => break,
            _ => return None,
        };
        v = (v << 4) | d as u64;
    }
    Some(v)
}

fn bytes_contain(hay: &[u8], needle: &[u8]) -> bool {
    needle.len() <= hay.len() && hay.windows(needle.len()).any(|w| w == needle)
}
