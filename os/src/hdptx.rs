//! The physical layer of the two HDMI outputs (the RK3588's HDPTX blocks),
//! sending TMDS.
//!
//! What such a block's registers have to hold was read off a running board:
//! all 436 of them on the Orange Pi 5 Plus while it drove a monitor at an 85.5
//! MHz pixel clock (October 2026), and HOM3OS's own link, compared with that
//! reading, stood at the same 436 values. The tables below are that reading. A
//! start resets the block, looks at each register and writes the ones that
//! differ, so a register that comes out of reset right is left alone, and the
//! log says how many had to be written.
//!
//! One group in it belongs to the picture, not to the block: the numbers of
//! its PLL. They follow from the pixel clock (`numbers` below).

use crate::mmio::{poll_us, rd, show, wr};
use crate::rk3588 as soc;
use crate::time;

/// One block: its registers, its word in the general register files, and its
/// resets (numbered as the vendor's trees number them).
pub struct Phy {
    base: usize,
    grf: usize,
    /// its register bus
    bus: u32,
    /// first start, common part, lanes
    parts: [u32; 3],
}

pub const PHY0: Phy = Phy {
    base: 0xFED6_0000,
    grf: 0xFD5E_0000,
    bus: soc::RST_P_HDPTX0,
    parts: [soc::RST_HDPTX0_INIT, soc::RST_HDPTX0_CMN, soc::RST_HDPTX0_LANE],
};
pub const PHY1: Phy = Phy { base: 0xFED7_0000, grf: 0xFD5E_4000, bus: 0x486, parts: [0xC003F, 0xC0040, 0xC0041] };

const FIRST: usize = 0;
const COMMON_PART: usize = 1;
const LANES: usize = 2;

// Its control word: bit 0 eDP instead of HDMI, and what may run.
const CONTROL: usize = 0x00;
const EDP: u32 = 1 << 0;
const REFERENCE: u32 = 1 << 5; // the bandgap
const BIAS: u32 = 1 << 6;
const PLL: u32 = 1 << 7;
// Its status word.
const STATUS: usize = 0x80;
const LANES_READY: u32 = 1 << 1;
const CLOCK_READY: u32 = 1 << 2;
const LOCKED: u32 = 1 << 3;

// ---- the reading -------------------------------------------------------------
// Four areas of 8-bit registers, one every four bytes. The tail of each area
// is left out: no start has ever had to write it.
const COMMON_AT: usize = 0x000;
const COMMON: [u8; 0xA0] = [
    0x04, 0x00, 0x30, 0x00, 0x55, 0x55, 0x00, 0x00, 0x00, 0x0c, 0x83, 0x06, 0x20, 0xb8, 0x0f, 0x0f, // 000
    0x04, 0x01, 0x26, 0x22, 0x24, 0x77, 0x08, 0x20, 0x04, 0x48, 0x01, 0x00, 0x01, 0x64, 0x14, 0x00, // 010
    0x00, 0x00, 0x11, 0x00, 0x00, 0x53, 0x00, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, // 020
    0x00, 0x30, 0x0b, 0x23, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x40, 0x0c, 0x83, // 030
    0x06, 0x20, 0x78, 0x00, 0x46, 0x24, 0xdd, 0x00, 0x11, 0xfa, 0x08, 0x00, 0x01, 0x64, 0x34, 0x00, // 040
    0x00, 0xd6, 0x7d, 0x7d, 0x7d, 0xd6, 0x7d, 0x7d, 0x7d, 0x11, 0xb0, 0x33, 0x25, 0x0c, 0x4f, 0x01, // 050
    0xd6, 0x4e, 0x4e, 0x4e, 0x0f, 0x10, 0x14, 0x14, 0x14, 0x02, 0x12, 0x04, 0x01, 0x13, 0x13, 0x13, // 060
    0x01, 0x18, 0x18, 0x30, 0x04, 0x20, 0x30, 0x08, 0x0c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // 070
    0x00, 0x01, 0x04, 0x24, 0x20, 0x03, 0xb1, 0x04, 0x00, 0x00, 0x55, 0x25, 0x2c, 0x22, 0x14, 0x20, // 080
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x12, 0x04, 0x11, 0x00, 0x05, 0x00, 0x00, 0x00, // 090
];
const SIDE_AT: usize = 0x100;
const SIDE: [u8; 0x20] = [
    0x00, 0x00, 0x03, 0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, // 100
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // 110
];
const TOP_AT: usize = 0x200;
const TOP: [u8; 8] = [0x06, 0x07, 0xc1, 0xf0, 0x7c, 0x1f, 0x07, 0x0f];
/// The four lanes, 0x100 apart, hold the same but for one register.
const LANE_AT: [usize; 4] = [0x300, 0x400, 0x500, 0x600];
const LANE: [u8; 0x22] = [
    0x00, 0x40, 0x00, 0x2f, 0x00, 0x03, 0x1c, 0x20, 0x00, 0x00, 0x17, 0x77, 0x77, 0x77, 0x38, 0x00, // 300
    0x03, 0x0f, 0x00, 0x00, 0x00, 0x21, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x02, 0x15, // 310
    0xa0, 0x14, // 320
];
/// The clock's lane has this one another way.
const CLOCK_LANE: usize = 3;
const CLOCK_LANE_IS: (usize, u8) = (0x1E, 0x0a);
/// The PLL's output gate: opened when its numbers are in.
const PLL_GATE: usize = 0x86;

// ---- the PLL's numbers ----------------------------------------------------------
/// The PLL's numbers for one pixel clock. In words, with the 24 MHz crystal:
///
///   oscillator = 24 MHz x mult, plus or minus num/den x step/16
///   step       = 24 MHz x mult / ratio
///   bit rate   = oscillator x 2 / post          (ten bits a pixel a lane)
///
/// The formula fits the reading: 214, minus 16/214, a ratio of 4 and a
/// divider of 12 make 855 Mbit/s, ten times the 85.5 MHz of that monitor.
#[derive(Clone, Copy, PartialEq)]
pub struct Pll {
    pub mult: u8,
    pub post: u8,
    pub minus: bool,
    pub num: u8,
    pub den: u8,
    pub ratio: u8,
}

/// The bit rate the block was read at (kbit/s a lane), and its numbers there.
const READ_AT: u32 = 855_000;
const AS_READ: Pll = Pll { mult: 214, post: 12, minus: true, num: 16, den: 214, ratio: 4 };

/// The formats HOM3OS offers a monitor, by bit rate (ten times the pixel
/// clock, in kbit/s): the computers' and televisions' clocks from 27 to
/// 297 MHz. None is above 340 MHz: beyond it HDMI wants the picture scrambled.
const RATES: [u32; 15] = [
    270_000, 337_500, 400_000, 650_000, 742_500, 835_000, 855_000, 1_065_000, 1_080_000, 1_190_000, 1_462_500, 1_485_000, 1_540_000, 1_620_000,
    2_970_000,
];

const fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The numbers for a bit rate (kbit/s). The smallest divider that keeps the
/// oscillator at 2.4 GHz or more (the largest one when none does), the
/// nearest multiple of the crystal, and the rest by the fraction. None when
/// the fraction would not fit its two registers.
pub const fn numbers(rate: u32) -> Option<Pll> {
    if rate == READ_AT {
        return Some(AS_READ);
    }
    const POSTS: [u8; 6] = [2, 4, 6, 8, 12, 16];
    let mut k = 0;
    while k < POSTS.len() - 1 && rate / 2 * (POSTS[k] as u32) < 2_400_000 {
        k += 1;
    }
    let post = POSTS[k];
    let osc = rate / 2 * post as u32;
    let mult = (osc + 11_999) / 24_000; // the nearest; halfway, the lower
    if mult < 80 || mult > 170 {
        return None;
    }
    let whole = mult * 24_000;
    let (minus, off) = if osc < whole { (true, whole - osc) } else { (false, osc - whole) };
    // the step's ratio: keeps the step between 330 and 510 MHz
    let ratio: u8 = if mult >= 112 { 8 } else { 6 };
    if off == 0 {
        return Some(Pll { mult: mult as u8, post, minus: false, num: 0, den: 1, ratio });
    }
    // num/den = off / (step/16) = 16 x ratio x off / whole
    let (n, d) = (16 * ratio as u32 * off, whole);
    let g = gcd(n, d);
    let (mut n, mut d) = (n / g, d / g);
    while n < 16 && d <= 127 {
        (n, d) = (2 * n, 2 * d);
    }
    if n > 127 || d > 255 {
        return None;
    }
    Some(Pll { mult: mult as u8, post, minus, num: n as u8, den: d as u8, ratio })
}

/// The numbers for a bit rate HOM3OS offers, or none.
pub fn lookup(rate: u32) -> Option<Pll> {
    if RATES.contains(&rate) {
        numbers(rate)
    } else {
        None
    }
}

/// The reading's common area with a PLL's numbers in place of the ones read.
fn common_for(c: Pll) -> [u8; COMMON.len()] {
    let mut r = COMMON;
    r[0x51] = c.mult;
    r[0x55] = c.mult; // the same again, for the search for the lock
    r[0x5A] = (c.post - 1) << 4;
    r[PLL_GATE] = (c.post - 1) << 4 | 1;
    // the fraction: on or off as a whole, its sign, its two halves
    r[0x5E] = if c.num == 0 { 0 } else { COMMON[0x5E] };
    r[0x64] = COMMON[0x64] & !(1 << 3) | (c.minus as u8) << 3;
    r[0x60] = c.den;
    r[0x65] = c.num;
    // the step's ratio, told as (n + 3) - a/b: 8 is 5 and 0/1, the others leave one off
    let (n, a) = if c.ratio == 8 { (5, 0) } else { (c.ratio - 2, 1) };
    r[0x69] = COMMON[0x69] & !7 | n;
    r[0x6C] = a;
    r[0x70] = 1;
    r
}

// ---- the block --------------------------------------------------------------------
impl Phy {
    fn control(&self, which: u32, on: bool) {
        wr(self.grf + CONTROL, which << 16 | if on { which } else { 0 });
    }

    fn reg(&self, n: usize) -> usize {
        self.base + 4 * n
    }

    /// The registers from `first` on brought to `want`: those that differ are
    /// written. Returns how many.
    fn settle(&self, first: usize, want: &[u8]) -> u32 {
        let mut written = 0;
        for (k, &v) in want.iter().enumerate() {
            let a = self.reg(first + k);
            if rd(a) & 0xFF != v as u32 {
                wr(a, v as u32);
                written += 1;
            }
        }
        written
    }

    /// Everything in it stopped and held, its registers back at reset.
    fn still(&self) {
        self.control(PLL | BIAS | REFERENCE, false);
        for r in self.parts {
            soc::rst_assert(r);
        }
        soc::rst_assert(self.bus);
        time::delay_us(30);
        soc::rst_deassert(self.bus);
        time::delay_us(5);
    }
}

/// Let its registers be reached (its clocks are on: hdmi::clocks).
pub fn probe_resets(p: &Phy) {
    soc::rst_deassert(p.bus);
}

pub fn power_off(p: &Phy) {
    p.still();
}

/// The PLL up at this picture's rate: from here the block gives the video
/// port its pixel clock. False: it did not start.
pub fn pll_on(p: &Phy, c: Pll) -> bool {
    p.still();
    p.control(EDP, false);
    let mut r = common_for(c);
    let gate = r[PLL_GATE];
    r[PLL_GATE] = gate & !1;
    let n = p.settle(COMMON_AT, &r);
    wr(p.reg(PLL_GATE), gate as u32);
    crate::mmio::note_dec("HDMI PHY: common registers written", n as u64);
    p.control(BIAS | REFERENCE, true);
    time::delay_us(20);
    soc::rst_deassert(p.parts[FIRST]);
    time::delay_us(20);
    p.control(PLL, true);
    time::delay_us(20);
    soc::rst_deassert(p.parts[COMMON_PART]);
    poll_us(1_000, || status(p) & CLOCK_READY != 0)
}

/// The three data pairs and the clock pair on, behind a running PLL. True:
/// the lanes are ready and the PLL is locked.
pub fn lanes_on(p: &Phy, _c: Pll) -> bool {
    let mut n = p.settle(SIDE_AT, &SIDE) + p.settle(TOP_AT, &TOP);
    for (k, &at) in LANE_AT.iter().enumerate() {
        let mut lane = LANE;
        if k == CLOCK_LANE {
            lane[CLOCK_LANE_IS.0] = CLOCK_LANE_IS.1;
        }
        n += p.settle(at, &lane);
    }
    crate::mmio::note_dec("HDMI PHY: lane registers written", n as u64);
    soc::rst_deassert(p.parts[LANES]);
    let up = LANES_READY | LOCKED;
    poll_us(5_000, || status(p) & up == up)
}

pub fn status(p: &Phy) -> u32 {
    rd(p.grf + STATUS)
}

pub fn dump(p: &Phy) {
    show("HDMI PHY control", p.grf + CONTROL);
    show("HDMI PHY status", p.grf + STATUS);
    show("HDMI PHY multiplier", p.reg(0x51));
    show("HDMI PHY divider", p.reg(0x5A));
    show("HDMI PHY PLL gate", p.reg(PLL_GATE));
    show("HDMI PHY lanes", p.reg(TOP_AT + 7));
}
