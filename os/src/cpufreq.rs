//! CPU frequency (RK3588): each cluster whose clock is the firmware's (SCMI) and
//! whose supply is an RK8602 regulator or a BUCK of the RK806 is raised from the
//! rate the boot firmware left it at to HOM3OS's own top point for its cores.
//!
//! The operating points are HOM3OS's, the chip's own: for the commercial RK3588
//! the Cortex-A55 cluster runs 1800 MHz at 0.950 V and each Cortex-A76 cluster
//! 2400 MHz at 1.000 V, the top points mainline Linux gives every RK3588
//! (rk3588-opp.dtsi) and the ones the Orange Pi 5 Plus has run at under HOM3OS.
//! The board file names its chip's grade; the RK3588J and RK3588M are rated
//! lower and keep their boot rate. Whatever table a board's tree carries,
//! mainline's or Rockchip's own (every point gated chip by chip, as Forlinx's
//! loader passes it), is not HOM3OS's policy: from the tree come only the
//! wiring (each cluster's cores, its SCMI clock id, its regulator: bus,
//! address, active voltage selector, limits, ramp rate) and the boot check (the
//! voltage the loader left covers its own rate). Voltage goes up before the
//! frequency; a failed rate change puts the voltage back. The regulator is
//! identified before anything is written, every write is read back, and nothing
//! goes outside the regulator's limits or the hard caps below. Hot (85 C on any
//! sensor) steps the clusters down, to their boot rate or to 816 MHz (step_down);
//! cool (75 C) steps them up again. `hom3os.cpufreq=off` on the command line leaves all as is.
//!
//! Sources: drivers/regulator/fan53555.c (RK8602: VSEL0/1 at 0x06/0x07, 0.5 V +
//! n x 6.25 mV, n < 160, chip id register 0x03 low nibble = 10; the active
//! selector is VSEL0 when fcs,suspend-voltage-selector = 1, else VSEL1);
//! drivers/firmware/arm_scmi/shmem.c and clock.c (shared-memory transport,
//! CLOCK_RATE_SET 0x5, CLOCK_RATE_GET 0x6, protocol 0x14); rk3588-base.dtsi;
//! rk3588-opp.dtsi (the top points).

use crate::calc;
use crate::i2c::I2c;
use crate::rkspi::{self, Pins, Spi, Wire};
use crate::mmio::{rd, wr};
use crate::rk3588 as soc;
use crate::{put_dec, put_u64, puts, smp, time};

// hard caps, whatever a tree says
const MAX_UV: u32 = 1_050_000;
const MAX_HZ: u64 = 2_400_000_000;

/// HOM3OS's own top points for the commercial RK3588 (rate, voltage).
const A55_TOP: (u64, u32) = (1_800_000_000, 950_000);
const A76_TOP: (u64, u32) = (2_400_000_000, 1_000_000);
/// A cluster's cores, by the tree's compatible: 1 = Cortex-A55, 2 = Cortex-A76,
/// 0 = neither, or the two mixed.
const CORE_A55: u8 = 1;
const CORE_A76: u8 = 2;
const HOT_MC: i32 = 85_000;
const COOL_MC: i32 = 75_000;

// ---------------------------------------------------------------- device tree
const MAX_NODES: usize = 3072;

#[derive(Clone, Copy)]
struct Node {
    name: usize,
    name_len: usize,
    props: usize,
    parent: u16,
    phandle: u32,
}

static mut NODES: [Node; MAX_NODES] = [Node { name: 0, name_len: 0, props: 0, parent: u16::MAX, phandle: 0 }; MAX_NODES];
static mut NN: usize = 0;

pub(crate) struct Dt {
    base: *const u8,
    total: usize,
    off_struct: usize,
    size_struct: usize,
    off_strings: usize,
    size_strings: usize,
}

fn node(i: usize) -> Node {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NODES[i])) }
}

pub(crate) fn nn() -> usize {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NN)) }
}

impl Dt {
    fn b(&self, o: usize) -> u8 {
        if o >= self.total {
            return 0;
        }
        unsafe { *self.base.add(o) }
    }
    pub(crate) fn be32(&self, o: usize) -> u32 {
        ((self.b(o) as u32) << 24) | ((self.b(o + 1) as u32) << 16) | ((self.b(o + 2) as u32) << 8) | self.b(o + 3) as u32
    }
    fn be64(&self, o: usize) -> u64 {
        ((self.be32(o) as u64) << 32) | self.be32(o + 4) as u64
    }
    pub(crate) fn open(p: *const u8) -> Option<Dt> {
        if p.is_null() {
            return None;
        }
        let mut d = Dt { base: p, total: 64, off_struct: 0, size_struct: 0, off_strings: 0, size_strings: 0 };
        if d.be32(0) != 0xD00D_FEED {
            return None;
        }
        d.total = d.be32(4) as usize;
        d.off_struct = d.be32(8) as usize;
        d.off_strings = d.be32(12) as usize;
        d.size_strings = d.be32(32) as usize;
        d.size_struct = d.be32(36) as usize;
        if d.total > (4 << 20) || d.off_struct + d.size_struct > d.total || d.off_strings + d.size_strings > d.total {
            return None;
        }
        Some(d)
    }
    fn str_eq(&self, nameoff: usize, want: &[u8]) -> bool {
        let o = self.off_strings + nameoff;
        for (k, &c) in want.iter().enumerate() {
            if self.b(o + k) != c {
                return false;
            }
        }
        self.b(o + want.len()) == 0
    }
    /// One pass over the structure block: every node, its parent and phandle.
    pub(crate) fn index(&self) -> bool {
        let mut off = self.off_struct;
        let end = self.off_struct + self.size_struct;
        let mut stack = [0u16; 32];
        let mut depth = 0usize;
        let mut n = 0usize;
        while off + 4 <= end {
            let tok = self.be32(off);
            off += 4;
            match tok {
                1 => {
                    let name = off;
                    let mut len = 0;
                    while self.b(name + len) != 0 && len < 256 {
                        len += 1;
                    }
                    off = (off + len + 1 + 3) & !3;
                    if n >= MAX_NODES || depth >= stack.len() {
                        return false;
                    }
                    let parent = if depth == 0 { u16::MAX } else { stack[depth - 1] };
                    unsafe {
                        core::ptr::write_volatile(core::ptr::addr_of_mut!(NODES[n]), Node { name, name_len: len, props: off, parent, phandle: 0 });
                    }
                    stack[depth] = n as u16;
                    depth += 1;
                    n += 1;
                }
                2 => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                3 => {
                    let len = self.be32(off) as usize;
                    let nameoff = self.be32(off + 4) as usize;
                    if depth > 0 && len == 4 && self.str_eq(nameoff, b"phandle") {
                        let i = stack[depth - 1] as usize;
                        unsafe { (*core::ptr::addr_of_mut!(NODES[i])).phandle = self.be32(off + 8) };
                    }
                    off = (off + 8 + len + 3) & !3;
                }
                4 => {}
                9 => break,
                _ => return false,
            }
        }
        unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NN), n) };
        true
    }
    /// A property of node i: (value offset, length).
    pub(crate) fn prop(&self, i: usize, want: &[u8]) -> Option<(usize, usize)> {
        let mut off = node(i).props;
        let end = self.off_struct + self.size_struct;
        while off + 4 <= end {
            match self.be32(off) {
                3 => {
                    let len = self.be32(off + 4) as usize;
                    let nameoff = self.be32(off + 8) as usize;
                    if self.str_eq(nameoff, want) {
                        return Some((off + 12, len));
                    }
                    off = (off + 12 + len + 3) & !3;
                }
                4 => off += 4,
                _ => return None,
            }
        }
        None
    }
    pub(crate) fn u32_of(&self, i: usize, want: &[u8]) -> Option<u32> {
        match self.prop(i, want) {
            Some((o, l)) if l >= 4 => Some(self.be32(o)),
            _ => None,
        }
    }
    pub(crate) fn has(&self, i: usize, want: &[u8]) -> bool {
        self.prop(i, want).is_some()
    }
    pub(crate) fn compatible(&self, i: usize, want: &[u8]) -> bool {
        let (o, l) = match self.prop(i, b"compatible") {
            Some(x) => x,
            None => return false,
        };
        let mut k = 0;
        while k < l {
            let mut m = 0;
            while k + m < l && self.b(o + k + m) != 0 {
                m += 1;
            }
            if m == want.len() && (0..m).all(|j| self.b(o + k + j) == want[j]) {
                return true;
            }
            k += m + 1;
        }
        false
    }
    /// A string property equal to `want` (its NUL not included in `want`).
    pub(crate) fn str_is(&self, i: usize, prop: &[u8], want: &[u8]) -> bool {
        match self.prop(i, prop) {
            Some((o, l)) => l == want.len() + 1 && (0..want.len()).all(|j| self.b(o + j) == want[j]) && self.b(o + want.len()) == 0,
            None => false,
        }
    }
    /// The first node whose `prop` is the string `want`.
    pub(crate) fn find_str(&self, prop: &[u8], want: &[u8]) -> Option<usize> {
        (0..nn()).find(|&i| self.str_is(i, prop, want))
    }
    pub(crate) fn name_starts(&self, i: usize, p: &[u8]) -> bool {
        let n = node(i);
        n.name_len >= p.len() && (0..p.len()).all(|j| self.b(n.name + j) == p[j])
    }
    pub(crate) fn by_phandle(&self, ph: u32) -> Option<usize> {
        if ph == 0 {
            return None;
        }
        (0..nn()).find(|&i| node(i).phandle == ph)
    }
    pub(crate) fn parent(&self, i: usize) -> Option<usize> {
        let p = node(i).parent;
        if p == u16::MAX {
            None
        } else {
            Some(p as usize)
        }
    }
    /// #address-cells of node i (for its children's reg), default 2.
    fn addr_cells(&self, i: usize) -> u32 {
        self.u32_of(i, b"#address-cells").unwrap_or(2)
    }
    /// The first address in node i's reg, read with its parent's #address-cells.
    pub(crate) fn reg_addr(&self, i: usize) -> Option<u64> {
        let cells = self.parent(i).map_or(2, |p| self.addr_cells(p));
        let (o, l) = self.prop(i, b"reg")?;
        match cells {
            1 if l >= 4 => Some(self.be32(o) as u64),
            2 if l >= 8 => Some(self.be64(o)),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- SCMI
const SHM_STATUS: usize = 0x04;
const SHM_FLAGS: usize = 0x10;
const SHM_LEN: usize = 0x14;
const SHM_HDR: usize = 0x18;
const SHM_PAYLOAD: usize = 0x1C;
const PROTO_CLOCK: u32 = 0x14;
const CLOCK_RATE_SET: u32 = 0x5;
const CLOCK_RATE_GET: u32 = 0x6;
const CLOCK_CONFIG_SET: u32 = 0x7;

#[derive(Clone, Copy)]
struct Scmi {
    smc_id: u32,
    shmem: usize,
    clock_ph: u32,
}

static mut TOKEN: u32 = 0;

fn smc(fid: u32) -> u64 {
    let mut x0 = fid as u64;
    unsafe {
        core::arch::asm!(
            "smc #0",
            inout("x0") x0,
            inout("x1") 0u64 => _,
            inout("x2") 0u64 => _,
            inout("x3") 0u64 => _,
            out("x4") _, out("x5") _, out("x6") _, out("x7") _, out("x8") _,
            out("x9") _, out("x10") _, out("x11") _, out("x12") _, out("x13") _,
            out("x14") _, out("x15") _, out("x16") _, out("x17") _,
        );
    }
    x0
}

fn scmi_call(s: &Scmi, msg: u32, payload: &[u32], resp: &mut [u32]) -> Result<(), &'static str> {
    let sh = s.shmem;
    let t0 = time::uptime_ms_raw();
    loop {
        smp::dcache_clean(sh as u64, 0x100);
        if rd(sh + SHM_STATUS) & 1 != 0 {
            break;
        }
        if time::uptime_ms_raw().saturating_sub(t0) > 50 {
            return Err("SCMI channel busy");
        }
        time::delay_us(50);
    }
    let token = unsafe {
        let t = (core::ptr::read_volatile(core::ptr::addr_of!(TOKEN)) + 1) & 0x3FF;
        core::ptr::write_volatile(core::ptr::addr_of_mut!(TOKEN), t);
        t
    };
    wr(sh + SHM_STATUS, 0);
    wr(sh + SHM_FLAGS, 0);
    wr(sh + SHM_LEN, 4 + 4 * payload.len() as u32);
    wr(sh + SHM_HDR, (msg & 0xFF) | (PROTO_CLOCK << 10) | (token << 18));
    for (k, v) in payload.iter().enumerate() {
        wr(sh + SHM_PAYLOAD + 4 * k, *v);
    }
    smp::dcache_clean(sh as u64, 0x100);
    unsafe { core::arch::asm!("dsb sy", "isb") };
    let _ = smc(s.smc_id);
    smp::dcache_clean(sh as u64, 0x100);
    let st = rd(sh + SHM_STATUS);
    if st & 1 == 0 {
        return Err("SCMI no reply");
    }
    if st & 2 != 0 {
        return Err("SCMI channel error");
    }
    if rd(sh + SHM_PAYLOAD) != 0 {
        return Err("SCMI refused");
    }
    for (k, v) in resp.iter_mut().enumerate() {
        *v = rd(sh + SHM_PAYLOAD + 4 + 4 * k);
    }
    Ok(())
}

fn rate_get(s: &Scmi, id: u32) -> Result<u64, &'static str> {
    let mut r = [0u32; 2];
    scmi_call(s, CLOCK_RATE_GET, &[id], &mut r)?;
    Ok(r[0] as u64 | ((r[1] as u64) << 32))
}

fn rate_set(s: &Scmi, id: u32, hz: u64) -> Result<(), &'static str> {
    scmi_call(s, CLOCK_RATE_SET, &[0, id, hz as u32, (hz >> 32) as u32], &mut [])
}

/// The firmware's clock `id` switched on, by its own hand (the chip's random
/// number generator has such a one, random.rs).
pub fn firmware_clock_on(dtb: *const u8, id: u32) -> Result<(), &'static str> {
    let d = Dt::open(dtb).ok_or("no device tree")?;
    if !d.index() {
        return Err("the device tree could not be read");
    }
    let s = find_scmi(&d).ok_or("the firmware's clocks are not in the device tree")?;
    scmi_call(&s, CLOCK_CONFIG_SET, &[id, 1], &mut [])
}

// ---------------------------------------------------------------- the firmware's clocks in the tree
/// The firmware's interface as the tree names it: the call, the shared
/// memory, and the phandle clocks of its clock protocol are named by.
fn find_scmi(d: &Dt) -> Option<Scmi> {
    let mut scmi: Option<Scmi> = None;
    for i in 0..nn() {
        if !d.compatible(i, b"arm,scmi-smc") {
            continue;
        }
        let smc_id = d.u32_of(i, b"arm,smc-id").unwrap_or(0);
        let sh = d.u32_of(i, b"shmem").and_then(|p| d.by_phandle(p));
        let shmem = sh.and_then(|s| {
            if !d.compatible(s, b"arm,scmi-shmem") {
                return None;
            }
            let off = d.reg_addr(s)?;
            let parent_base = d.parent(s).filter(|&p| d.parent(p).is_some()).and_then(|p| d.reg_addr(p)).unwrap_or(0);
            Some((parent_base + off) as usize)
        });
        let clock_ph = (0..nn()).find(|&j| node(j).parent as usize == i && d.u32_of(j, b"reg") == Some(PROTO_CLOCK)).map_or(0, |j| node(j).phandle);
        if let Some(shmem) = shmem {
            if smc_id != 0 && shmem != 0 && shmem < 0x1000_0000 && clock_ph != 0 {
                scmi = Some(Scmi { smc_id, shmem, clock_ph });
            }
        }
    }
    scmi
}

/// Where `want` stands in a node's list of names (clock-names): 0 for the first.
fn name_index(d: &Dt, i: usize, prop: &[u8], want: &[u8]) -> Option<usize> {
    let (o, l) = d.prop(i, prop)?;
    let (mut k, mut idx) = (0usize, 0usize);
    while k < l {
        let mut m = 0;
        while k + m < l && d.b(o + k + m) != 0 {
            m += 1;
        }
        if m == want.len() && (0..m).all(|j| d.b(o + k + j) == want[j]) {
            return Some(idx);
        }
        k += m + 1;
        idx += 1;
    }
    None
}

/// The n-th of a node's `clocks`: (its provider's phandle, its first cell).
/// Each entry is as long as its own provider's #clock-cells says; a provider
/// the tree does not have, or one without that property, ends the reading.
fn clock_at(d: &Dt, i: usize, n: usize) -> Option<(u32, u32)> {
    let (o, l) = d.prop(i, b"clocks")?;
    let (mut k, mut idx) = (0usize, 0usize);
    while k + 4 <= l {
        let ph = d.be32(o + k);
        let cells = d.by_phandle(ph).and_then(|p| d.u32_of(p, b"#clock-cells"))? as usize;
        if cells > 4 || k + 4 + 4 * cells > l {
            return None;
        }
        if idx == n {
            return Some((ph, if cells >= 1 { d.be32(o + k + 4) } else { 0 }));
        }
        k += 4 + 4 * cells;
        idx += 1;
    }
    None
}

/// The card host's clocks that are the firmware's: the interface, the id of
/// the host's input clock (`ciu`, which the card's own clock is made from)
/// and of its bus clock (`biu`, its registers'), as the host's node names them.
static mut CARD: Option<(Scmi, u32, Option<u32>)> = None;

/// At boot, before the card's speed is set (sd.rs): the card host at `base`
/// in the tree, and those of its clocks the firmware runs. Whatever cpufreq=
/// says and whatever the chip's grade: this is the card's clock, not a core's.
/// True when the host's input clock is the firmware's.
pub fn card_clocks_init(dtb: *const u8, base: u64) -> bool {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(CARD), None) };
    let d = match Dt::open(dtb) {
        Some(d) => d,
        None => return false,
    };
    if !d.index() {
        return false;
    }
    let scmi = match find_scmi(&d) {
        Some(s) => s,
        None => return false,
    };
    let host = match (0..nn()).find(|&i| d.compatible(i, b"rockchip,rk3288-dw-mshc") && d.reg_addr(i) == Some(base)) {
        Some(h) => h,
        None => return false,
    };
    let firmware = |name: &[u8]| name_index(&d, host, b"clock-names", name).and_then(|n| clock_at(&d, host, n)).filter(|&(ph, _)| ph == scmi.clock_ph).map(|(_, id)| id);
    let ciu = match firmware(b"ciu") {
        Some(id) => id,
        None => return false,
    };
    let biu = firmware(b"biu");
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(CARD), Some((scmi, ciu, biu))) };
    true
}

fn card() -> Option<(Scmi, u32, Option<u32>)> {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(CARD)) }
}

/// The firmware's number for the card host's input clock (for the log).
pub fn card_clock_id() -> Option<u32> {
    card().map(|(_, ciu, _)| ciu)
}

/// The card host's input clock as the firmware has it now, in Hz.
pub fn card_clock_hz() -> Option<u64> {
    let (s, ciu, _) = card()?;
    rate_get(&s, ciu).ok().filter(|&h| h != 0)
}

/// The firmware asked for `hz` on the card host's input clock. What it gave
/// is `card_clock_hz` afterwards (it takes the nearest rate it has below).
pub fn card_clock_set(hz: u64) -> Result<(), &'static str> {
    let (s, ciu, _) = card().ok_or("the card host's clock is not the firmware's")?;
    rate_set(&s, ciu, hz)
}

/// The card host's bus clock (its registers') as the firmware has it, in Hz.
pub fn card_bus_hz() -> Option<u64> {
    let (s, _, biu) = card()?;
    rate_get(&s, biu?).ok().filter(|&h| h != 0)
}

// ---------------------------------------------------------------- RK8602
const RK8602_ID1: u8 = 0x03;
const RK8602_CHIP_ID: u8 = 10;

pub fn uv_of(sel: u8) -> u32 {
    500_000 + 6_250 * sel as u32
}

/// The selector at or just above `uv` (never below it), if in range.
pub fn sel_for(uv: u32) -> Option<u8> {
    if uv < 500_000 {
        return None;
    }
    let s = (uv - 500_000 + 6_249) / 6_250;
    if s > 159 {
        None
    } else {
        Some(s as u8)
    }
}

fn reg_read(bus: &I2c, addr: u8, r: u8) -> Option<u8> {
    let mut b = [0u8; 1];
    bus.write_read(addr, &[r], &mut b).ok()?;
    Some(b[0])
}

fn reg_write(bus: &I2c, addr: u8, r: u8, v: u8) -> bool {
    bus.write(addr, &[r, v]).is_ok() && reg_read(bus, addr, r) == Some(v)
}

/// The cluster's voltage selector now (either kind of supply).
fn vread(c: &Cluster) -> Option<u8> {
    match c.kind {
        0 => reg_read(&I2c { base: c.bus }, c.addr, c.vol_reg),
        2 => rkspi::read_half(&c.pins, c.vol_reg as u16),
        _ => rkspi::read(&Spi { base: c.bus }, c.addr as u32, c.vol_reg as u16),
    }
}

/// Write the cluster's voltage selector; true only if it reads back.
fn vwrite(c: &Cluster, v: u8) -> bool {
    match c.kind {
        0 => reg_write(&I2c { base: c.bus }, c.addr, c.vol_reg, v),
        2 => rkspi::write_half(&c.pins, c.vol_reg as u16, v),
        _ => rkspi::write(&Spi { base: c.bus }, c.addr as u32, c.vol_reg as u16, v),
    }
}

/// The bus's pins by role from its pinctrl-0 groups: the one-pin group is
/// the chip select, the three-pin group is clock, data-in, data-out in the
/// order rk3588s-pinctrl.dtsi lists them.
fn spi_pins(d: &Dt, bus_node: usize) -> Option<Pins> {
    let mut pins = Pins { cs: (0, 0), clk: (0, 0), mosi: (0, 0), miso: (0, 0) };
    let mut have_cs = false;
    let mut have_data = false;
    let (o, l) = d.prop(bus_node, b"pinctrl-0")?;
    let mut q = 0;
    while q + 4 <= l {
        if let Some(g) = d.by_phandle(d.be32(o + q)) {
            if let Some((po, pl)) = d.prop(g, b"rockchip,pins") {
                let n = pl / 16;
                if n == 1 {
                    pins.cs = (d.be32(po), d.be32(po + 4));
                    have_cs = true;
                } else if n == 3 {
                    pins.clk = (d.be32(po), d.be32(po + 4));
                    pins.miso = (d.be32(po + 16), d.be32(po + 20));
                    pins.mosi = (d.be32(po + 32), d.be32(po + 36));
                    have_data = true;
                }
            }
        }
        q += 4;
    }
    if have_cs && have_data { Some(pins) } else { None }
}

/// An opened supply: where its voltage register is, its limits, and its value now.
#[derive(Clone, Copy)]
struct Supply {
    kind: u8,
    bus: usize,
    addr: u8,
    /// kind 2: the bus's pins, hand-clocked
    pins: Pins,
    vol_reg: u8,
    max_uv: u32,
    ramp: u32,
    cur: u8,
}

/// BUCK n of a node named dcdc-reg<n>.
fn buck_number(d: &Dt, reg: usize) -> Option<u32> {
    // mainline names the RK806's rails dcdc-reg1..10, Rockchip's own trees
    // (Forlinx's loader passes one) DCDC_REG1..10: the same rails
    let n = node(reg);
    let p: &[u8] = if d.name_starts(reg, b"dcdc-reg") {
        b"dcdc-reg"
    } else if d.name_starts(reg, b"DCDC_REG") {
        b"DCDC_REG"
    } else {
        return None;
    };
    if n.name_len <= p.len() || n.name_len > p.len() + 2 {
        return None;
    }
    let mut v = 0u32;
    for k in p.len()..n.name_len {
        let c = d.b(n.name + k);
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u32;
    }
    Some(v)
}

/// The sibling regulator node for BUCK m (under the same regulators node).
fn buck_node(d: &Dt, regs: usize, m: u32) -> Option<usize> {
    (0..nn()).find(|&j| node(j).parent as usize == regs && buck_number(d, j) == Some(m))
}

/// Open a cluster's supply: an RK8602 on I2C, or an RK806 BUCK on SPI. Nothing
/// is written; the chip is identified and, for the RK806, the BUCK and its
/// neighbours must read inside the ranges the tree declares for their rails
/// (a register map off by one would land on another rail and fail this).
fn open_supply(d: &Dt, reg: usize) -> Result<Supply, &'static str> {
    if d.compatible(reg, b"rockchip,rk8602") || d.compatible(reg, b"rockchip,rk8603") {
        let bus_node = d.parent(reg).ok_or("regulator bus not found")?;
        let base = match d.reg_addr(bus_node) {
            Some(b) if b >= 0xFD00_0000 && b < 0x1_0000_0000 => b as usize,
            _ => return Err("regulator bus not found"),
        };
        let addr = match d.u32_of(reg, b"reg") {
            Some(a) if a < 0x80 => a as u8,
            _ => return Err("regulator address not found"),
        };
        bus_up(d, bus_node, base);
        let bus = I2c { base };
        match reg_read(&bus, addr, RK8602_ID1) {
            Some(v) if v & 0x0F == RK8602_CHIP_ID => {}
            _ => return Err("regulator did not identify as an RK8602"),
        }
        // which of its two voltages is live: mainline's trees say it as
        // fcs,suspend-voltage-selector, Rockchip's own (Forlinx's loader
        // passes one) as rockchip,suspend-voltage-selector; raise() sets
        // both selectors, so a tree that has it wrong cannot leave the
        // cores fast on the old voltage
        let sel_id = d
            .u32_of(reg, b"fcs,suspend-voltage-selector")
            .or_else(|| d.u32_of(reg, b"rockchip,suspend-voltage-selector"))
            .unwrap_or(0);
        let vol_reg = if sel_id == 1 { 0x06 } else { 0x07 };
        let cur = match reg_read(&bus, addr, vol_reg) {
            Some(s) if s < 160 => s,
            _ => return Err("regulator voltage unreadable"),
        };
        return Ok(Supply {
            kind: 0,
            bus: base,
            addr,
            pins: rkspi::NO_PINS,
            vol_reg,
            max_uv: d.u32_of(reg, b"regulator-max-microvolt").unwrap_or(0).min(MAX_UV),
            ramp: d.u32_of(reg, b"regulator-ramp-delay").unwrap_or(0),
            cur,
        });
    }
    let n = buck_number(d, reg).ok_or("supply is neither an RK8602 nor an RK806 BUCK")?;
    let regs = d.parent(reg).ok_or("supply is neither an RK8602 nor an RK806 BUCK")?;
    let pmic = d.parent(regs).ok_or("supply is neither an RK8602 nor an RK806 BUCK")?;
    if !d.compatible(pmic, b"rockchip,rk806") {
        return Err("supply is neither an RK8602 nor an RK806 BUCK");
    }
    let spi_node = d.parent(pmic).ok_or("PMIC bus not found")?;
    let base = match d.reg_addr(spi_node) {
        Some(b) if b >= 0xFD00_0000 && b < 0x1_0000_0000 => b as usize,
        _ => return Err("PMIC bus not found"),
    };
    let cs = match d.u32_of(pmic, b"reg") {
        Some(c) if c <= 1 => c,
        _ => return Err("PMIC chip select not found"),
    };
    let vol_reg = rkspi::buck_on_vsel(n).ok_or("BUCK number out of range")? as u8;
    // the bus search below is bring-up detail: quiet unless hom3os.verbose,
    // and loud again on every way out of this function
    struct Loud;
    impl Drop for Loud {
        fn drop(&mut self) {
            crate::quiet(false);
        }
    }
    crate::quiet(true);
    let _loud = Loud;
    puts(", the PMIC on SPI @");
    crate::put_hex(base as u64);
    puts(" (log stops here = bus stall)");
    spi_up(d, spi_node, base);
    let spi = Spi { base };
    let mut wire = Wire::Ctrl(spi, cs);
    let mut pins = rkspi::NO_PINS;
    if !rkspi::identify(&spi, cs) {
        wire_probe(d, spi_node);
        // a 3-wire bus: the controller only ever hears itself; the pins by hand
        let p = spi_pins(d, spi_node).ok_or("PMIC did not identify as an RK806 (and its pins are not in the tree)")?;
        if !rkspi::identify_half(&p) {
            return Err("PMIC did not identify as an RK806 either way");
        }
        pins = p;
        wire = Wire::Gpio(p);
    }
    let mut checked = 0;
    for m in [n.wrapping_sub(1), n, n + 1] {
        let j = match buck_node(d, regs, m) {
            Some(j) => j,
            None => continue,
        };
        let (lo, hi) = match (d.u32_of(j, b"regulator-min-microvolt"), d.u32_of(j, b"regulator-max-microvolt")) {
            (Some(lo), Some(hi)) => (lo, hi),
            _ => continue,
        };
        let r = rkspi::buck_on_vsel(m).ok_or("BUCK number out of range")?;
        let uv = match rkspi::read_w(&wire, r) {
            Some(sel) => rkspi::buck_uv(sel),
            None => return Err("PMIC register unreadable"),
        };
        if uv < lo || uv > hi {
            return Err("PMIC registers do not match the device tree's rails");
        }
        checked += 1;
    }
    if checked < 2 {
        return Err("too few rails to check the PMIC's register map against");
    }
    let cur = match rkspi::read_w(&wire, vol_reg as u16) {
        Some(s) if s < 160 => s,
        _ => return Err("regulator voltage unreadable"),
    };
    Ok(Supply {
        kind: if matches!(wire, Wire::Gpio(_)) { 2 } else { 1 },
        bus: base,
        addr: cs as u8,
        pins,
        vol_reg,
        max_uv: d.u32_of(reg, b"regulator-max-microvolt").unwrap_or(0).min(MAX_UV),
        ramp: d.u32_of(reg, b"regulator-ramp-delay").unwrap_or(0),
        cur,
    })
}

/// The voltage a cluster's own table asks for at `hz` (None if no point has
/// that rate): the least of them, as Rockchip's own tables carry a point per
/// chip grade at one rate (the RK3588J's and RK3588M's at higher voltages).
fn opp_uv_at(d: &Dt, opp_ph: u32, hz: u64) -> Option<u32> {
    let t = d.by_phandle(opp_ph)?;
    let mut least: Option<u32> = None;
    for j in 0..nn() {
        if node(j).parent as usize != t || !d.name_starts(j, b"opp") {
            continue;
        }
        if let Some((o, 8)) = d.prop(j, b"opp-hz") {
            if d.be64(o) == hz {
                if let Some(uv) = d.u32_of(j, b"opp-microvolt") {
                    least = Some(least.map_or(uv, |l: u32| l.min(uv)));
                }
            }
        }
    }
    least
}

/// HOM3OS's top point for a cluster of these cores (CORE_A55 / CORE_A76),
/// when its regulator can reach the voltage: Err(the voltage it needs) when it
/// cannot, Err(0) for cores HOM3OS has no points for.
fn native_top(core: u8, max_uv: u32) -> Result<(u64, u32), u32> {
    let (hz, uv) = match core {
        CORE_A55 => A55_TOP,
        CORE_A76 => A76_TOP,
        _ => return Err(0),
    };
    if uv > max_uv || uv > MAX_UV || hz > MAX_HZ || sel_for(uv).is_none() {
        return Err(uv);
    }
    Ok((hz, uv))
}

// ---------------------------------------------------------------- clusters
const MAX_CLUSTERS: usize = 4;

#[derive(Clone, Copy)]
struct Cluster {
    cores: u8,
    /// CORE_A55, CORE_A76, or 0
    core: u8,
    /// the cores' mem-supply where the tree names one (Rockchip's trees do:
    /// the same regulator as cpu-supply on every RK3588 board seen)
    mem_ph: u32,
    /// the supply: 0 = an RK8602 on I2C (big cores), 1 = an RK806 BUCK on
    /// SPI (little cores), 2 = the same RK806 over its pins hand-clocked
    /// (a 3-wire bus)
    kind: u8,
    pins: Pins,
    clk_ph: u32,
    clk_id: u32,
    supply_ph: u32,
    opp_ph: u32,
    scaled: bool,
    bus: usize,
    addr: u8,
    vol_reg: u8,
    max_uv: u32,
    ramp: u32,
    boot_hz: u64,
    boot_uv: u32,
    top_hz: u64,
    top_uv: u32,
    /// at its boot rate for now: too hot
    throttled: bool,
    /// its voltage has been raised for the top rate (it stays up from then on)
    lifted: bool,
}

const EMPTY: Cluster = Cluster {
    cores: 0, core: 0, mem_ph: 0, kind: 0, pins: rkspi::NO_PINS, clk_ph: 0, clk_id: 0, supply_ph: 0, opp_ph: 0, scaled: false, bus: 0, addr: 0, vol_reg: 0,
    max_uv: 0, ramp: 0, boot_hz: 0, boot_uv: 0, top_hz: 0, top_uv: 0, throttled: false, lifted: false,
};

static mut CL: [Cluster; MAX_CLUSTERS] = [EMPTY; MAX_CLUSTERS];
static mut NCL: usize = 0;
static mut SCMI: Option<Scmi> = None;
static mut BUSES_UP: [usize; 4] = [0; 4];

fn cl(i: usize) -> Cluster {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(CL[i])) }
}
fn set_cl(i: usize, c: Cluster) {
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(CL[i]), c) }
}
fn ncl() -> usize {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(NCL)) }
}

fn put_cores(m: u8) {
    let first = m.trailing_zeros();
    let last = 7 - m.leading_zeros();
    puts("cpu");
    put_dec(first);
    if last != first {
        puts("-");
        put_dec(last);
    }
}

fn put_mhz(hz: u64) {
    put_u64(hz / 1_000_000);
    puts(" MHz");
}

/// e.g. 1.000 V
fn put_mv(uv: u32) {
    put_dec(uv / 1_000_000);
    puts(".");
    let mv = (uv % 1_000_000) / 1000;
    if mv < 100 {
        puts("0");
    }
    if mv < 10 {
        puts("0");
    }
    put_dec(mv);
    puts(" V");
}

/// Bring up the I2C bus a regulator sits on (pins from its pinctrl-0, 100 kHz).
fn bus_up(d: &Dt, bus_node: usize, base: usize) {
    let up = unsafe { &mut *core::ptr::addr_of_mut!(BUSES_UP) };
    if up.contains(&base) {
        return;
    }
    pins_up(d, bus_node);
    // the input clock is 100 or 200 MHz depending on the firmware's choice: timing for
    // 200 MHz keeps the bus at or below 100 kHz either way
    let tm = calc::i2c_v1_timing(200_000_000, 100_000);
    I2c { base }.configure(&tm);
    if let Some(slot) = up.iter_mut().find(|b| **b == 0) {
        *slot = base;
    }
}

/// The pins of every group a bus node names in pinctrl-0 (the SPI node names
/// two: its chip select and its data lines).
/// The decisive check for a bus that echoes its own bytes: the bus's pins as
/// plain GPIO, each driven in turn while the others are read, before any SPI
/// is involved. A pin that follows another is tied to it on the board as
/// wired; none following means the loop is inside the controller. The pins
/// go back to their function afterwards; for the log only.
fn wire_probe(d: &Dt, bus_node: usize) {
    let mut pins = [(0u32, 0u32, 0u32); 8];
    let mut n = 0;
    if let Some((o, l)) = d.prop(bus_node, b"pinctrl-0") {
        let mut q = 0;
        while q + 4 <= l && n < 8 {
            if let Some(g) = d.by_phandle(d.be32(o + q)) {
                if let Some((po, pl)) = d.prop(g, b"rockchip,pins") {
                    let mut k = 0;
                    while k + 16 <= pl && n < 8 {
                        pins[n] = (d.be32(po + k), d.be32(po + k + 4), d.be32(po + k + 8));
                        n += 1;
                        k += 16;
                    }
                }
            }
            q += 4;
        }
    }
    if n < 2 {
        return;
    }
    for i in 0..n {
        soc::iomux(pins[i].0, pins[i].1, 0);
        soc::gpio_input(soc::gpio_base(pins[i].0), pins[i].1);
    }
    puts(", wire probe:");
    for i in 0..n {
        let (b, p, _) = pins[i];
        soc::gpio_output(soc::gpio_base(b), p);
        let mut follows = [false; 8];
        for j in 0..n {
            follows[j] = j != i;
        }
        for &level in [false, true, false, true].iter() {
            soc::gpio_set(soc::gpio_base(b), p, level);
            time::delay_us(50);
            for j in 0..n {
                if j != i && soc::gpio_level(soc::gpio_base(pins[j].0), pins[j].1) != level as u32 {
                    follows[j] = false;
                }
            }
        }
        soc::gpio_input(soc::gpio_base(b), p);
        puts(" ");
        put_dec(b);
        puts("-");
        put_dec(p);
        puts(" ->");
        let mut any = false;
        for j in 0..n {
            if follows[j] {
                puts(" ");
                put_dec(pins[j].0);
                puts("-");
                put_dec(pins[j].1);
                any = true;
            }
        }
        if !any {
            puts(" none");
        }
    }
    for i in 0..n {
        soc::iomux(pins[i].0, pins[i].1, pins[i].2);
    }
}

/// The bus's pins from its pinctrl-0 groups: function, the pull the group's
/// config node names (pcfg_pull_up... / pcfg_pull_down...; a pull-up makes
/// an unanswered input read as ones, which the log can tell from a chip
/// answering zeros), and the drive strength it names (drive-strength, as in
/// pcfg_pull_up_drv_level_1: the level itself, as Linux writes it on this
/// chip). Each pin is logged with its function read back.
pub(crate) fn pins_up(d: &Dt, bus_node: usize) {
    if let Some((o, l)) = d.prop(bus_node, b"pinctrl-0") {
        let mut q = 0;
        while q + 4 <= l {
            if let Some(g) = d.by_phandle(d.be32(o + q)) {
                if let Some((po, pl)) = d.prop(g, b"rockchip,pins") {
                    let mut k = 0;
                    while k + 16 <= pl {
                        let (bank, pin, func) = (d.be32(po + k), d.be32(po + k + 4), d.be32(po + k + 8));
                        soc::iomux(bank, pin, func);
                        let cfg = d.by_phandle(d.be32(po + k + 12));
                        let pull = match cfg {
                            Some(c) if d.prop(c, b"bias-pull-up").is_some() => Some(soc::Pull::Up),
                            Some(c) if d.prop(c, b"bias-pull-down").is_some() => Some(soc::Pull::Down),
                            _ => None,
                        };
                        let drive = match cfg.and_then(|c| d.prop(c, b"drive-strength")) {
                            Some((o, 4)) if d.be32(o) <= 15 => Some(d.be32(o)),
                            _ => None,
                        };
                        if let Some(p) = pull {
                            soc::pull(bank, pin, p);
                        }
                        if let Some(v) = drive {
                            soc::drive(bank, pin, v);
                        }
                        if !crate::verbose() {
                            k += 16;
                            continue;
                        }
                        puts(", pin ");
                        put_dec(bank);
                        puts("-");
                        put_dec(pin);
                        puts(" f");
                        put_dec(func);
                        puts(" now f");
                        put_dec(soc::iomux_get(bank, pin));
                        if let Some(p) = pull {
                            puts(if p == soc::Pull::Up { " up" } else { " down" });
                        }
                        if let Some(v) = drive {
                            puts(" drive ");
                            put_dec(v);
                        }
                        k += 16;
                    }
                }
            }
            q += 4;
        }
    }
}

/// Bring up the SPI bus the PMIC sits on: its pins, master mode 0, and a clock
/// divider that keeps SCLK at or below the PMIC's 1 MHz for an input clock up
/// to 200 MHz (slower if the firmware left the input lower).
fn spi_up(d: &Dt, spi_node: usize, base: usize) {
    let up = unsafe { &mut *core::ptr::addr_of_mut!(BUSES_UP) };
    if up.contains(&base) {
        return;
    }
    pins_up(d, spi_node);
    Spi { base }.setup(200);
    if let Some(slot) = up.iter_mut().find(|b| **b == 0) {
        *slot = base;
    }
}

/// At boot, after the thermal sensors: find the clusters and raise those that can be.
pub fn init(dtb: *const u8, off: bool) {
    if off {
        puts("    cpufreq: off (hom3os.cpufreq=off): cores stay at their boot rate\n");
        return;
    }
    if crate::board::GRADE != crate::board::Grade::Rk3588 {
        puts("    cpufreq: this board's chip is an RK3588J or RK3588M (its board file), rated lower than the RK3588 HOM3OS has points for: cores stay at their boot rate\n");
        return;
    }
    let d = match Dt::open(dtb) {
        Some(d) => d,
        None => {
            puts("    cpufreq: no device tree: cores stay at their boot rate\n");
            return;
        }
    };
    if !d.index() {
        puts("    cpufreq: device tree too large or malformed: cores stay at their boot rate\n");
        return;
    }
    // the firmware's SCMI interface
    let scmi = match find_scmi(&d) {
        Some(s) => s,
        None => {
            puts("    cpufreq: no SCMI clock interface in the device tree: cores stay at their boot rate\n");
            return;
        }
    };
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(SCMI), Some(scmi)) };
    // the clusters: cores grouped by their clock
    let mut n = 0usize;
    for i in 0..nn() {
        let p = match d.parent(i) {
            Some(p) => p,
            None => continue,
        };
        if !d.name_starts(p, b"cpus") || !d.name_starts(i, b"cpu@") {
            continue;
        }
        let mpidr = d.u32_of(i, b"reg").unwrap_or(u32::MAX);
        let core = (mpidr >> 8) & 0xF;
        if core > 7 {
            continue;
        }
        let (clk_ph, clk_id) = match d.prop(i, b"clocks") {
            Some((o, l)) if l >= 8 => (d.be32(o), d.be32(o + 4)),
            _ => continue,
        };
        let supply_ph = d.u32_of(i, b"cpu-supply").unwrap_or(0);
        let mem_ph = d.u32_of(i, b"mem-supply").unwrap_or(0);
        let opp_ph = d.u32_of(i, b"operating-points-v2").unwrap_or(0);
        let kind = if d.compatible(i, b"arm,cortex-a55") {
            CORE_A55
        } else if d.compatible(i, b"arm,cortex-a76") {
            CORE_A76
        } else {
            0
        };
        let k = (0..n).find(|&k| cl(k).clk_ph == clk_ph && cl(k).clk_id == clk_id);
        match k {
            Some(k) => {
                let mut c = cl(k);
                c.cores |= 1 << core;
                if c.core != kind {
                    c.core = 0; // two kinds of core on one clock: no points for that
                }
                // Rockchip's trees name the supplies on a cluster's first core
                // only: whichever core of it carries them
                if c.supply_ph == 0 {
                    c.supply_ph = supply_ph;
                }
                if c.mem_ph == 0 {
                    c.mem_ph = mem_ph;
                }
                if c.opp_ph == 0 {
                    c.opp_ph = opp_ph;
                }
                set_cl(k, c);
            }
            None if n < MAX_CLUSTERS => {
                let mut c = EMPTY;
                c.cores = 1 << core;
                c.core = kind;
                c.mem_ph = mem_ph;
                c.clk_ph = clk_ph;
                c.clk_id = clk_id;
                c.supply_ph = supply_ph;
                c.opp_ph = opp_ph;
                set_cl(n, c);
                n += 1;
            }
            None => {}
        }
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(NCL), n) };
    for k in 0..n {
        let mut c = cl(k);
        puts("    cpufreq: ");
        put_cores(c.cores);
        puts(": ");
        if c.clk_ph != scmi.clock_ph {
            puts("clock is not the firmware's (SCMI): stays at its boot rate\n");
            continue;
        }
        let boot_hz = match rate_get(&scmi, c.clk_id) {
            Ok(h) => h,
            Err(e) => {
                puts(e);
                puts(": stays at its boot rate\n");
                continue;
            }
        };
        c.boot_hz = boot_hz;
        put_mhz(boot_hz);
        let reg = match d.by_phandle(c.supply_ph) {
            Some(r) => r,
            None => {
                puts(", no supply in the device tree: stays at its boot rate\n");
                set_cl(k, c);
                continue;
            }
        };
        if c.mem_ph != 0 && c.mem_ph != c.supply_ph {
            // its memories on a rail of their own, which HOM3OS does not raise
            puts(", its memories have a supply of their own: stays at its boot rate\n");
            set_cl(k, c);
            continue;
        }
        let sup = match open_supply(&d, reg) {
            Ok(s) => s,
            Err(e) => {
                puts(", ");
                puts(e);
                puts(": stays at its boot rate\n");
                set_cl(k, c);
                continue;
            }
        };
        c.kind = sup.kind;
        c.bus = sup.bus;
        c.addr = sup.addr;
        c.pins = sup.pins;
        c.vol_reg = sup.vol_reg;
        c.max_uv = sup.max_uv;
        c.ramp = sup.ramp;
        c.boot_uv = uv_of(sup.cur);
        puts(" @ ");
        put_mv(c.boot_uv);
        // the voltage it booted with covers the rate it booted at (its own table)
        if let Some(need) = opp_uv_at(&d, c.opp_ph, boot_hz) {
            if c.boot_uv < need {
                puts(", below its own table for this rate: left as it is\n");
                set_cl(k, c);
                continue;
            }
        }
        let (top_hz, top_uv) = match native_top(c.core, c.max_uv) {
            Ok(t) => t,
            Err(0) => {
                puts(", cores HOM3OS has no points for (neither Cortex-A55 nor Cortex-A76): stays\n");
                set_cl(k, c);
                continue;
            }
            Err(need) => {
                puts(", its top point needs ");
                put_mv(need);
                puts(", above its regulator's limit of ");
                put_mv(c.max_uv);
                puts(": stays\n");
                set_cl(k, c);
                continue;
            }
        };
        if top_hz <= boot_hz {
            puts(", already at its top rate\n");
            set_cl(k, c);
            continue;
        }
        c.top_hz = top_hz;
        c.top_uv = top_uv.max(c.boot_uv);
        match raise(&scmi, &mut c) {
            Ok(got) => {
                puts(" -> ");
                put_mhz(got);
                puts(" @ ");
                put_mv(uv_of(vread(&c).unwrap_or(0)));
                puts("\n");
                c.scaled = true;
                c.lifted = true;
            }
            Err(e) => {
                puts(", raise refused (");
                puts(e);
                puts("): back at its boot rate and voltage\n");
            }
        }
        set_cl(k, c);
    }
}

/// A cluster down from its top rate: to the rate it booted at, never under
/// DOWN_HZ, and to DOWN_HZ where the firmware refuses the first. The firmware
/// sets the rates of its own table and no other, and a boot loader can leave a
/// cluster at one that is not in it (the crystal's 24 MHz, 900 MHz): asked for
/// that one again, the firmware refuses, and a hot cluster would stay at its
/// top rate until the chip switches itself off. Every table has DOWN_HZ, and
/// every voltage a cluster starts with carries it. Ok: the rate it is at then.
const DOWN_HZ: u64 = 816_000_000;
fn step_down(s: &Scmi, c: &Cluster) -> Result<u64, &'static str> {
    let first = c.boot_hz.max(DOWN_HZ).min(c.top_hz);
    match rate_set(s, c.clk_id, first) {
        Ok(()) => Ok(first),
        Err(e) if first == DOWN_HZ || DOWN_HZ > c.top_hz => Err(e),
        Err(_) => rate_set(s, c.clk_id, DOWN_HZ).map(|_| DOWN_HZ),
    }
}

/// Voltage up (if needed), wait for it, then the rate; a refused rate puts the
/// voltage back. An RK8602 keeps two voltages, one for each state of its VSEL
/// pin: the tree names the live one, and the other is raised as well before
/// the rate (and put back with it), so the cores never run the top rate on a
/// voltage the chip is not taking. Returns the rate the firmware reports
/// afterwards.
fn raise(s: &Scmi, c: &mut Cluster) -> Result<u64, &'static str> {
    let sel = sel_for(c.top_uv).ok_or("voltage out of range")?;
    if uv_of(sel) > c.max_uv || uv_of(sel) > MAX_UV {
        return Err("voltage above the regulator's limit");
    }
    // the lowest voltage the cores may be on now: what the ramp must climb from
    let mut from_uv = c.boot_uv;
    // an RK8602's other selector (0x06 <-> 0x07): raised first, its old value kept
    let mut other_was: Option<u8> = None;
    if c.kind == 0 {
        let bus = I2c { base: c.bus };
        let other = c.vol_reg ^ 0x01;
        let was = match reg_read(&bus, c.addr, other) {
            Some(v) if v < 160 => v,
            _ => return Err("the regulator's other voltage unreadable"),
        };
        if uv_of(was) < c.top_uv {
            if !reg_write(&bus, c.addr, other, sel) {
                return Err("regulator write did not read back");
            }
            other_was = Some(was);
            from_uv = from_uv.min(uv_of(was));
        }
    }
    let put_other_back = |c: &Cluster| {
        if let Some(v) = other_was {
            let _ = reg_write(&I2c { base: c.bus }, c.addr, c.vol_reg ^ 0x01, v);
        }
    };
    let mut raised = false;
    if c.top_uv > c.boot_uv {
        if !vwrite(c, sel) {
            put_other_back(c);
            return Err("regulator write did not read back");
        }
        raised = true;
    }
    if raised || other_was.is_some() {
        // ramp: the tree's rate (uV/us), else a conservative 1 mV/us; plus margin
        let delta = c.top_uv.saturating_sub(from_uv);
        let ramp = if c.ramp > 0 { c.ramp } else { 1000 };
        time::delay_us((delta / ramp) as u64 + 200);
    }
    let undo = |c: &Cluster| {
        if raised {
            if let Some(sel) = sel_for(c.boot_uv) {
                let _ = vwrite(c, sel);
            }
        }
        put_other_back(c);
    };
    if let Err(e) = rate_set(s, c.clk_id, c.top_hz) {
        undo(c);
        return Err(e);
    }
    match rate_get(s, c.clk_id) {
        Ok(h) => Ok(h),
        Err(e) => {
            let _ = step_down(s, c);
            undo(c);
            Err(e)
        }
    }
}

/// Once a second with the hottest sensor: step the raised clusters down to their
/// boot rate when hot, back up when cool (the voltage stays where it was: a
/// higher voltage at a lower rate is safe). One that has never been up goes up
/// as at the boot, voltage first.
pub fn tick(hottest_mc: i32) {
    let s = match unsafe { core::ptr::read_volatile(core::ptr::addr_of!(SCMI)) } {
        Some(s) => s,
        None => return,
    };
    for k in 0..ncl() {
        let mut c = cl(k);
        if !c.scaled {
            continue;
        }
        if !c.throttled && hottest_mc >= HOT_MC {
            if let Ok(down) = step_down(&s, &c) {
                c.throttled = true;
                puts("cpufreq: hot, ");
                put_cores(c.cores);
                puts(" back to ");
                put_mhz(down);
                puts("\n");
            }
        } else if c.throttled && hottest_mc <= COOL_MC {
            let up = if c.lifted {
                rate_set(&s, c.clk_id, c.top_hz)
            } else {
                raise(&s, &mut c).map(|_| ())
            };
            match up {
                Ok(()) => {
                    puts("cpufreq: cool, ");
                    c.throttled = false;
                    c.lifted = true;
                    put_cores(c.cores);
                    puts(" up to ");
                    put_mhz(c.top_hz);
                    puts("\n");
                }
                // refused at its first raise: at its boot rate and voltage
                // again, and left there
                Err(e) if !c.lifted => {
                    c.scaled = false;
                    c.throttled = false;
                    puts("cpufreq: ");
                    put_cores(c.cores);
                    puts(", raise refused (");
                    puts(e);
                    puts("): stay at their boot rate\n");
                }
                Err(_) => {}
            }
        }
        set_cl(k, c);
    }
}

/// Which cores a program's threads may use: the fastest raised cluster(s), so
/// a raised little cluster never draws the app off the big cores.
pub fn program_mask(online: u64) -> u64 {
    let mut top = 0u64;
    for k in 0..ncl() {
        let c = cl(k);
        if c.scaled && c.top_hz > top {
            top = c.top_hz;
        }
    }
    let mut m = 0u64;
    for k in 0..ncl() {
        let c = cl(k);
        if c.scaled && c.top_hz == top {
            m |= c.cores as u64;
        }
    }
    let f = m & online;
    if f != 0 {
        f
    } else {
        online
    }
}

/// `cpu` on the console: each cluster now.
pub fn report() {
    let s = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(SCMI)) };
    if ncl() == 0 {
        puts("cpufreq: not running (see the boot log's cpufreq lines)\n");
        return;
    }
    for k in 0..ncl() {
        let c = cl(k);
        put_cores(c.cores);
        puts(": ");
        match s.map(|s| rate_get(&s, c.clk_id)) {
            Some(Ok(h)) => put_mhz(h),
            _ => puts("rate unknown"),
        }
        if c.bus != 0 {
            if let Some(sel) = vread(&c) {
                puts(" @ ");
                put_mv(uv_of(sel));
            }
        }
        if c.scaled {
            puts(if !c.throttled {
                " (raised)"
            } else {
                " (throttled: hot)"
            });
        } else {
            puts(" (boot rate)");
        }
        puts("\n");
    }
}
