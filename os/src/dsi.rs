//! The wires to a panel: a MIPI DSI link. The chip has two, each made of a
//! host, which takes the picture from the display controller and packs it, and
//! a physical layer, which makes the link's own clock and drives the wires.
//!
//! In command mode the wires rest at low power: single commands go to the
//! panel, and its answers come back. In video mode the picture runs over them,
//! each line as one burst, sent a ninth faster than its pixels come, so that
//! the wires rest for a moment after every line.
//!
//! The pixel clock sets the link's rate, and the rate sets everything else:
//! the oscillator, how long each lane waits on its way out of low power and
//! back, and the picture's line in units of the link's own clock. All of that
//! is worked out here for whatever panel the card describes (panel.rs).
//!
//! Where the facts come from: Linux's drivers for the host and for the
//! physical layer, for the places and bits of their registers; the MIPI
//! specifications' names for the waits; and the registers of a running board
//! (October 2026). The code is HOM3's own.

use crate::calc::{drc, Mode};
use crate::mmio::{poll_us, rd, rmw, show, wr};
use crate::panel;
use crate::rk3588::{self as soc, Mipi};
use crate::{put_dec, put_hex32, put_u64, puts, time};

pub use crate::panel::{lanes, name, pclk_khz, settings};

const MHZ: u64 = 1_000_000;

/// The host's registers, named for what is written there.
mod host {
    pub const POWER: usize = 0x00C;
    /// 1 = running: bit 0 the pixels' side, 1 the wires' side, 2 all the rest
    pub const RUN: usize = 0x010;
    /// the mode asked for, and the one it is in: 2 commands, 3 video
    pub const WANT: usize = 0x018;
    pub const MODE: usize = 0x01C;
    /// bit 16 a command is on its way, 17 more are waiting, 18 an answer came
    pub const STATE: usize = 0x020;
    /// 1 = it goes by the ratios and times below and measures none itself
    pub const TOLD: usize = 0x024;
    /// [5:4] lanes less one, [9:8] 1 = sixteen bits at a time
    pub const WIRES: usize = 0x100;
    /// bit 0 the clock lane rests too, [12:8] the low-power clock's divider
    pub const CLOCK: usize = 0x104;
    /// how long the way out of low power takes, and the way back
    pub const RISE: usize = 0x10C;
    pub const FALL: usize = 0x114;
    /// link clocks for every four pixels, and for every system clock
    pub const PER_PIXELS: usize = 0x134;
    pub const PER_SYSTEM: usize = 0x13C;
    /// bit 0 each burst ends with a packet that says so, 1 the panel may answer
    pub const RULES: usize = 0x200;
    pub const CHANNEL: usize = 0x204;
    /// [1:0] 2 = bursts, bit 20 commands go at low power
    pub const VIDEO: usize = 0x20C;
    /// a packet's head: [5:0] its kind, [23:8] two bytes or a length, 24 low
    /// power; a long packet's bytes go in before it; and what came back
    pub const HEAD: usize = 0x2C0;
    pub const LOAD: usize = 0x2C4;
    pub const BACK: usize = 0x2C8;
    /// [7:4] 5 = eight bits a colour, [3:0] 0 = red, green, blue
    pub const PIXEL: usize = 0x300;
    /// a line: sync, back porch, pixels, all of it; in link clocks
    pub const LINE: [usize; 4] = [0x304, 0x30C, 0x314, 0x31C];
    /// a frame: sync, back porch, pixels, front porch; in lines
    pub const FRAME: [usize; 4] = [0x324, 0x32C, 0x334, 0x33C];
    pub const PACKET: usize = 0x344;
    /// what went wrong, by part
    pub const FAULTS: [(usize, &str); 8] = [
        (0x014, "dsi faults: main"), (0x400, "dsi faults: wires"), (0x410, "dsi faults: timeouts"), (0x420, "dsi faults: reported by the panel"),
        (0x430, "dsi faults: pixels"), (0x440, "dsi faults: buffers"), (0x450, "dsi faults: the wires' interface"), (0x460, "dsi faults: commands"),
    ];
}
const COMMANDS: u32 = 2;
const VIDEO: u32 = 3;
const LOW_POWER: u32 = 1 << 24;

/// The physical layer's registers. Its lanes are alike: a block of 0x100 for
/// the clock and one for each data lane.
mod wires {
    pub const REFERENCE: [(usize, u32); 3] = [(0x000, 0x0010), (0x004, 0x0110), (0x008, 0x3223)];
    pub const LEVEL: usize = 0x010; // [6:5] 0 = the levels of this kind of link
    /// the oscillator: bit 12 on, [10:8] how often its rate is halved, [5:0] 1
    pub const ON: usize = 0x100;
    pub const PART: usize = 0x104;
    pub const WHOLE: usize = 0x108;
    /// its start: by its own counters, and how long they run
    pub const START: [(usize, u32); 3] = [(0x114, 0x0500), (0x11C, 0xF000), (0x120, 0xF000)];
    pub const LOCKED: usize = 0x140;
    pub const CLOCK: usize = 0x300;
    pub const DATA: [usize; 4] = [0x400, 0x500, 0x600, 0x700];
    // in each lane's block
    pub const LANE: usize = 0x00; // bit 0 on, 1 ready
    pub const READY: usize = 0x04;
    pub const DRIVE: usize = 0x08;
    pub const WAITS: [usize; 5] = [0x30, 0x34, 0x38, 0x3C, 0x40];
}

/// The rate of one lane, in bits a second: the picture's bits shared out over
/// the lanes, and a ninth more.
fn rate(m: &Mode) -> u64 {
    m.clock_khz as u64 * 1000 * panel::BITS / panel::lanes() as u64 * 10 / 9
}

/// The oscillator runs between 3.072 and 6.144 GHz, at 48 MHz times a number
/// with sixteen bits of fraction; the link takes its rate halved some times.
#[derive(Clone, Copy)]
struct Oscillator {
    halved: u32,
    whole: u32,
    /// the fraction, from half a step below to half a step above
    part: i32,
}

impl Oscillator {
    fn at(rate: u64) -> Option<Oscillator> {
        let halved = (0..=6u32).find(|h| rate << h >= 3072 * MHZ && rate << h < 6144 * MHZ)?;
        let steps = drc((rate << halved) << 16, 48 * MHZ);
        let whole = (steps + 0x8000) >> 16;
        Some(Oscillator { halved, whole: whole as u32, part: (steps as i64 - (whole << 16) as i64) as i32 })
    }
}

/// One of the waits a lane counts on its way out of low power or back: how
/// long it is to be, in nanoseconds (what the D-PHY standard asks, with a
/// margin), in how many bits its counter steps, and what the hardware makes of
/// a count by itself: so many steps are added to it (taken off, when negative).
struct Wait(u64, u64, i64);

const LOW: Wait = Wait(60, 2, -1);
const CLOCK_READY: Wait = Wait(82, 2, -2);
const CLOCK_ZERO: Wait = Wait(290, 16, -3);
const CLOCK_AFTER: Wait = Wait(80, 16, -2);
const CLOCK_END: Wait = Wait(69, 2, 25);
const DATA_READY: Wait = Wait(78, 2, 1);
const DATA_ZERO: Wait = Wait(146, 16, -4);
const DATA_END: Wait = Wait(69, 2, 18);
const REST: Wait = Wait(116, 16, -2);

impl Wait {
    /// The count for a lane of `mbps` million bits a second.
    fn at(&self, mbps: u64) -> u32 {
        ((self.0 * mbps).div_ceil(1000 * self.1) as i64 + self.2).max(0) as u32
    }
}

/// a / b with sixteen bits of fraction, in a field of `bits`.
fn part(a: u64, b: u64, bits: u32) -> u32 {
    (drc(a << 16, b) & ((1 << bits) - 1)) as u32
}

/// What the host is told before the wires run, for `mbps` a lane and a system
/// clock of `system` hertz: register and value.
fn before(m: &Mode, mbps: u64, system: u64) -> [(usize, u32); 7] {
    let clock = mbps * MHZ / 16;
    // out of low power: 195 ns and ten bits. Back: 100 ns, and 60 with
    // sixteen bits or thirty-two bits alone, the longer of the two
    let bits = |n: u64| n * MHZ / mbps; // in picoseconds
    let rise = 195_000 + bits(10);
    let fall = 100_000 + bits(32).max(60_000 + bits(16));
    [
        (host::TOLD, 1),
        (host::WIRES, 1 << 8 | (panel::lanes() - 1) << 4),
        // commands at no more than 20 MHz, half of the divided system clock
        (host::CLOCK, 1 | ((system / MHZ).div_ceil(40) as u32 & 0x1F) << 8),
        (host::PER_PIXELS, part(clock * 4, m.clock_khz as u64 * 1000, 22)),
        (host::PER_SYSTEM, part(clock, system, 17)),
        (host::RISE, part(rise * clock, 1_000_000 * MHZ, 29)),
        (host::FALL, part(fall * clock, 1_000_000 * MHZ, 29)),
    ]
}

/// The picture as the host counts it: lines in link clocks, frames in lines.
fn picture(m: &Mode, mbps: u64) -> [(usize, u32); 10] {
    let clock = mbps * MHZ / 16;
    let across = [m.hsync_end - m.hsync_start, m.htotal - m.hsync_end, m.hdisplay, m.htotal];
    let down = [m.vsync_end - m.vsync_start, m.vtotal - m.vsync_end, m.vdisplay, m.vsync_start - m.vdisplay];
    let mut out = [(host::PACKET, m.hdisplay); 10];
    out[1] = (host::PIXEL, 5 << 4);
    for k in 0..4 {
        out[2 + k] = (host::LINE[k], part(across[k] as u64 * clock, m.clock_khz as u64 * 1000, 30));
        out[6 + k] = (host::FRAME[k], down[k]);
    }
    out
}

fn tell(base: usize, all: &[(usize, u32)]) {
    for &(at, v) in all {
        wr(base + at, v);
    }
}

/// One lane set up: how strongly it drives its wires, then its waits.
fn lane(base: usize, resistor: u32, waits: [u32; 5]) {
    wr(base + wires::DRIVE, 7 << 12 | 1 << 8 | resistor << 4 | resistor);
    for (at, v) in wires::WAITS.iter().zip(waits) {
        wr(base + at, v);
    }
}

/// The physical layer set up for a rate, its oscillator started, its lanes on.
fn run_wires(phy: usize, o: &Oscillator, mbps: u64) -> Result<(), &'static str> {
    tell(phy, &wires::REFERENCE);
    rmw(phy + wires::LEVEL, 3 << 5, 0);
    rmw(phy + wires::ON, 7 << 8 | 0x3F, o.halved << 8 | 1);
    wr(phy + wires::PART, o.part as u32 & 0xFFFF);
    rmw(phy + wires::WHOLE, 0x3FF, o.whole);
    tell(phy, &wires::START);

    let n = |w: &Wait| w.at(mbps);
    // below 1500 million bits a second the lanes' clock is the slower of two;
    // the last wait of each is its low-power clock's
    let low = 1 << 12 | n(&LOW) << 4;
    let clock = [low, n(&CLOCK_ZERO) << 8 | n(&CLOCK_READY), n(&REST) << 8 | n(&CLOCK_END), n(&CLOCK_AFTER), 500];
    let data = [low, n(&DATA_ZERO) << 8 | n(&DATA_READY), n(&REST) << 8 | n(&DATA_END), 3 << 4, 500];
    wr(phy + wires::CLOCK + wires::LANE, 0xF000);
    lane(phy + wires::CLOCK, 11, clock);
    for at in wires::DATA {
        lane(phy + at, 0, data);
    }

    rmw(phy + wires::ON, 0, 1 << 12);
    let locked = poll_us(20_000, || rd(phy + wires::LOCKED) & 1 != 0);
    for at in core::iter::once(wires::CLOCK).chain(wires::DATA.into_iter().take(panel::lanes() as usize)) {
        wr(phy + at + wires::READY, 0x2000);
        rmw(phy + at + wires::LANE, 0, 1);
    }
    if locked { Ok(()) } else { Err("the link's oscillator did not settle") }
}

/// The link up and resting in command mode, set for this picture. `system`:
/// the host's own clock in hertz.
pub fn up(l: &Mipi, m: &Mode, system: u64) -> Result<(), &'static str> {
    let rate = rate(m);
    let mbps = rate / MHZ;
    let o = match Oscillator::at(rate) {
        Some(o) if (80..1500).contains(&mbps) => o,
        _ => {
            puts("    dsi: ");
            put_u64(mbps);
            puts(" Mbit/s a lane\n");
            return Err("this link runs at 80 to 1499 Mbit/s a lane: the panel's pixel clock or its lanes ask for another rate");
        }
    };
    puts("    dsi: ");
    put_u64(rate / 1000);
    puts(" kbit/s a lane, ");
    put_dec(panel::lanes());
    puts(" lanes; its oscillator at 48 MHz x (");
    put_dec(o.whole);
    puts(if o.part < 0 { " - " } else { " + " });
    put_dec(o.part.unsigned_abs());
    puts("/65536), halved ");
    put_dec(o.halved);
    puts(" times\n    touching DSI");
    put_dec(l.n);
    puts(" @");
    put_hex32(l.dsi as u32);
    puts(", its wires' part @");
    put_hex32(l.phy as u32);
    puts("\n");

    let h = l.dsi;
    wr(h + host::RUN, 0);
    time::delay_us(100);
    wr(h + host::RUN, 7);
    wr(h + host::POWER, 0);
    tell(h, &before(m, mbps, system));

    // the wires' registers come out of their reset; their analog half stays in
    // its own until the lanes are on
    soc::rst_assert(l.rst_phy_p);
    time::delay_us(1);
    soc::rst_deassert(l.rst_phy_p);
    soc::rst_assert(l.rst_phy_m);
    let wires_run = run_wires(l.phy, &o, mbps);
    soc::rst_deassert(l.rst_phy_m);
    time::delay_us(110);

    tell(h, &[(host::RULES, 3), (host::CHANNEL, 0)]);
    rmw(h + host::CLOCK, 1, 0); // from here on the clock lane never rests
    wr(h + host::POWER, 1);
    let commands = mode(h, COMMANDS);
    tell(h, &picture(m, mbps));
    wires_run?;
    if commands { Ok(()) } else { Err("the host did not come up in command mode") }
}

/// The host asked for a mode; true once it is in it (10 ms at most).
fn mode(h: usize, want: u32) -> bool {
    wr(h + host::WANT, want);
    poll_us(10_000, || rd(h + host::MODE) & 7 == want)
}

/// Until no command is on its way or waiting, 20 ms at most.
fn quiet(h: usize) -> bool {
    poll_us(20_000, || rd(h + host::STATE) & 3 << 16 == 0)
}

/// One command to the panel at low power: its packet's kind and its bytes. One or two
/// bytes travel in the packet's head, more of them behind it.
pub fn send(l: &Mipi, kind: u8, bytes: &[u8]) -> Result<(), &'static str> {
    let h = l.dsi;
    rmw(h + host::VIDEO, 0, 1 << 20);
    if !quiet(h) {
        return Err("the command before it is still on its way");
    }
    let head = if kind & 0xF == 9 {
        for four in bytes.chunks(4) {
            wr(h + host::LOAD, four.iter().rev().fold(0, |w, &b| w << 8 | b as u32));
        }
        bytes.len() as u32
    } else {
        bytes.iter().take(2).rev().fold(0, |w, &b| w << 8 | b as u32)
    };
    wr(h + host::HEAD, LOW_POWER | head << 8 | kind as u32);
    if quiet(h) { Ok(()) } else { Err("it did not go out") }
}

/// One byte asked of the panel, by its command.
pub fn ask(l: &Mipi, command: u8) -> Result<u8, &'static str> {
    let h = l.dsi;
    rmw(h + host::VIDEO, 0, 1 << 20);
    if !quiet(h) {
        return Err("a command is still on its way");
    }
    wr(h + host::HEAD, LOW_POWER | (command as u32) << 8 | 0x06);
    if !poll_us(50_000, || rd(h + host::STATE) & 1 << 18 != 0) {
        return Err("no answer");
    }
    answer(rd(h + host::BACK))
}

/// The byte in a packet that came back: those with one or two bytes are of
/// four kinds; another says what the panel found wrong with what it got.
pub fn answer(head: u32) -> Result<u8, &'static str> {
    match head & 0x3F {
        0x11 | 0x12 | 0x21 | 0x22 => Ok((head >> 8) as u8),
        0x02 => Err("it reports an error instead"),
        _ => Err("it sent something else"),
    }
}

/// The picture stopped, the wires at rest, the link still up.
pub fn rest(l: &Mipi) -> bool {
    mode(l.dsi, COMMANDS)
}

/// The picture onto the wires. The mode the host is in afterwards, and
/// whether that is video.
pub fn video(l: &Mipi) -> (u32, bool) {
    wr(l.dsi + host::VIDEO, 2);
    let runs = mode(l.dsi, VIDEO);
    (rd(l.dsi + host::MODE), runs)
}

/// The host's state and faults, for the log; `all`: the wires' part too.
pub fn dump(l: &Mipi, all: bool) {
    show("dsi mode", l.dsi + host::MODE);
    show("dsi state", l.dsi + host::STATE);
    for (at, what) in host::FAULTS {
        show(what, l.dsi + at);
    }
    if all {
        show("dsi oscillator", l.phy + wires::ON);
        show("dsi oscillator settled", l.phy + wires::LOCKED);
        for at in core::iter::once(wires::CLOCK).chain(wires::DATA) {
            show("dsi lane", l.phy + at + wires::LANE);
        }
    }
}
