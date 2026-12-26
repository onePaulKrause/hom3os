//! Sound: I2S0_8CH (PD_AUDIO) as clock master -> ES8388 codec (I2C7 @0x11,
//! slave) -> headphone (LOUT1/ROUT1) and speaker (LOUT2/ROUT2) amps on the
//! Orange Pi; or -> two MAX98357A amplifiers, which take the I2S itself
//! (board::Out). Those have no settings: one line switches them on once their
//! clock runs and off before it stops, or the speakers click, and they need a
//! moment to wake. The codec is told what to do by a list of register settings
//! (PLAY); its data sheet names every one of them. The CPU feeds the TX FIFO
//! itself, from an interrupt (no DMA).

use crate::calc;
use crate::i2c::{I2c, I2cErr};
use crate::mmio::{hiword, poll_us, rd, show, wr};
use crate::gic;
use crate::rk3588 as soc;
use crate::sched;
use crate::time::{self, Deadline};

pub const I2S0: usize = 0xFE47_0000;
pub const CODEC: u8 = 0x11;
pub const FS: u64 = 48_000;
pub const MCLK_HZ: u64 = 12_288_000; // rockchip,mclk-fs 256 * 48 kHz
/// SYS_GRF SOC_CON6: I2S0_8CH_MCLKOUT_TO_IO gate, bit 0, 1 = disabled.
const SYS_GRF_SOC_CON6: usize = 0xFD58_C318;

const TXCR: usize = 0x00;
const CKR: usize = 0x08;
const TXFIFOLR: usize = 0x0C;
const DMACR: usize = 0x10;
const INTCR: usize = 0x14;
const INTSR: usize = 0x18;
const XFER: usize = 0x1C;
const CLR: usize = 0x20;
const TXDR: usize = 0x24;
const CLKDIV: usize = 0x38;

// The amplifiers' enable lines, the headphone detect line and I2S0's pins are
// the board's (board::Sound): es8388-sound's spk-con-gpio, hp-con-gpio and
// hp-det-gpio in the Orange Pi's tree.
use crate::board::{self, Out};

/// CLKGATE_CON7: hclk_audio_root b0, pclk_audio_root b1, hclk_i2s0 b4,
/// tx_src b5, tx_frac b6, mclk_tx b7.
const GATE7_AUDIO: u32 = (1 << 0) | (1 << 1) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7);

pub struct ClockPlan {
    #[allow(dead_code)] // recorded for the log
    pub div_field: u32,
    pub src_hz: u64,
    pub num: u32,
    pub den: u32,
}

/// clk_i2s0_8ch_tx_src = gpll/(div+1) -> frac num/den = 12.288 MHz exactly
/// -> clk_i2s0_8ch_tx (frac) -> mclk_i2s0_8ch_tx -> i2s0_8ch_mclkout -> pin.
pub fn clocks(gpll_hz: u64) -> Result<ClockPlan, &'static str> {
    let (div, src, num, den) = calc::audio_src(gpll_hz, MCLK_HZ).ok_or("no exact 12.288 MHz fraction from gpll")?;
    hiword(soc::clkgate(7), GATE7_AUDIO, 0);
    hiword(soc::clksel(24), (1 << 9) | (0x1F << 4), div << 4); // mux gpll (0), div
    wr(soc::clksel(25), (num << 16) | den); // fractional divider: plain write
    hiword(soc::clksel(26), 0x3, 1); // clk_i2s0_8ch_tx = tx_frac
    hiword(soc::clksel(28), 0x3 << 2, 0); // i2s0_8ch_mclkout = mclk_i2s0_8ch_tx
    wr(SYS_GRF_SOC_CON6, 1 << 16); // mclkout_to_io: bit 0 = 0 -> enabled
    Ok(ClockPlan { div_field: div, src_hz: src, num, den })
}

pub fn pins_and_amps(w: &board::Sound) {
    for &(b, p, f) in w.i2s_pins.iter() {
        soc::iomux(b, p, f);
    }
    match w.out {
        Out::Codec(c) => {
            for &((base, pin), bank) in [(c.spk, c.spk_bank), (c.hp, c.hp_bank)].iter() {
                soc::iomux(bank, pin, 0);
                soc::gpio_set(base, pin, true);
                soc::gpio_output(base, pin);
            }
            soc::iomux(c.hp_det_bank, c.hp_det.1, 0);
            soc::gpio_input(c.hp_det.0, c.hp_det.1);
        }
        // off until a sound plays
        Out::Amps { on: (base, pin), bank } => {
            soc::gpio_set(base, pin, false);
            soc::gpio_output(base, pin);
            soc::iomux(bank, pin, 0);
        }
    }
}

/// The line that switches such amplifiers, on the board this start is on.
fn amps() -> Option<board::Line> {
    match board::sound().map(|s| s.out) {
        Some(Out::Amps { on, .. }) => Some(on),
        _ => None,
    }
}
/// Right after the I2S clock started.
fn amps_on() {
    if let Some((base, pin)) = amps() {
        soc::gpio_set(base, pin, true);
    }
}
/// Right before it stops: silent first, then without a clock.
fn amps_off() {
    if let Some((base, pin)) = amps() {
        soc::gpio_set(base, pin, false);
        time::delay_us(50);
    }
}
/// Silence sent ahead of a sound that starts such amplifiers (they wake in
/// under 8 ms, their data sheet's turn-on time): 10 ms, in frames.
const LEAD_IN: u32 = FS as u32 / 100;

/// The I2S controller as the clocks' source: two channels of 16 bits in
/// frames of 64 bit clocks, no interrupts, no DMA. Returns what it was told:
/// format, clock control, clock divider.
pub fn i2s_setup() -> (u32, u32, u32) {
    let (master, frame) = calc::i2s_divs(MCLK_HZ, FS);
    // format: bits a sample less one in [4:0]; everything else in the word that
    // says how samples lie (shift, bus kind, order, how they are packed, how many
    // channels) at 0, plain I2S; the bits this chip keeps for itself stay
    const LIES: u32 = 0x1F | 0x3 << 5 | 0x3 << 7 | 0x3 << 9 | 1 << 11 | 1 << 12 | 1 << 14 | 0x3 << 15;
    let format = rd(I2S0 + TXCR) & !LIES | 15;
    // clocks: the sending side's drive both (28), made here, normal polarity;
    // bit clocks a frame, less one, sending [7:0] and receiving [15:8]
    let clocks = 1 << 28 | frame << 8 | frame;
    let divider = master << 8 | master;
    for (at, v) in [(TXCR, format), (CKR, clocks), (CLKDIV, divider), (INTCR, 0), (DMACR, 0)] {
        wr(I2S0 + at, v);
    }
    (format, clocks, divider)
}

fn w8(bus: &I2c, reg: u8, val: u8) -> Result<(), I2cErr> {
    bus.write(CODEC, &[reg, val])
}

pub fn r8(bus: &I2c, reg: u8) -> Result<u8, I2cErr> {
    let mut b = [0u8; 1];
    bus.write_read(CODEC, &[reg], &mut b)?;
    Ok(b[0])
}

/// One thing the ES8388 is told: a register, the bits of it that are meant
/// (all of them: it is written without being read first), and their value.
type Setting = (u8, u8, u8);

/// To play what comes over I2S on both pairs of outputs.
const PLAY: [&[Setting]; 2] = [
    &[
        // what comes: I2S made by the chip, 16 bits, 48 kHz at 256 clocks a frame
        (0x08, 0x80, 0x00), // the clocks come from the chip
        (0x17, 0x06, 0x00), // I2S
        (0x08, 0x40, 0x00), // the master clock whole
        (0x17, 0x38, 3 << 3), // 16 bits
        (0x1C, 0xC0, 0x00), // no de-emphasis
        (0x18, 0x1F, 2), // 256 clocks a frame
        (0x2B, 0x80, 0x80), // one frame clock for both directions
        // the outputs' rest voltage charged fast (5 k) and its reference on
        (0x00, 0x07, 0x07),
    ],
    &[
        (0x01, 0xFF, 0xC0), // off by itself on too much current or heat
        (0x00, 0x07, 0x06), // the voltage held (500 k)
        (0x02, 0xFF, 0x00), // every block has power
        (0x00, 0x07, 0x05), // the voltage for playing (50 k)
        (0x04, 0xFF, 0x3C), // both converters and all four outputs on
        (0x27, 0x80, 0x80), // left to left
        (0x2A, 0x80, 0x80), // right to right
        (0x1A, 0xFF, 0x00), // the converters at 0 dB, left and right
        (0x1B, 0xFF, 0x00),
        (0x2E, 0xFF, 0x1E), // the four outputs at 0 dB
        (0x2F, 0xFF, 0x1E),
        (0x30, 0xFF, 0x1E),
        (0x31, 0xFF, 0x1E),
        (0x19, 0x04, 0x00), // no longer mute
    ],
];

/// The codec set up to play: PLAY, with a tenth of a second between its two
/// halves for the outputs' voltage to come up without a click.
pub fn codec_init(bus: &I2c) -> Result<(), I2cErr> {
    for (k, part) in PLAY.iter().enumerate() {
        if k > 0 {
            time::delay_ms(100);
        }
        for &(reg, bits, to) in part.iter() {
            let rest = if bits == 0xFF { 0 } else { r8(bus, reg)? & !bits };
            w8(bus, reg, rest | to)?;
        }
    }
    Ok(())
}

// I2S0 was started (its clocks and power domain are on): quiesce may touch it.
static STARTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Before Linux: the I2S stopped, its FIFO cleared, every interrupt off. The
/// non-blocking sound runs on the TX-FIFO-empty interrupt; left on at a
/// handoff, it fired with no Linux handler ("Disabling IRQ #67", then the
/// initramfs shell). Nothing if the sound never started (its clocks may be off).
pub fn quiesce() {
    if !STARTED.load(core::sync::atomic::Ordering::Acquire) {
        return;
    }
    wr(I2S0 + INTCR, 0);
    stop();
}

pub fn start() -> bool {
    STARTED.store(true, core::sync::atomic::Ordering::Release);
    wr(I2S0 + CLR, 1); // TXC: clear the SCLK-domain logic
    let ok = poll_us(10_000, || rd(I2S0 + CLR) & 1 == 0);
    wr(I2S0 + XFER, 1); // TXS start: master -> BCLK/LRCK run
    amps_on();
    ok
}

pub fn stop() {
    amps_off();
    wr(I2S0 + XFER, 0);
    time::delay_us(150);
    wr(I2S0 + CLR, 1);
    let _ = poll_us(10_000, || rd(I2S0 + CLR) & 1 == 0);
}

pub fn fifo_level() -> u32 {
    rd(I2S0 + TXFIFOLR) & 0x3F
}

/// Blocking sine tone with 5 ms fade in/out. `vol` 0..32767. Returns the
/// microseconds it took; Err if the FIFO stopped draining (no bit clock).
pub fn tone(freq_hz: u32, ms: u32, vol: i32) -> Result<u64, &'static str> {
    tone_fmt(freq_hz, ms, vol, true)
}

/// `packed`: one FIFO word per stereo frame (L low, R high); else one word
/// per channel (the m4a format, which played but at half speed).
pub fn tone_fmt(freq_hz: u32, ms: u32, vol: i32, packed: bool) -> Result<u64, &'static str> {
    let frames: u64 = FS * (ms as u64) / 1000;
    let ramp: u64 = FS * 5 / 1000;
    let step: u32 = ((freq_hz as u64) * 256 * 65536 / FS) as u32; // 8.16 phase
    let mut phase: u32 = 0;
    let mut done: u64 = 0;
    let t0 = time::cntpct();
    let d = Deadline::after_us((ms as u64 + 250) * 1000);
    while done < frames {
        if fifo_level() <= 30 {
            let edge = done.min(frames - done).min(ramp);
            let env = (edge * 256 / ramp.max(1)) as i32;
            let s = (((SINE[((phase >> 16) & 0xFF) as usize] as i32) * vol) >> 15) * env >> 8;
            // one TX FIFO word per stereo frame: left in [15:0], right in
            // [31:16] (16-bit mode, as the ALSA S16_LE interleaved DMA feed).
            // m4a wrote one word per channel: half speed, an octave low.
            let half = (s as i16) as u16 as u32;
            if packed {
                wr(I2S0 + TXDR, half | (half << 16));
            } else {
                wr(I2S0 + TXDR, half);
                wr(I2S0 + TXDR, half);
            }
            phase = phase.wrapping_add(step);
            done += 1;
        } else if d.expired() {
            return Err("TX FIFO stopped draining: no bit clock");
        }
    }
    // let the FIFO empty so the tone is not cut short
    let _ = poll_us(5_000, || fifo_level() == 0);
    Ok(time::us_since(t0))
}

/// The HOM3 launch sound, shaped like the logo (. - .): the base tone, a
/// higher tone held twice as long, back to the base. C6, G6, C6.
pub const LAUNCH: [(u32, u32); 3] = [(1047, 140), (1568, 280), (1047, 180)];

/// The launch sound, blocking, in either I2S frame format.
pub fn launch_fmt(packed: bool) -> Result<u64, &'static str> {
    let mut total = 0u64;
    for &(f, ms) in LAUNCH.iter() {
        total += tone_fmt(f, ms, 9000, packed)?;
    }
    Ok(total)
}

/// UI tap click.
#[allow(dead_code)]
pub fn click() {
    let _ = tone(2400, 12, 7000);
}

pub fn dump(bus: &I2c) {
    show("I2S0 TXCR", I2S0 + TXCR);
    show("I2S0 CKR", I2S0 + CKR);
    show("I2S0 CLKDIV", I2S0 + CLKDIV);
    show("I2S0 XFER", I2S0 + XFER);
    show("I2S0 INTSR", I2S0 + INTSR);
    show("I2S0 TXFIFOLR", I2S0 + TXFIFOLR);
    show("CRU CLKSEL24", soc::clksel(24));
    show("CRU CLKSEL25 (frac)", soc::clksel(25));
    show("CRU CLKSEL26", soc::clksel(26));
    show("CRU GATE7", soc::clkgate(7));
    show("SYS_GRF SOC_CON6", SYS_GRF_SOC_CON6);
    for &reg in [0x00u8, 0x02, 0x04, 0x08, 0x17, 0x18, 0x19, 0x1A, 0x2E, 0x30].iter() {
        match r8(bus, reg) {
            Ok(v) => {
                crate::puts("    ES8388 reg ");
                crate::put_hex32(reg as u32);
                crate::puts(" = ");
                crate::put_hex32(v as u32);
                crate::puts("\n");
            }
            Err(e) => {
                crate::puts("    ES8388 read failed: ");
                crate::puts(e.as_str());
                crate::puts("\n");
                break;
            }
        }
    }
}

// ============================================================================
// Interrupt-driven playback. The I2S0 TX-empty interrupt (INTID 212)
// refills the FIFO from a ring buffer; the audio thread fills the ring from a
// request queue, so sound does not hold up the UI.
// ============================================================================

const RING: usize = 4096; // frames, 85 ms at 48 kHz
static mut RING_BUF: [u32; RING] = [0; RING];
static mut HEAD: u32 = 0; // frames produced (audio thread)
static mut TAIL: u32 = 0; // frames consumed (IRQ)
static mut RUNNING: bool = false;
static mut SILENCE: u32 = 0;
static mut UNDERRUNS: u32 = 0;
static mut IRQS: u32 = 0;
const INTCR_TXEIE: u32 = 1 << 0;
const INTCR_TXUIC: u32 = 1 << 2;
const INTCR_TFT: u32 = 16 << 4; // interrupt when the TX FIFO holds <= 16 frames
const INTSR_TXUI: u32 = 1 << 1;
const STOP_AFTER_SILENT_FRAMES: u32 = 48_000 * 2;

fn rv<T: Copy>(p: *const T) -> T {
    unsafe { core::ptr::read_volatile(p) }
}
fn wv<T>(p: *mut T, v: T) {
    unsafe { core::ptr::write_volatile(p, v) }
}

fn ring_read(i: u32) -> u32 {
    rv(unsafe { core::ptr::addr_of!(RING_BUF[i as usize % RING]) })
}

/// IRQ context: keep the FIFO full from the ring; silence when the ring is
/// empty, and stop the interface after two silent seconds.
pub fn irq() {
    wv(core::ptr::addr_of_mut!(IRQS), rv(core::ptr::addr_of!(IRQS)).wrapping_add(1));
    if rd(I2S0 + INTSR) & INTSR_TXUI != 0 {
        wv(core::ptr::addr_of_mut!(UNDERRUNS), rv(core::ptr::addr_of!(UNDERRUNS)).wrapping_add(1));
        wr(I2S0 + INTCR, rd(I2S0 + INTCR) | INTCR_TXUIC);
    }
    let head = rv(core::ptr::addr_of!(HEAD));
    let mut tail = rv(core::ptr::addr_of!(TAIL));
    let mut silence = rv(core::ptr::addr_of!(SILENCE));
    while fifo_level() < 32 {
        if tail != head {
            wr(I2S0 + TXDR, ring_read(tail));
            tail = tail.wrapping_add(1);
            silence = 0;
        } else {
            wr(I2S0 + TXDR, 0);
            silence += 1;
            if silence > STOP_AFTER_SILENT_FRAMES {
                stop_async();
                silence = 0;
                break;
            }
        }
    }
    wv(core::ptr::addr_of_mut!(TAIL), tail);
    wv(core::ptr::addr_of_mut!(SILENCE), silence);
}

fn start_async() {
    if rv(core::ptr::addr_of!(RUNNING)) {
        return;
    }
    gic::critical(|| {
        wr(I2S0 + CLR, 1);
        let _ = poll_us(10_000, || rd(I2S0 + CLR) & 1 == 0);
        // prefill the FIFO so the first interrupt is not an underrun
        let head = rv(core::ptr::addr_of!(HEAD));
        let mut tail = rv(core::ptr::addr_of!(TAIL));
        while fifo_level() < 32 {
            if tail != head {
                wr(I2S0 + TXDR, ring_read(tail));
                tail = tail.wrapping_add(1);
            } else {
                wr(I2S0 + TXDR, 0);
            }
        }
        wv(core::ptr::addr_of_mut!(TAIL), tail);
        wr(I2S0 + INTCR, INTCR_TXEIE | INTCR_TFT | INTCR_TXUIC);
        gic::enable_spi(gic::INTID_I2S0);
        wr(I2S0 + XFER, 1);
        amps_on();
        wv(core::ptr::addr_of_mut!(RUNNING), true);
    });
}

pub fn stop_async() {
    wr(I2S0 + INTCR, 0);
    gic::disable_spi(gic::INTID_I2S0);
    amps_off();
    wr(I2S0 + XFER, 0);
    wr(I2S0 + CLR, 1);
    wv(core::ptr::addr_of_mut!(RUNNING), false);
}

/// Producer: generate a tone into the ring (blocks only when the ring is
/// full, sleeping so other threads run). Without the scheduler it falls back
/// to the blocking tone().
pub fn push_tone(freq_hz: u32, ms: u32, vol: i32) {
    if !sched::enabled() {
        let _ = tone(freq_hz, ms, vol);
        return;
    }
    let frames: u64 = FS * (ms as u64) / 1000;
    let ramp: u64 = FS * 5 / 1000;
    let step: u32 = ((freq_hz as u64) * 256 * 65536 / FS) as u32;
    let mut phase: u32 = 0;
    let mut done: u64 = 0;
    if amps().is_some() && !rv(core::ptr::addr_of!(RUNNING)) && rv(core::ptr::addr_of!(HEAD)) == rv(core::ptr::addr_of!(TAIL)) {
        for _ in 0..LEAD_IN {
            let head = rv(core::ptr::addr_of!(HEAD));
            wv(unsafe { core::ptr::addr_of_mut!(RING_BUF[head as usize % RING]) }, 0);
            wv(core::ptr::addr_of_mut!(HEAD), head.wrapping_add(1));
        }
    }
    while done < frames {
        let head = rv(core::ptr::addr_of!(HEAD));
        let tail = rv(core::ptr::addr_of!(TAIL));
        if head.wrapping_sub(tail) as usize >= RING - 1 {
            if !rv(core::ptr::addr_of!(RUNNING)) {
                start_async();
            }
            sched::sleep_ms(4);
            continue;
        }
        let edge = done.min(frames - done).min(ramp);
        let env = (edge * 256 / ramp.max(1)) as i32;
        let s = (((SINE[((phase >> 16) & 0xFF) as usize] as i32) * vol) >> 15) * env >> 8;
        let half = (s as i16) as u16 as u32;
        wv(unsafe { core::ptr::addr_of_mut!(RING_BUF[head as usize % RING]) }, half | (half << 16));
        wv(core::ptr::addr_of_mut!(HEAD), head.wrapping_add(1));
        phase = phase.wrapping_add(step);
        done += 1;
    }
    if !rv(core::ptr::addr_of!(RUNNING)) {
        start_async();
    }
}

// request queue: UI thread -> audio thread (single producer, single consumer)
const RQ: usize = 8;
static mut REQ: [(u32, u32, i32); RQ] = [(0, 0, 0); RQ];
static mut RQ_HEAD: u32 = 0;
static mut RQ_TAIL: u32 = 0;

pub fn enqueue(freq_hz: u32, ms: u32, vol: i32) -> bool {
    let h = rv(core::ptr::addr_of!(RQ_HEAD));
    let t = rv(core::ptr::addr_of!(RQ_TAIL));
    if h.wrapping_sub(t) as usize >= RQ {
        return false;
    }
    wv(unsafe { core::ptr::addr_of_mut!(REQ[h as usize % RQ]) }, (freq_hz, ms, vol));
    wv(core::ptr::addr_of_mut!(RQ_HEAD), h.wrapping_add(1));
    true
}

/// The launch sound through the audio thread (the UI keeps running).
pub fn launch_async() {
    for &(f, ms) in LAUNCH.iter() {
        let _ = enqueue(f, ms, 9000);
    }
}

pub fn click_async() {
    let _ = enqueue(2400, 12, 7000);
}

/// The audio thread: drain requests into the ring, sleep when idle.
pub extern "C" fn thread_entry() {
    loop {
        let h = rv(core::ptr::addr_of!(RQ_HEAD));
        let t = rv(core::ptr::addr_of!(RQ_TAIL));
        if h != t {
            let r = rv(unsafe { core::ptr::addr_of!(REQ[t as usize % RQ]) });
            wv(core::ptr::addr_of_mut!(RQ_TAIL), t.wrapping_add(1));
            push_tone(r.0, r.1, r.2);
        } else {
            sched::sleep_ms(4);
        }
    }
}

pub fn stats() -> (u32, u32, u32, bool) {
    (
        rv(core::ptr::addr_of!(IRQS)),
        rv(core::ptr::addr_of!(UNDERRUNS)),
        rv(core::ptr::addr_of!(HEAD)).wrapping_sub(rv(core::ptr::addr_of!(TAIL))),
        rv(core::ptr::addr_of!(RUNNING)),
    )
}

/// One period of sin(), 256 steps, full-scale i16.
pub const SINE: [i16; 256] = [
    0, 804, 1608, 2410, 3212, 4011, 4808, 5602, 6393, 7179, 7962, 8739, 9512, 10278, 11039, 11793,
    12539, 13279, 14010, 14732, 15446, 16151, 16846, 17530, 18204, 18868, 19519, 20159, 20787, 21403, 22005, 22594,
    23170, 23731, 24279, 24811, 25329, 25832, 26319, 26790, 27245, 27683, 28105, 28510, 28898, 29268, 29621, 29956,
    30273, 30571, 30852, 31113, 31356, 31580, 31785, 31971, 32137, 32285, 32412, 32521, 32609, 32678, 32728, 32757,
    32767, 32757, 32728, 32678, 32609, 32521, 32412, 32285, 32137, 31971, 31785, 31580, 31356, 31113, 30852, 30571,
    30273, 29956, 29621, 29268, 28898, 28510, 28105, 27683, 27245, 26790, 26319, 25832, 25329, 24811, 24279, 23731,
    23170, 22594, 22005, 21403, 20787, 20159, 19519, 18868, 18204, 17530, 16846, 16151, 15446, 14732, 14010, 13279,
    12539, 11793, 11039, 10278, 9512, 8739, 7962, 7179, 6393, 5602, 4808, 4011, 3212, 2410, 1608, 804,
    0, -804, -1608, -2410, -3212, -4011, -4808, -5602, -6393, -7179, -7962, -8739, -9512, -10278, -11039, -11793,
    -12539, -13279, -14010, -14732, -15446, -16151, -16846, -17530, -18204, -18868, -19519, -20159, -20787, -21403, -22005, -22594,
    -23170, -23731, -24279, -24811, -25329, -25832, -26319, -26790, -27245, -27683, -28105, -28510, -28898, -29268, -29621, -29956,
    -30273, -30571, -30852, -31113, -31356, -31580, -31785, -31971, -32137, -32285, -32412, -32521, -32609, -32678, -32728, -32757,
    -32767, -32757, -32728, -32678, -32609, -32521, -32412, -32285, -32137, -31971, -31785, -31580, -31356, -31113, -30852, -30571,
    -30273, -29956, -29621, -29268, -28898, -28510, -28105, -27683, -27245, -26790, -26319, -25832, -25329, -24811, -24279, -23731,
    -23170, -22594, -22005, -21403, -20787, -20159, -19519, -18868, -18204, -17530, -16846, -16151, -15446, -14732, -14010, -13279,
    -12539, -11793, -11039, -10278, -9512, -8739, -7962, -7179, -6393, -5602, -4808, -4011, -3212, -2410, -1608, -804,
];
