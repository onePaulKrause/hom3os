//! The RK3588's two HDMI outputs: the transmitter of each (Synopsys, at
//! 0xfde80000 and 0xfdea0000) and what the chip has around it.
//!
//! What it is told is what a monitor needs to hear (HDMI 1.4b, CTA-861-G,
//! VESA E-EDID): one whose EDID names it an HDMI monitor gets the picture's
//! format in an AVI InfoFrame and a general control packet that takes a mute
//! back; any other gets the older DVI signalling, which carries a picture and
//! nothing else and which every monitor takes. The packet matters after a
//! restart from HOM3 Linux: its kernel mutes the monitor when it switches the
//! output off, and a monitor stays mute until it is told otherwise or loses
//! the cable's 5 V. A start cannot know what ran before it, so it always says
//! it. `hom3os.hdmi=dvi` and the start menu's recovery entries keep DVI.
//!
//! Both outputs are looked at; the first with a monitor on it gets the
//! picture (output 0 from video port 0, output 1 from video port 1).
//!
//! Where the facts come from: Linux's driver for the transmitter, for the
//! places and bits of its registers; the standards above; and the registers
//! of a running board (October 2026). The code is HOM3's own.

use crate::calc::Mode;
use crate::mmio::{hiword, poll_us, rd, rmw, show, wr};
use crate::rk3588 as soc;
use crate::time;
use core::sync::atomic::{AtomicBool, Ordering};

// ---- the transmitter's registers used here ------------------------------------------
const VIDEO_OFF: usize = 0x44; // bit 6: the video path switched off
const REFERENCE_HZ: usize = 0x80;
const CLOCK_WATCH: usize = 0xB0; // three clocks, two bits each: on, off
const CLOCK_MEASURED: usize = 0xB4; // the same three, measured
const DDC_SPEED: usize = 0xE4;
const DDC_RESET: usize = 0xEC;
const DDC_COMMAND: usize = 0xF4; // byte [19:12], device [11:5], write b1, read b2, fast b0
const DDC_DATA: usize = 0x10C;
const HDCP2: usize = 0x8E0; // bit 0: passed by
const LINK: usize = 0x968; // bit 4: DVI instead of HDMI
const PACKET_OPTIONS: usize = 0xA9C; // bit 12: the AVI frame once a field only
const PACKETS_ON: usize = 0xAA8; // bit 3 general control, bit 13 AVI
const CONTROL_PACKET: usize = 0xAAC; // 1 mute, 2 clear the mute
const AVI: usize = 0xBE0; // five words
const IRQ_A_ON: usize = 0x3014;
const IRQ_B_SEEN: usize = 0x3020; // bit 0 the DDC's byte is done, bit 2 nobody answered
const IRQ_B_ON: usize = 0x3024;
const IRQ_B_CLEAR: usize = 0x3028;

const DDC_READ: u32 = 1 << 2;
const DONE: u32 = 1 << 0;
const NOBODY: u32 = 1 << 2;

// ---- around it: the chip's general register files -------------------------------------
const SYS: usize = 0xFD58_C000;
const PLUG_IRQ: usize = SYS + 0x308; // each output: clear, then mask
const PLUG_PINS: usize = SYS + 0x31C; // bits 12 and 13: the hot-plug pins reach the outputs
const PLUGGED: usize = SYS + 0x384;
const VO1: usize = 0xFD5A_8000;
const VO1_GRANT: usize = VO1 + 0x24;

const GPIO1: usize = 0xFEC2_0000;
const GPIO4: usize = 0xFEC5_0000;

/// One output: its transmitter, its physical layer, its bits in the general
/// register files, its pins and resets.
pub struct Port {
    pub id: u8,
    pub phy: &'static crate::hdptx::Phy,
    /// the video port it is given
    pub vp: u8,
    /// its two resets
    pub rst_ref: u32,
    pub rst_hdp: u32,
    /// high = TMDS: the level shifter's switch on the board (GPIO base, pin, bank)
    pub enable: (usize, u32, u32),
    base: usize,
    /// "a monitor is there", in PLUGGED
    there: u32,
    /// its interrupt's clear bit in PLUG_IRQ; the mask is the bit above
    irq: u32,
    /// its word in VO1: [7:0] colours, 9 and 10 the DDC pins as inputs, 11, 13
    word: usize,
    grant: u32,
    /// hot-plug, DDC clock, DDC data: bank, pin, function, drive level
    pins: [(u32, u32, u32, Option<u32>); 3],
}

static PORTS: [Port; 2] = [
    Port {
        id: 0,
        phy: &crate::hdptx::PHY0,
        vp: 0,
        rst_ref: soc::RST_HDMITX0_REF,
        rst_hdp: soc::RST_HDMIHDP0,
        enable: (GPIO4, 9, 4),
        base: 0xFDE8_0000,
        there: 1 << 16,
        irq: 1 << 12,
        word: VO1 + 0x0C,
        grant: 1 << 10,
        pins: [(1, 5, 5, None), (4, 15, 5, Some(5)), (4, 16, 5, Some(1))],
    },
    Port {
        id: 1,
        phy: &crate::hdptx::PHY1,
        vp: 1,
        rst_ref: 0x3D7,
        rst_hdp: 0x49D,
        enable: (GPIO4, 10, 4),
        base: 0xFDEA_0000,
        there: 1 << 24,
        irq: 1 << 14,
        word: VO1 + 0x18,
        grant: 1 << 12,
        pins: [(1, 6, 5, None), (3, 22, 5, Some(5)), (3, 21, 5, Some(1))],
    },
];

/// The outputs this board brings to a connector. Everything that goes over
/// the outputs goes over these, so the pins of one a board uses for something
/// else are never touched.
pub fn ports() -> &'static [Port] {
    &PORTS[..crate::board::HDMI_PORTS.min(PORTS.len())]
}

pub fn hpd_mask() -> u32 {
    ports().iter().fold(0, |m, p| m | p.there)
}

pub fn hpd_raw() -> u32 {
    rd(PLUGGED)
}

pub fn hpd_wait(p: &Port, ms: u64) -> bool {
    poll_us(ms * 1000, || hpd_raw() & p.there != 0)
}

// ---- waking an output -------------------------------------------------------------------
/// Every clock of the HDMI, eDP and DP blocks and of the two physical layers
/// on, and those of video ports 0 and 1. Whole gate registers: an unused
/// block's clock running does no harm.
pub fn clocks() {
    for g in 59..=63 {
        hiword(soc::clkgate(g), 0xFFFF, 0);
    }
    for g in [72, 73] {
        hiword(soc::clkgate(g), 0xFFFF, 0);
    }
    soc::ungate(soc::clkgate(52), 0b11 << 10 | 0b11 << 13);
    hiword(soc::pmu_clkgate(4), 1 << 7, 0); // the crystal to the physical layers
}

/// The transmitters' reference clock: the PLL and the divider the loader left.
pub fn ref_hz(gpll: u64, cpll: u64) -> u64 {
    let v = rd(soc::clksel(128));
    let by = (v & 0x1F) as u64 + 1;
    match v >> 5 & 0x3 {
        0 => gpll / by,
        1 => cpll / by,
        _ => 428_571_429, // another source: what the transmitter assumes by itself
    }
}

/// Out of reset, its pins on their functions, the board's switch to TMDS.
pub fn resets_pins(p: &Port) {
    let both = [p.rst_ref, p.rst_hdp];
    if crate::board::LOADER_LIT {
        // this board's loader may have left it showing a picture: back to
        // where a cold start finds it
        both.iter().for_each(|&r| soc::rst_assert(r));
        time::delay_us(20);
        crate::puts("    HDMI controller reset to its power-on state (this board's boot loader may have been showing a picture)\n");
    } else if both.iter().any(|&r| soc::rst_is_asserted(r)) {
        crate::puts("    HDMI controller resets found asserted (power-on state): releasing\n");
    }
    both.iter().for_each(|&r| soc::rst_deassert(r));
    for &(bank, pin, function, drive) in p.pins.iter() {
        soc::iomux(bank, pin, function);
        soc::pull(bank, pin, soc::Pull::None);
        if let Some(level) = drive {
            soc::drive(bank, pin, level);
        }
    }
    let (gpio, pin, bank) = p.enable;
    soc::iomux(bank, pin, 0);
    soc::gpio_set(gpio, pin, true);
    soc::gpio_output(gpio, pin);
}

/// The hot-plug pin looked at as a plain input: 1 = a monitor pulls it up.
/// Its function is given back.
pub fn hpd_pin_level(p: &Port) -> u32 {
    let (bank, pin, function, _) = p.pins[0];
    soc::iomux(bank, pin, 0);
    soc::pull(bank, pin, soc::Pull::None);
    soc::gpio_input(GPIO1, pin);
    time::delay_ms(2);
    let v = soc::gpio_level(GPIO1, pin);
    soc::iomux(bank, pin, function);
    soc::pull(bank, pin, soc::Pull::None);
    v
}

/// Bits of a general register file's word: which (`mask`), and to what.
fn put(a: usize, mask: u32, to: u32) {
    wr(a, mask << 16 | to & mask);
}

/// The chip's side: the DDC pins and the hot-plug pins reach the outputs, the
/// physical layer is this output's, hot-plug asks for no interrupt yet.
pub fn io_init(p: &Port) {
    put(p.word, 1 << 9 | 1 << 10 | 1 << 11 | 1 << 13, !0);
    put(PLUG_PINS, 0b11 << 12, !0);
    put(VO1_GRANT, p.grant, !0);
    put(PLUG_IRQ, p.irq << 1, !0);
}

/// The transmitter's side: quiet, told its reference clock, its DDC reset and
/// at the standard 100 kHz. Hot-plug may be noticed from here on.
pub fn init_hw(p: &Port, reference: u64) {
    wr(p.base + IRQ_A_ON, 0);
    wr(p.base + IRQ_B_ON, 0);
    wr(p.base + REFERENCE_HZ, reference as u32);
    wr(p.base + DDC_RESET, 1);
    wr(p.base + DDC_SPEED, 0x085C << 16 | 0x085C); // low and high time, in reference clocks
    rmw(p.base + DDC_COMMAND, 1, 0);
    wr(p.base + IRQ_B_CLEAR, DONE | NOBODY);
    put(PLUG_IRQ, p.irq | p.irq << 1, p.irq);
}

// ---- the monitor's EDID --------------------------------------------------------------------
/// The EEPROM behind every monitor's DDC.
const EEPROM: u32 = 0x50;

/// One byte of it, by the transmitter's own I2C.
fn ddc_byte(p: &Port, at: u8) -> Result<u8, &'static str> {
    wr(p.base + IRQ_B_CLEAR, DONE | NOBODY);
    rmw(p.base + DDC_COMMAND, 0xF_FFFE, (at as u32) << 12 | EEPROM << 5 | DDC_READ);
    let answered = poll_us(100_000, || rd(p.base + IRQ_B_SEEN) & (DONE | NOBODY) != 0);
    let seen = rd(p.base + IRQ_B_SEEN) & (DONE | NOBODY);
    wr(p.base + IRQ_B_CLEAR, seen);
    if !answered || seen & NOBODY != 0 {
        wr(p.base + DDC_RESET, 1);
        return Err(if answered { "DDC NACK (no EDID EEPROM)" } else { "DDC read timed out" });
    }
    let v = rd(p.base + DDC_DATA) as u8;
    rmw(p.base + DDC_COMMAND, 0x1E, 0);
    Ok(v)
}

/// 128 bytes of it from `first` on. The two flags it waits for are only seen
/// while they are switched on.
fn ddc_block(p: &Port, first: u8, out: &mut [u8; 128]) -> Result<(), &'static str> {
    rmw(p.base + IRQ_B_ON, DONE | NOBODY, DONE | NOBODY);
    let r = out.iter_mut().zip(first..=255).try_for_each(|(b, at)| ddc_byte(p, at).map(|v| *b = v));
    rmw(p.base + IRQ_B_ON, DONE | NOBODY, 0);
    r
}

fn sums_to_zero(b: &[u8]) -> bool {
    b.iter().fold(0u8, |s, &v| s.wrapping_add(v)) == 0
}

/// The base block, its mark and its checksum right.
pub fn read_edid(p: &Port, e: &mut [u8; 128]) -> Result<(), &'static str> {
    ddc_block(p, 0, e)?;
    if u64::from_be_bytes([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7]]) != 0x00FF_FFFF_FFFF_FF00 {
        Err("EDID header invalid")
    } else if !sums_to_zero(e) {
        Err("EDID checksum bad")
    } else {
        Ok(())
    }
}

/// The first extension block, when the base block says there is one.
pub fn read_edid_ext(p: &Port, base: &[u8; 128], x: &mut [u8; 128]) -> bool {
    base[126] > 0 && ddc_block(p, 128, x).is_ok()
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub mode: Mode,
    pub nhsync: bool,
    pub nvsync: bool,
    pub interlaced: bool,
}

/// The format the monitor likes best: the base block's first 18-byte
/// descriptor (E-EDID 1.4, 3.10.2). None when it is not a timing.
pub fn edid_preferred(e: &[u8; 128]) -> Option<Timing> {
    let d = &e[54..72];
    let clock = u16::from_le_bytes([d[0], d[1]]) as u32;
    if clock == 0 {
        return None;
    }
    // a value's low bits in one byte, its high bits in a shared one
    let join = |low: u32, bits: u32, shared: u8, at: u32, wide: u32| low | (shared as u32 >> at & ((1 << wide) - 1)) << bits;
    let (width, h_blank) = (join(d[2] as u32, 8, d[4], 4, 4), join(d[3] as u32, 8, d[4], 0, 4));
    let (height, v_blank) = (join(d[5] as u32, 8, d[7], 4, 4), join(d[6] as u32, 8, d[7], 0, 4));
    let (h_front, h_sync) = (join(d[8] as u32, 8, d[11], 6, 2), join(d[9] as u32, 8, d[11], 4, 2));
    let (v_front, v_sync) = (join(d[10] as u32 >> 4, 4, d[11], 2, 2), join(d[10] as u32 & 0xF, 4, d[11], 0, 2));
    // the last byte: separate digital syncs, and which are positive
    let separate = d[17] & 0x18 == 0x18;
    Some(Timing {
        mode: Mode {
            clock_khz: clock * 10,
            hdisplay: width,
            hsync_start: width + h_front,
            hsync_end: width + h_front + h_sync,
            htotal: width + h_blank,
            vdisplay: height,
            vsync_start: height + v_front,
            vsync_end: height + v_front + v_sync,
            vtotal: height + v_blank,
        },
        nhsync: separate && d[17] & 0x02 == 0,
        nvsync: separate && d[17] & 0x04 == 0,
        interlaced: d[17] & 0x80 != 0,
    })
}

/// 1920 x 1080 at 60 Hz (CTA-861's format 16): what every monitor and
/// television takes.
pub const FULL_HD: Timing = Timing {
    mode: Mode {
        clock_khz: 148_500,
        hdisplay: 1920,
        hsync_start: 1920 + 88,
        hsync_end: 1920 + 88 + 44,
        htotal: 2200,
        vdisplay: 1080,
        vsync_start: 1080 + 4,
        vsync_end: 1080 + 4 + 5,
        vtotal: 1125,
    },
    nhsync: false,
    nvsync: false,
    interlaced: false,
};

/// The format to show: the monitor's own when it is a whole picture, fits the
/// framebuffer and the physical layer has its clock; else 1080p60.
pub fn pick(e: Option<&[u8; 128]>, _gpll: u64, _cpll: u64, fb_bytes: usize) -> (Timing, &'static str) {
    let Some(t) = e.and_then(edid_preferred) else {
        return (FULL_HD, "no usable EDID: 1080p60");
    };
    if t.interlaced {
        (FULL_HD, "the preferred mode is interlaced: 1080p60")
    } else if t.mode.hdisplay as usize * t.mode.vdisplay as usize * 4 > fb_bytes {
        (FULL_HD, "the preferred mode is larger than the HDMI framebuffer: 1080p60")
    } else if crate::hdptx::lookup(t.mode.clock_khz * 10).is_none() {
        (FULL_HD, "no HDMI PHY rate for the preferred mode: 1080p60")
    } else {
        (t, "the monitor's preferred mode")
    }
}

// ---- pure (to "end pure"): no device is touched here, so a PC can run it
/// What a monitor's CTA-861 extension says of it.
#[derive(Clone, Copy, PartialEq)]
pub struct Sink {
    /// an HDMI monitor (it carries HDMI's own data block)
    pub hdmi: bool,
    /// it goes by the colour range it is told
    pub range_selectable: bool,
}

/// CTA-861-G 7.5: after a four-byte head a row of data blocks, each led by
/// one byte (kind in the top three bits, length in the other five), up to the
/// place byte 2 names. A block that is damaged, older than version 3 or not of
/// this kind says nothing.
pub fn cea_sink(x: &[u8; 128]) -> Sink {
    let mut s = Sink { hdmi: false, range_selectable: false };
    let sum = x.iter().fold(0u8, |s, &v| s.wrapping_add(v));
    let end = match x[2] {
        0 => 127, // no timings after them: they may fill the block
        n => n as usize,
    };
    if x[0] != 2 || x[1] < 3 || sum != 0 || !(4..=127).contains(&end) {
        return s;
    }
    let mut rest = &x[4..end];
    while let Some((&lead, after)) = rest.split_first() {
        let len = (lead & 0x1F) as usize;
        if len > after.len() {
            break;
        }
        let (block, next) = after.split_at(len);
        match (lead >> 5, block) {
            // a maker's block, HDMI's own number 00-0C-03
            (3, [0x03, 0x0C, 0x00, _, _, ..]) => s.hdmi = true,
            // extended, video capability: bit 6, the range is selectable
            (7, [0x00, flags, ..]) => s.range_selectable = flags & 0x40 != 0,
            _ => {}
        }
        rest = next;
    }
    s
}

/// A television format's number in CTA-861 and its shape (2 = 16:9), or
/// (0, 0): a computer's format has none.
pub fn cea_vic(m: &Mode) -> (u8, u8) {
    let vic = match (m.hdisplay, m.vdisplay, m.htotal, m.vtotal, m.clock_khz) {
        (1280, 720, 1650, 750, 74_250) => 4,
        (1280, 720, 1980, 750, 74_250) => 19,
        (1920, 1080, 2200, 1125, 148_500) => 16,
        (1920, 1080, 2640, 1125, 148_500) => 31,
        (1920, 1080, 2750, 1125, 74_250) => 32,
        (1920, 1080, 2640, 1125, 74_250) => 33,
        (1920, 1080, 2200, 1125, 74_250) => 34,
        _ => return (0, 0),
    };
    (vic, 2)
}

/// The AVI InfoFrame for HOM3OS's picture (CTA-861-G 6.4, version 2): RGB,
/// all of it to be seen, the format's number and shape. HOM3OS draws in full
/// range. A computer's format is full range anyway, and saying so does no harm; a
/// television's is limited unless the monitor goes by what it is told, and
/// only then may full be said.
pub fn avi_rgb(m: &Mode, range_selectable: bool) -> [u8; 17] {
    let (vic, shape) = cea_vic(m);
    let full = vic == 0 || range_selectable;
    let mut f = [0u8; 17];
    (f[0], f[1], f[2]) = (0x82, 2, 13); // AVI, version, length
    f[4] = 0x12; // RGB; the active format below is valid; underscan
    f[5] = shape << 4 | 8; // the picture's shape is the format's
    f[6] = if full { 2 << 2 } else { 0 };
    f[7] = vic;
    f[3] = f.iter().fold(0u8, |s, &v| s.wrapping_sub(v)); // makes the sum zero
    f
}

/// The frame as the transmitter takes it: its version and length in one word,
/// the checksum and the 13 bytes in the next four, low byte first.
pub fn avi_words(f: &[u8; 17]) -> [u32; 5] {
    let mut w = [(f[1] as u32) << 8 | (f[2] as u32) << 16, 0, 0, 0, 0];
    for (k, &b) in f[3..].iter().enumerate() {
        w[1 + k / 4] |= (b as u32) << (8 * (k % 4));
    }
    w
}
// ---- end pure

// ---- the link ------------------------------------------------------------------------------
static KEEP_DVI: AtomicBool = AtomicBool::new(false);

pub fn keep_dvi(on: bool) {
    KEEP_DVI.store(on, Ordering::Relaxed);
}

pub fn dvi_kept() -> bool {
    KEEP_DVI.load(Ordering::Relaxed)
}

/// The video port's pixels taken as they come: RGB, eight bits a colour.
pub fn enc_init(p: &Port) {
    put(p.word, 0xFF, 0);
}

/// The picture on its way: no HDCP, DVI or HDMI, the video path open.
fn open(p: &Port, dvi: bool) {
    rmw(p.base + HDCP2, 1, 1);
    rmw(p.base + LINK, 1 << 4, (dvi as u32) << 4);
}
fn flow(p: &Port) {
    rmw(p.base + VIDEO_OFF, 1 << 6, 0);
}

pub fn bridge_enable(p: &Port) {
    open(p, true);
    flow(p);
}

pub fn bridge_enable_hdmi(p: &Port, avi: &[u8; 17]) {
    open(p, false);
    for (k, &w) in avi_words(avi).iter().enumerate() {
        wr(p.base + AVI + 4 * k, w);
    }
    rmw(p.base + PACKET_OPTIONS, 1 << 12, 0);
    wr(p.base + CONTROL_PACKET, 2);
    let both = 1 << 3 | 1 << 13;
    rmw(p.base + PACKETS_ON, both, both);
    flow(p);
}

pub fn video_swdisabled(p: &Port) -> bool {
    rd(p.base + VIDEO_OFF) & 1 << 6 != 0
}

// ---- the video ports' pixel clocks -----------------------------------------------------------
/// Which two bits of the clock unit's selection 112 name a port's source.
fn source_at(vp: u8) -> u32 {
    if vp == 0 { 7 } else { 9 }
}

/// Video port 0 or 1 on an output's own PLL, so the pixels and the link keep
/// step; `None`: on the divided system PLL that `set_dclk` sets.
pub fn set_dclk_out(vp: u8, output: Option<u8>) {
    let at = source_at(vp);
    hiword(soc::clksel(112), 0b11 << at, output.map_or(0, |o| o.min(1) as u32 + 1) << at);
}

pub fn set_dclk(vp: u8, pll: u32, field: u32) {
    if vp == 0 {
        hiword(soc::clksel(111), 0x1FF, pll << 7 | field & 0x7F);
    } else {
        hiword(soc::clksel(111), 0xFE00, pll << 14 | (field & 0x1F) << 9);
    }
    set_dclk_out(vp, None);
}

/// A pixel clock a system PLL gives exactly: (which PLL, the divider's field).
pub fn exact_clock(khz: u32, gpll: u64, cpll: u64) -> Option<(u32, u32)> {
    let hz = khz as u64 * 1000;
    if hz == 0 {
        return None;
    }
    [(0, gpll), (1, cpll)].iter().find(|(_, f)| f % hz == 0 && (1..=128).contains(&(f / hz))).map(|&(k, f)| (k, (f / hz - 1) as u32))
}

/// The transmitter's watch on its three clocks (the pixels coming in, the
/// video, the link): the word, and whether all three run.
pub fn display_clk(p: &Port) -> (u32, bool) {
    let v = rd(p.base + CLOCK_WATCH);
    (v, (0..3).all(|k| clock_on(v, k)))
}

pub fn clock_on(watch: u32, which: u32) -> bool {
    watch >> (2 * which) & 0b11 == 0b01
}

/// The same three as it measures them.
pub fn clock_freqs(p: &Port) -> (u32, u32, u32) {
    let at = |k: usize| rd(p.base + CLOCK_MEASURED + 4 * k);
    (at(0), at(1), at(2))
}

/// What answers with nothing but the register clock running.
pub fn dump(p: &Port) {
    show("HDMI clocks seen", p.base + CLOCK_WATCH);
    show("HDMI video off", p.base + VIDEO_OFF);
    show("HDMI link", p.base + LINK);
    show("HDMI reference Hz", p.base + REFERENCE_HZ);
    show("SYS_GRF monitors plugged in (0: b16, 1: b24)", PLUGGED);
    show("VO1_GRF this output's word", p.word);
    show("GPIO4 levels (TMDS switches: bits 9 and 10)", GPIO4 + 0x70);
}

/// Only with the physical layer up.
pub fn dump_link(p: &Port) {
    show("HDMI HDCP2", p.base + HDCP2);
    show("HDMI link", p.base + LINK);
}
