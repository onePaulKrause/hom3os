//! Real-time clock. The board's battery-backed HYM8563 is found
//! through the device tree: the node with compatible "haoyu,hym8563" gives its
//! I2C controller, its address and (via the controller's pinctrl-0) its pins.
//! Wall time = the chip's time read at boot + uptime since. No chip in the
//! tree, no answer on the bus, or a chip that has lost its time (no backup
//! battery): the build date stays and the console says so plainly; `date set`
//! writes a correct time back to the chip. Times are UTC.

use crate::calc;
use crate::fdt::Fdt;
use crate::i2c::I2c;
use crate::rk3588 as soc;
use crate::time;

/// RK3588 I2C controllers 0..=8 (rk3588s.dtsi); 0 sits in the PMU domain.
pub const I2C_BASES: [u64; 9] = [
    0xFD88_0000,
    0xFEA9_0000,
    0xFEAA_0000,
    0xFEAB_0000,
    0xFEAC_0000,
    0xFEAD_0000,
    0xFEC8_0000,
    0xFEC9_0000,
    0xFECA_0000,
];

// HYM8563 registers
const REG_CTRL1: u8 = 0x00;
const REG_SEC: u8 = 0x02;
const CTRL1_STOP: u8 = 0x20;
const SEC_VL: u8 = 0x80; // voltage low: the time is not valid

pub const SRC_BUILD: u8 = 0;
pub const SRC_CHIP: u8 = 1;
pub const SRC_SET: u8 = 2;

static mut BUS: usize = 0;
static mut ADDR: u8 = 0;
static mut INDEX: u8 = 0;
static mut WALL: u64 = 0; // wall seconds minus uptime seconds; 0 = not known
static mut SOURCE: u8 = SRC_BUILD;

fn uptime_s() -> u64 {
    time::cntpct() / time::cntfrq().max(1)
}

/// Seconds to add to uptime for wall time; 0 when no clock is known (callers
/// fall back to the build date).
pub fn wall_offset() -> u64 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(WALL)) }
}

/// The time of day from outside (a virtual machine's: the computer's own).
pub fn known(epoch: u64) {
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(WALL), epoch.saturating_sub(uptime_s()));
        core::ptr::write_volatile(core::ptr::addr_of_mut!(SOURCE), SRC_CHIP);
    }
}

pub fn source() -> u8 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(SOURCE)) }
}

/// Which I2C controller (0..=8) the chip is on, when found.
pub fn bus_index() -> Option<u8> {
    if unsafe { core::ptr::read_volatile(core::ptr::addr_of!(BUS)) } == 0 {
        None
    } else {
        Some(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(INDEX)) })
    }
}

fn set_wall(epoch: u64, src: u8) {
    let w = epoch.saturating_sub(uptime_s());
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(WALL), w.max(1));
        core::ptr::write_volatile(core::ptr::addr_of_mut!(SOURCE), src);
    }
}

fn bus() -> Option<(I2c, u8)> {
    let b = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(BUS)) };
    if b == 0 {
        return None;
    }
    Some((I2c { base: b }, unsafe { core::ptr::read_volatile(core::ptr::addr_of!(ADDR)) }))
}

/// clk_i2cN rate: CLKSEL38 bit (5 + N) picks the 200 MHz or 100 MHz source
/// (as clk_i2c7, bit 12, in stages.rs).
pub fn i2c_clk(n: u32) -> u64 {
    let (gpll, _) = soc::pll_hz(&soc::GPLL);
    let (cpll, _) = soc::pll_hz(&soc::CPLL);
    let sel = (crate::mmio::rd(soc::clksel(38)) >> (5 + n)) & 1;
    let reg = crate::mmio::rd(soc::clksel(if sel == 0 { 1 } else { 0 }));
    let parent = if (reg >> 11) & 1 == 0 { gpll } else { cpll };
    parent / ((((reg >> 6) & 0x1F) as u64) + 1)
}

fn bcd(v: u8) -> u32 {
    ((v >> 4) as u32) * 10 + (v & 0x0F) as u32
}

fn to_bcd(v: u32) -> u8 {
    (((v / 10) << 4) | (v % 10)) as u8
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian), after Howard
/// Hinnant's date algorithms (public domain), as is the way back below.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// (year, month, day) for days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Seconds since 1970 from date and time fields; None when out of range.
pub fn epoch_from(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Option<u64> {
    if !(1970..=2099).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    let days = days_from_civil(y, mo, d);
    Some(days as u64 * 86_400 + (h as u64) * 3600 + (mi as u64) * 60 + s as u64)
}

/// "YYYY-MM-DD HH:MM:SS" for an epoch, into `out`; returns the length (19).
pub fn format(epoch: u64, out: &mut [u8; 19]) -> usize {
    let days = (epoch / 86_400) as i64;
    let rem = epoch % 86_400;
    let (y, m, d) = civil_from_days(days);
    let fields: [(u64, usize); 6] = [(y as u64, 4), (m as u64, 2), (d as u64, 2), (rem / 3600, 2), (rem % 3600 / 60, 2), (rem % 60, 2)];
    let seps: [u8; 5] = [b'-', b'-', b' ', b':', b':'];
    let mut i = 0;
    for (k, (v, w)) in fields.iter().enumerate() {
        let mut div = 1u64;
        for _ in 1..*w {
            div *= 10;
        }
        let mut v = *v;
        while div > 0 && i < 19 {
            out[i] = b'0' + ((v / div) % 10) as u8;
            v %= div;
            div /= 10;
            i += 1;
        }
        if k < 5 && i < 19 {
            out[i] = seps[k];
            i += 1;
        }
    }
    i
}

/// Parse "YYYY-MM-DD HH:MM:SS" (or with a T between date and time).
pub fn parse(s: &[u8]) -> Option<u64> {
    let mut nums = [0u32; 6];
    let mut k = 0;
    let mut cur = 0u32;
    let mut digits = 0;
    for &c in s.iter().chain(b" ".iter()) {
        if c.is_ascii_digit() {
            cur = cur * 10 + (c - b'0') as u32;
            digits += 1;
        } else if digits > 0 {
            if k >= 6 {
                return None;
            }
            nums[k] = cur;
            k += 1;
            cur = 0;
            digits = 0;
        }
    }
    if k != 6 {
        return None;
    }
    epoch_from(nums[0] as i64, nums[1], nums[2], nums[3], nums[4], nums[5])
}

/// Find the chip, bring up its bus and read the time. Ok(epoch) when the chip
/// holds a valid time (wall time is then set from it).
pub fn init(fdt: &Fdt) -> Result<u64, &'static str> {
    let (base, addr, pinctrl) = fdt.rtc_hym8563().ok_or("no HYM8563 clock chip in the device tree")?;
    let n = I2C_BASES.iter().position(|&b| b == base).ok_or("clock chip on an unknown I2C controller")? as u32;
    if n == 0 {
        return Err("clock chip on i2c0 (power domain): not supported yet");
    }
    // clocks and resets: pclk_i2cN = CLKGATE_CON10 bit (7+N), clk_i2cN =
    // CLKGATE_CON11 bit (N-1); resets in SOFTRST_CON10/11 at the same bits
    // (as I2C7: gate 10 bit 14, gate 11 bit 6, resets 0xAE and 0xB6).
    soc::ungate(soc::clkgate(10), 1 << (7 + n));
    soc::ungate(soc::clkgate(11), 1 << (n - 1));
    soc::rst_deassert(0xA0 + 7 + n);
    soc::rst_deassert(0xB0 + n - 1);
    let mut pins = [(0u32, 0u32, 0u32); 8];
    let np = fdt.pinctrl_pins(pinctrl, &mut pins);
    if np == 0 {
        return Err("no pin assignment for the clock chip's I2C bus in the device tree");
    }
    for &(bank, pin, func) in pins[..np].iter() {
        if soc::iomux(bank, pin, func).is_none() {
            return Err("clock chip pins could not be set (unknown bank or pin)");
        }
    }
    let tm = calc::i2c_v1_timing(i2c_clk(n), 100_000);
    let b = I2c { base: base as usize };
    b.configure(&tm);
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(BUS), base as usize);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(ADDR), addr);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(INDEX), n as u8);
    }
    let t = read_chip()?;
    // The chip has no battery on this board: when power returns it starts
    // from a default (HOM3 Linux's driver then sets 2021-01-01), and the
    // bit that says "time lost" is cleared by whoever writes it next. A date
    // before this build of HOM3OS can only be such a leftover.
    if !believable(t, build_epoch()) {
        return Err("the clock chip's date is earlier than this build of HOM3OS, so it is not believed (no backup battery: it restarts from a default): type `date set YYYY-MM-DD HH:MM:SS`");
    }
    set_wall(t, SRC_CHIP);
    Ok(t)
}

/// Seconds since 1970 when this HOM3OS was built.
pub fn build_epoch() -> u64 {
    let mut v = 0u64;
    for b in env!("HOM3OS_BUILD_EPOCH").bytes() {
        if b.is_ascii_digit() {
            v = v * 10 + (b - b'0') as u64;
        }
    }
    v
}

/// The earliest the date can be when it is not known: this build's own date
/// plus the time HOM3OS has been up. HOM3 Linux is told it as a floor
/// (hom3.floor= on its command line): its own clock restarts from an older
/// saved date at every power-on, and a clock at least this late is nearer.
pub fn floor_epoch() -> u64 {
    build_epoch() + uptime_s()
}

/// A time read from the chip is believed only from this build's date on.
pub const fn believable(t: u64, build: u64) -> bool {
    t >= build
}

/// Wall time now, when it is known (the chip, believed, or `date set`): what
/// HOM3 Linux is told at its start (hom3.time= on its command line), so both
/// sides of the machine show the same date.
pub fn known_epoch() -> Option<u64> {
    let w = wall_offset();
    if w == 0 {
        None
    } else {
        Some(w + uptime_s())
    }
}

/// The chip's current time as an epoch; Err when it has lost its time.
pub fn read_chip() -> Result<u64, &'static str> {
    let (b, addr) = bus().ok_or("clock chip not initialised")?;
    let mut r = [0u8; 7];
    if b.write_read(addr, &[REG_SEC], &mut r).is_err() {
        return Err("clock chip does not answer on its I2C bus");
    }
    if r[0] & SEC_VL != 0 {
        return Err("clock chip has lost its time (no backup battery?): type `date set YYYY-MM-DD HH:MM:SS`");
    }
    let s = bcd(r[0] & 0x7F);
    let mi = bcd(r[1] & 0x7F);
    let h = bcd(r[2] & 0x3F);
    let d = bcd(r[3] & 0x3F);
    let mo = bcd(r[5] & 0x1F);
    let y = 2000 + bcd(r[6]) as i64;
    epoch_from(y, mo, d, h, mi, s).ok_or("clock chip holds an impossible date: type `date set YYYY-MM-DD HH:MM:SS`")
}

/// Set wall time, and the chip when there is one (`date set`).
pub fn set(epoch: u64) -> Result<(), &'static str> {
    set_wall(epoch, SRC_SET);
    let (b, addr) = match bus() {
        Some(x) => x,
        None => return Err("wall time set until the next boot (no clock chip to keep it)"),
    };
    let days = (epoch / 86_400) as i64;
    let rem = (epoch % 86_400) as u32;
    let (y, m, d) = civil_from_days(days);
    let wd = ((days + 4).rem_euclid(7)) as u32; // 1970-01-01 was a Thursday (4)
    let regs = [
        REG_SEC,
        to_bcd(rem % 60),
        to_bcd(rem % 3600 / 60),
        to_bcd(rem / 3600),
        to_bcd(d),
        to_bcd(wd),
        to_bcd(m),
        to_bcd((y - 2000).clamp(0, 99) as u32),
    ];
    if b.write(addr, &[REG_CTRL1, CTRL1_STOP]).is_err() || b.write(addr, &regs).is_err() || b.write(addr, &[REG_CTRL1, 0]).is_err() {
        return Err("wall time set, but the clock chip did not take it");
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(SOURCE), SRC_CHIP) };
    Ok(())
}
