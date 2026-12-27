//! The board under HOM3OS: what is wired to the chip.
//!
//! One image is built for one board. A Cargo feature picks the board's file
//! in src/boards/ (no feature: the Orange Pi 5 Plus); the rest of the kernel
//! asks this module and names no board's pin by itself. A part a board does not have is `None` here, so the
//! compiler makes every use say what happens without it: nothing is driven on
//! a board that does not have it wired.
//!
//! What is the chip's own (register blocks, clocks, resets, the pin mux
//! itself) stays in rk3588.rs and the drivers: every RK3588 board has it.
//!
//! A new board: a file in src/boards/ with the same constants, its feature in
//! Cargo.toml, its two places below (the file and its row in KNOWN) and its
//! name in build.sh's list.

use core::sync::atomic::{AtomicU8, Ordering};

/// A GPIO line: its controller's register base and the pin (0..31) there.
pub type Line = (usize, u32);
/// A pin's function: bank (0..4), pin (0..31), mux function.
pub type Mux = (u32, u32, u32);

/// An I2C bus as a board wires it: the controller's number, its clock pin and
/// its data pin.
#[derive(Clone, Copy)]
pub struct Bus {
    pub n: u32,
    pub scl: Mux,
    pub sda: Mux,
}

/// The panel's wiring (the panel's own facts are in panel.rs).
#[derive(Clone, Copy)]
pub struct Panel {
    /// which of the chip's two MIPI links it hangs on (rk3588.rs, MIPI)
    pub mipi: usize,
    /// power enable, active high
    pub enable: Line,
    /// reset, active low
    pub reset: Line,
    /// the backlight's PWM channel
    pub pwm: usize,
    /// its period
    pub pwm_period_ns: u32,
    /// its level at boot, of 255
    pub level: u32,
    /// the pin the channel comes out on
    pub pwm_pin: Mux,
    /// the panel's tearing-effect line (not used in video mode; kept with the facts)
    #[allow(dead_code)]
    pub te_pin: Option<Mux>,
}

/// The touch controller: its bus and its two lines.
#[derive(Clone, Copy)]
pub struct Touch {
    pub bus: Bus,
    pub rst: Line,
    pub int: Line,
    /// the bank both lines are in
    pub bank: u32,
}

/// Sound out of I2S0: its pins, and what takes the samples.
#[derive(Clone, Copy)]
pub struct Sound {
    /// I2S0's pins
    pub i2s_pins: &'static [Mux],
    pub out: Out,
}

/// What a board has behind I2S0.
#[derive(Clone, Copy)]
#[allow(dead_code)] // each image's board has one of them
pub enum Out {
    /// an ES8388 codec with its speaker and headphone amplifiers
    Codec(Codec),
    /// amplifiers that take the samples as they come (MAX98357A): one line,
    /// active high, switches them on
    Amps { on: Line, bank: u32 },
}

/// The ES8388: its bus and the lines around it.
#[derive(Clone, Copy)]
pub struct Codec {
    pub bus: Bus,
    /// the speaker amplifier's enable (active high) and its bank
    pub spk: Line,
    pub spk_bank: u32,
    /// the headphone amplifier's enable (active high) and its bank
    pub hp: Line,
    pub hp_bank: u32,
    /// headphone detect (an input) and its bank
    pub hp_det: Line,
    pub hp_det_bank: u32,
}

/// The fan header: a PWM channel on a pin.
#[derive(Clone, Copy)]
pub struct Fan {
    /// the PWM channel
    pub pwm: usize,
    /// the pin as the channel's output
    pub pin: Mux,
    /// the same pin's GPIO controller (held low when the fan is off)
    pub gpio: usize,
    /// the period in ticks of the block's 24 MHz clock
    pub period_ticks: u32,
    /// the lowest duty the fan is given when it runs at all, in percent
    /// (the board's own lowest cooling level; 0 = none)
    pub floor: u8,
}

/// The RK3588 the board carries, by grade: the commercial chip, or the
/// RK3588J / RK3588M, which are rated for a wider temperature range at lower
/// clocks. HOM3OS's own operating points (cpufreq.rs) are the commercial
/// chip's; a board of another grade keeps its cores at their boot rate.
#[derive(Clone, Copy, PartialEq)]
#[allow(dead_code)] // the grades no board here carries yet
pub enum Grade {
    Rk3588,
    Rk3588j,
    Rk3588m,
}

/// A pin that stays an input whatever asks: another part on the board drives
/// it, or its level switches something a person has switched off. The lowest
/// pin functions refuse everything else on it (rk3588.rs), so no code above
/// them, no device tree and no typed command can do it.
#[derive(Clone, Copy)]
pub struct Held {
    pub bank: u32,
    pub pin: u32,
    /// the one function besides GPIO it may be given (0: none), an input itself
    pub func: u32,
    /// its internal pull-up may be used
    pub up: bool,
    /// said when something is refused
    pub why: &'static str,
}

/// The board's status light, active high.
#[derive(Clone, Copy)]
pub struct Led {
    pub line: Line,
    pub bank: u32,
    /// said by `led`: the pin in words
    pub name: &'static str,
}

#[cfg(all(feature = "ok3588c", feature = "opi5plus"))]
compile_error!("one image is built for one board: name one board feature, not two");
#[cfg(all(feature = "vm", any(feature = "ok3588c", feature = "opi5plus")))]
compile_error!("the virtual machine's image is no board's: name one feature, not two");

#[cfg(feature = "ok3588c")]
#[path = "boards/ok3588c.rs"]
mod this;
#[cfg(feature = "vm")]
#[path = "boards/vm.rs"]
mod this;
#[cfg(not(any(feature = "ok3588c", feature = "vm")))]
#[path = "boards/opi5plus.rs"]
mod this;

pub use this::*;

/// The board's own panel, where one may be plugged in or not (PANEL_ASKED):
/// what the start's question found (glass.rs).
static OWN_PANEL: AtomicU8 = AtomicU8::new(WHOLE);
const WHOLE: u8 = 0;
/// its touch controller silent; no panel at all
const GLASS_ONLY: u8 = 1;
const NONE: u8 = 2;

/// glass.rs: is it there, and does its touch controller answer.
pub fn own_panel(there: bool, touch: bool) {
    OWN_PANEL.store(if !there { NONE } else if touch { WHOLE } else { GLASS_ONLY }, Ordering::Release);
}

/// The panel this start drives.
pub fn panel() -> Option<Panel> {
    PANEL.filter(|_| OWN_PANEL.load(Ordering::Acquire) != NONE)
}

/// Could a panel hang on this board at all? (The log's words when none does.)
pub fn takes_panel() -> bool {
    PANEL.is_some()
}

/// The touch controller that comes with that panel.
pub fn touch() -> Option<Touch> {
    TOUCH.filter(|_| OWN_PANEL.load(Ordering::Acquire) == WHOLE)
}

/// The sound output of the board this start is on.
pub fn sound() -> Option<Sound> {
    SOUND
}

/// The backlight's level at boot, of 255. A board with no panel wired has
/// no backlight to drive: its screen is the monitor, at the monitor's own
/// brightness, so the level reads full (programs read it in SCREEN_INFO).
pub fn bl_level() -> u32 {
    match panel() {
        Some(p) => p.level,
        None => 255,
    }
}

/// What a device tree's root node can name, and what it means here: a board
/// HOM3OS has an image for (by the image's short name), or a module family,
/// with the file to start on it. The test is "the root node's compatible list
/// contains this text", so a maker's prefix covers every board of theirs: a
/// tree from Forlinx's own kernel may name the board in other words, but
/// always as Forlinx's. The Orange Pi goes by two names, mainline's and the
/// vendor kernel's, so a tree from either is known as its.
pub const KNOWN: [(&str, &str, &str); 5] = [
    ("xunlong,orangepi-5-plus", "opi5plus", "hom3os.bin"),
    ("rockchip,rk3588-orangepi-5-plus", "opi5plus", "hom3os.bin"),
    ("forlinx,ok3588-c", "ok3588c", "hom3os-ok3588c.bin"),
    ("forlinx,", "fet3588c", "hom3os-ok3588c.bin"),
    ("linux,dummy-virt", "vm", "hom3os-vm.bin"),
];

/// What the board's own device tree says of this image.
pub enum Fit {
    /// the tree names this image's board
    Ours,
    /// the tree names this image's module family, not the board itself
    Family,
    /// the tree names nothing HOM3OS knows (an emulator, another maker)
    Unknown,
    /// the tree names another board or module HOM3OS has an image for: that image
    Other(&'static str),
}

/// `names(text)`: does the tree's root node carry `text` in its compatible list.
pub fn fit(names: impl Fn(&str) -> bool) -> Fit {
    let mut family = false;
    let mut other: Option<&'static str> = None;
    for &(text, key, file) in KNOWN.iter() {
        if !names(text) {
            continue;
        }
        if key == ID {
            return Fit::Ours;
        }
        if key == FAMILY {
            family = true;
        } else if other.is_none() {
            other = Some(file);
        }
    }
    match (other, family) {
        (Some(file), _) => Fit::Other(file),
        (None, true) => Fit::Family,
        (None, false) => Fit::Unknown,
    }
}
