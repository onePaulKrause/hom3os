//! Temperature: the TSADC's seven sensors, the automatic fan and the
//! over-temperature limits.
//!
//! A sensor gives a code of nine bits. The chip's curve from code to degrees
//! is six points with straight lines between them (CURVE). The controller
//! looks at all seven by itself every 2.5 ms; a reading of 120 C four times
//! in a row resets the chip, whatever HOM3OS is doing then.
//!
//! The clock must come from the 24 MHz crystal: CRU_CLKSEL_CON41 bit 8 set
//! (0 selects GPLL and the readings are meaningless), divided by 12 to the
//! 2 MHz the board's device tree asks for. Gates and resets are left at their reset state
//! (clocks on, controller idle), which is how HOM3OS always finds them.
//!
//! Limits and fan curve are the Orange Pi's own, from its device tree: levels
//! 0 50 100 150 200 255 at 50/55/60/65/70 C, power off at 115 C, the chip's
//! own reset at 120 C. Going down, a fan level holds until 2 C under its trip.
//! The 120 C chip reset is armed only once a round of readings is plausible,
//! so a misread can never reset the board in a loop; until then the fan is
//! held at full speed.
//!
//! Where the facts come from: Linux's driver for the chip's sensors, for the
//! places of the registers and the curve's points. The code is HOM3's own.

use crate::fan;
use crate::mmio::{rd, wr};
use crate::{put_dec, puts};

const TSADC: usize = 0xFEC0_0000;
const CLKSEL41: usize = 0xFD7C_0000 + 0x300 + 41 * 4;

// The controller. In the three words of switches the upper half says which bits
// of the lower one a write changes.
const RUN: usize = 0x04; // bit 0: it reads by itself; bit 8: the reset pin's polarity
const READS: usize = 0x0C; // a bit for each sensor
const TO_PIN: usize = 0x18; // too hot: tell the pin
const TO_RESET: usize = 0x1C; // too hot: reset the chip
const HOT_TIMES: [usize; 2] = [0x14C, 0x150]; // how many readings in a row count: warning, reset
const EVERY: [usize; 2] = [0x154, 0x158]; // ticks of 0.5 us between readings: normal, when hot

const fn data(ch: usize) -> usize {
    0x2C + 4 * ch
}

/// The code that is too hot for sensor `ch`.
const fn too_hot(ch: usize) -> usize {
    0x10C + 4 * ch
}

const DATA_MASK: u32 = 0x1FF;
/// 5000 ticks of 0.5 us: 2.5 ms.
const TICKS: u32 = 5000;
const IN_A_ROW: u32 = 4;

/// Bit `n` of a word of switches, on or off, the others as they are.
fn switch(at: usize, n: usize, on: bool) {
    wr(TSADC + at, 1 << (16 + n) | (on as u32) << n);
}

pub const CHANNELS: usize = 7;
pub const NAMES: [&str; CHANNELS] = ["package", "big0", "big1", "little", "center", "gpu", "npu"];

/// The sensors' curve: (code, thousandths of a degree C), straight between the points.
const CURVE: [(u32, i32); 6] = [(194, -60_000), (215, -40_000), (285, 25_000), (350, 85_000), (395, 125_000), (455, 180_000)];

pub const TSHUT_MC: i32 = 120_000;
pub const CRIT_MC: i32 = 115_000;
const TRIPS_MC: [i32; 5] = [50_000, 55_000, 60_000, 65_000, 70_000];
const LEVELS: [u32; 6] = [0, 50, 100, 150, 200, 255];
const HYST_MC: i32 = 2_000;
/// a round is plausible when every sensor reads in this range, all within SPREAD
const SANE_LO_MC: i32 = 0;
const SANE_HI_MC: i32 = 100_000;
const SPREAD_MC: i32 = 20_000;
/// seconds at or above the critical trip before HOM3OS saves and powers off
pub const CRIT_SECONDS: u8 = 3;

/// 0 not started, 1 readings good, 2 readings not plausible (fan held full)
static mut STATE: u8 = 0;
static mut ARMED: bool = false;
/// -1 automatic, else the percent set with `fan`
static mut MANUAL: i16 = -1;
static mut LEVEL: usize = 0;
static mut HOT: u8 = 0;
static mut LAST: [i32; CHANNELS] = [i32::MIN; CHANNELS];

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}

fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

/// What a code says. None below the curve (a sensor that gives nothing);
/// above it the curve's end.
pub fn code_to_mc(code: u32) -> Option<i32> {
    let code = code & DATA_MASK;
    if code < CURVE[0].0 {
        return None;
    }
    for w in CURVE.windows(2) {
        let ((c0, t0), (c1, t1)) = (w[0], w[1]);
        if code < c1 {
            return Some(t0 + (t1 - t0) * (code - c0) as i32 / (c1 - c0) as i32);
        }
    }
    Some(CURVE[CURVE.len() - 1].1)
}

/// The code a temperature gives, or none off the curve.
pub fn mc_to_code(mc: i32) -> Option<u32> {
    for w in CURVE.windows(2) {
        let ((c0, t0), (c1, t1)) = (w[0], w[1]);
        if (t0..=t1).contains(&mc) {
            return Some(c0 + (c1 - c0) * (mc - t0) as u32 / (t1 - t0) as u32);
        }
    }
    None
}

pub fn read_all() -> [Option<i32>; CHANNELS] {
    let mut out = [None; CHANNELS];
    for ch in 0..CHANNELS {
        out[ch] = code_to_mc(rd(TSADC + data(ch)));
    }
    out
}

/// The hottest sensor, when every sensor reads plausibly.
fn plausible(r: &[Option<i32>; CHANNELS]) -> Option<i32> {
    let mut lo = i32::MAX;
    let mut hi = i32::MIN;
    for v in r.iter() {
        match v {
            Some(m) if *m >= SANE_LO_MC && *m <= SANE_HI_MC => {
                lo = lo.min(*m);
                hi = hi.max(*m);
            }
            _ => return None,
        }
    }
    if hi - lo > SPREAD_MC {
        None
    } else {
        Some(hi)
    }
}

fn remember(r: &[Option<i32>; CHANNELS]) {
    let mut a = [i32::MIN; CHANNELS];
    for ch in 0..CHANNELS {
        a[ch] = r[ch].unwrap_or(i32::MIN);
    }
    wv(core::ptr::addr_of_mut!(LAST), a);
}

/// Fan level for `mc`: up as soon as a trip is reached, down only 2 C under it.
pub fn level_for(mc: i32, cur: usize) -> usize {
    let mut up = 0;
    for (i, t) in TRIPS_MC.iter().enumerate() {
        if mc >= *t {
            up = i + 1;
        }
    }
    if up >= cur {
        return up;
    }
    let mut l = cur;
    while l > 0 && mc < TRIPS_MC[l - 1] - HYST_MC {
        l -= 1;
    }
    l
}

pub fn percent(level: usize) -> u8 {
    ((LEVELS[level.min(LEVELS.len() - 1)] * 100 + 127) / 255) as u8
}

fn apply(max: i32, force: bool) {
    let cur = rv(core::ptr::addr_of!(LEVEL));
    let l = level_for(max, cur);
    let p = percent(l);
    // the level follows the temperature on every board; the fan itself is
    // asked only when what it runs at differs (fan::set applies the board's
    // lowest running level, so the comparison is with what it would set)
    if force || l != cur || (fan::wired() && fan::level() != fan::would_set(p)) {
        fan::set(p);
        wv(core::ptr::addr_of_mut!(LEVEL), l);
    }
}

fn arm() {
    for ch in 0..CHANNELS {
        switch(TO_RESET, ch, true);
    }
    wv(core::ptr::addr_of_mut!(ARMED), true);
}

/// Start the sensors and the automatic fan (once, at boot).
pub fn start() {
    // its clock: the crystal (bit 8) by 12, 2 MHz
    wr(CLKSEL41, 0x1FF << 16 | 1 << 8 | 11);
    // set up while it stands still
    switch(RUN, 0, false);
    for at in EVERY {
        wr(TSADC + at, TICKS);
    }
    for at in HOT_TIMES {
        wr(TSADC + at, IN_A_ROW);
    }
    switch(RUN, 8, false);
    let shut = mc_to_code(TSHUT_MC).unwrap_or(DATA_MASK);
    for ch in 0..CHANNELS {
        // too hot leads nowhere yet: not to the pin, not to a reset
        switch(TO_PIN, ch, false);
        switch(TO_RESET, ch, false);
        wr(TSADC + too_hot(ch), shut);
        switch(READS, ch, true);
    }
    switch(RUN, 0, true);
    crate::time::delay_ms(40);
    let r = read_all();
    remember(&r);
    match plausible(&r) {
        Some(max) => {
            arm();
            wv(core::ptr::addr_of_mut!(STATE), 1);
            apply(max, true);
        }
        None => {
            wv(core::ptr::addr_of_mut!(STATE), 2);
            fan::set(100);
        }
    }
}

pub enum Tick {
    Quiet,
    Overheat(i32),
}

/// Once a second from the main loop.
pub fn tick() -> Tick {
    let state = rv(core::ptr::addr_of!(STATE));
    if state == 0 {
        return Tick::Quiet;
    }
    let r = read_all();
    remember(&r);
    let manual = rv(core::ptr::addr_of!(MANUAL)) >= 0;
    if state == 2 {
        // a later plausible round arms the chip reset and hands the fan back
        if let Some(max) = plausible(&r) {
            arm();
            wv(core::ptr::addr_of_mut!(STATE), 1);
            if !manual {
                apply(max, true);
            }
        }
        return Tick::Quiet;
    }
    let mut max = i32::MIN;
    for v in r.iter().flatten() {
        max = max.max(*v);
    }
    if max == i32::MIN {
        if !manual {
            fan::set(100);
        }
        return Tick::Quiet;
    }
    let hot = if max >= CRIT_MC { rv(core::ptr::addr_of!(HOT)).saturating_add(1) } else { 0 };
    wv(core::ptr::addr_of_mut!(HOT), hot);
    if hot >= CRIT_SECONDS {
        return Tick::Overheat(max);
    }
    if !manual {
        apply(max, false);
    }
    Tick::Quiet
}

/// `fan <0-100>` (Some) holds the fan there; `fan auto` (None) hands it back.
pub fn manual(p: Option<u8>) {
    match p {
        Some(v) => wv(core::ptr::addr_of_mut!(MANUAL), v as i16),
        None => {
            wv(core::ptr::addr_of_mut!(MANUAL), -1);
            match rv(core::ptr::addr_of!(STATE)) {
                1 => {
                    let mut max = i32::MIN;
                    for v in rv(core::ptr::addr_of!(LAST)).iter() {
                        max = max.max(*v);
                    }
                    if max != i32::MIN {
                        apply(max, true);
                    }
                }
                2 => fan::set(100),
                _ => {}
            }
        }
    }
}

/// The hottest of the last readings (i32::MIN before the first).
pub fn hottest_mc() -> i32 {
    let mut m = i32::MIN;
    for i in 0..CHANNELS {
        // one element of a static mut array: an unsafe read (E0133 without it)
        m = m.max(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(LAST[i])) });
    }
    m
}

pub fn put_mc(mc: i32) {
    if mc < 0 {
        puts("-");
    }
    let a = mc.unsigned_abs();
    put_dec(a / 1000);
    puts(".");
    put_dec((a % 1000) / 100);
    puts(" C");
}

fn put_fan() {
    if !fan::wired() {
        puts("fan: none wired to HOM3OS on this board (the over-temperature limits below still hold)");
        return;
    }
    puts("fan ");
    put_dec(fan::level() as u32);
    puts("%");
    if rv(core::ptr::addr_of!(MANUAL)) >= 0 {
        puts(" (set by hand; `fan auto` hands it back)");
    } else if rv(core::ptr::addr_of!(STATE)) == 2 {
        puts(" (held full: readings not plausible)");
    } else {
        puts(" (automatic, starts at 50 C)");
    }
}

/// The boot line and the `temp` command.
pub fn report() {
    let last = rv(core::ptr::addr_of!(LAST));
    let state = rv(core::ptr::addr_of!(STATE));
    if state == 0 {
        puts("thermal: not started\n");
        return;
    }
    puts("thermal: ");
    for ch in 0..CHANNELS {
        if ch > 0 {
            puts(", ");
        }
        puts(NAMES[ch]);
        puts(" ");
        if last[ch] == i32::MIN {
            puts("--");
        } else {
            put_mc(last[ch]);
        }
    }
    puts("\n    ");
    put_fan();
    puts("\n    over-temperature: save and power off after ");
    put_dec(CRIT_SECONDS as u32);
    puts(" s at ");
    put_mc(CRIT_MC);
    puts("; chip reset at ");
    put_mc(TSHUT_MC);
    puts(if rv(core::ptr::addr_of!(ARMED)) { " armed\n" } else { " NOT armed (readings not plausible)\n" });
}
