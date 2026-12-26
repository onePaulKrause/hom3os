//! Arithmetic of the display, the sound clock and the I2C buses: no register
//! is touched here, so a PC can check every line of it.

/// The nearest whole number to a / b (0 when b is 0).
pub fn drc(a: u64, b: u64) -> u64 {
    if b == 0 { 0 } else { (a + b / 2) / b }
}

/// A picture's timing: how many pixels and lines are shown, where the sync
/// pulse starts and ends, and how long a line and a frame are in all.
#[derive(Clone, Copy)]
pub struct Mode {
    pub clock_khz: u32,
    pub hdisplay: u32,
    pub hsync_start: u32,
    pub hsync_end: u32,
    pub htotal: u32,
    pub vdisplay: u32,
    pub vsync_start: u32,
    pub vsync_end: u32,
    pub vtotal: u32,
}

impl Mode {
    /// HOM3OS's own screen (panel.rs) at the pixel clock it really gets.
    pub fn from_panel(clock_khz: u32) -> Mode {
        let ([w, a, b, c], [h, d, e, f]) = (crate::panel::across(), crate::panel::down());
        Mode {
            clock_khz,
            hdisplay: w,
            hsync_start: w + a,
            hsync_end: w + a + b,
            htotal: w + a + b + c,
            vdisplay: h,
            vsync_start: h + d,
            vsync_end: h + d + e,
            vtotal: h + d + e + f,
        }
    }
}

/// One direction of a picture as a video port counts it, from the sync
/// pulse on: the whole length, the pulse, the first visible place and the one
/// after the last.
#[derive(Clone, Copy)]
pub struct Axis {
    pub total: u32,
    pub sync: u32,
    pub from: u32,
    pub to: u32,
}

impl Axis {
    fn new(shown: u32, sync_start: u32, sync_end: u32, total: u32) -> Axis {
        let from = total - sync_start;
        Axis { total, sync: sync_end - sync_start, from, to: from + shown }
    }
}

/// What a video port is told of a picture. `lead`: how many pixel clocks its
/// background starts ahead of it.
#[derive(Clone, Copy)]
pub struct VpRegs {
    pub x: Axis,
    pub y: Axis,
    pub lead: u32,
}

pub fn vp_regs(m: &Mode, lead: u32) -> VpRegs {
    VpRegs {
        x: Axis::new(m.hdisplay, m.hsync_start, m.hsync_end, m.htotal),
        y: Axis::new(m.vdisplay, m.vsync_start, m.vsync_end, m.vtotal),
        lead,
    }
}

/// A clock made from a PLL by a whole divider.
#[derive(Clone, Copy)]
pub struct Pick {
    pub mux: u32,
    /// the divider as its field holds it: less one
    pub field: u32,
    pub hz: u64,
}

/// The clock nearest to `target` that one of `parents` (its number, its rate)
/// gives with a divider up to `max`; none when that is a third or more away.
pub fn pick_div(target: u64, parents: &[(u32, u64)], max: u64) -> Option<Pick> {
    if target == 0 {
        return None;
    }
    let all = parents.iter().filter(|p| p.1 != 0).flat_map(|&(mux, rate)| (1..=max).map(move |d| Pick { mux, field: d as u32 - 1, hz: rate / d }));
    all.min_by_key(|p| p.hz.abs_diff(target)).filter(|p| p.hz.abs_diff(target) < target / 3)
}

#[derive(Clone, Copy)]
pub struct I2cTiming {
    pub div_low: u32,
    pub div_high: u32,
    pub tuning: u32,
}

/// An I2C bus at `bus` hertz or just under it. The controller counts the
/// clock line's low and high time in eights of its input clock; both are
/// given half a period (5 us at 100 kHz, where the standard asks for 4.7 and
/// 4.0). Of the finer settings: data changes three eights into the low time, a start
/// is held for two high times and a stop for one.
pub fn i2c_v1_timing(clk: u64, bus: u64) -> I2cTiming {
    let half = clk.div_ceil(16 * bus).max(2) as u32;
    I2cTiming { div_low: half - 1, div_high: half - 1, tuning: 2 << 8 | 1 << 12 }
}

/// The sound's master clock from a PLL: a whole divider, then a fraction of
/// two 16-bit numbers, exact. (divider's field, the rate between, the two.)
/// The fraction works down from at least twenty times its own rate; of the
/// dividers that allow it the largest is taken.
pub fn audio_src(pll: u64, want: u64) -> Option<(u32, u64, u32, u32)> {
    (1..=32).rev().filter(|d| pll % d == 0).find_map(|d| {
        let from = pll / d;
        if want == 0 || from < 20 * want {
            return None;
        }
        let (mut a, mut b) = (want, from);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        match (want / a, from / a) {
            (n @ ..=0xFFFF, m @ ..=0xFFFF) => Some((d as u32 - 1, from, n as u32, m as u32)),
            _ => None,
        }
    })
}

/// The I2S clocks for two channels of 32 clocks each: (the master clock's
/// divider to the bit clock, the bit clock's to a frame), less one each.
pub fn i2s_divs(master: u64, rate: u64) -> (u32, u32) {
    (drc(master, 64 * rate).max(1) as u32 - 1, 64 - 1)
}
