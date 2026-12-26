//! The panel's touch controller, a Goodix GT9271. It follows up to ten fingers
//! by itself and keeps what it last saw in a report: a byte whose top bit says
//! that the report is new and whose low four say how many fingers are down,
//! then eight bytes for each. The byte is set to 0 when it has been read, and
//! the next report comes. Its interrupt line moves with every report.
//!
//! It counts 1280 steps along the glass, from the far end, and 800 across:
//! turned here into the panel's own pixels, 800 wide and 1280 high.
//!
//! Where the facts come from: Linux's driver for Goodix's controllers, for the
//! places of its registers and the order of its reset. The code is HOM3's own.

use crate::i2c::{I2c, I2cErr};
use crate::{gic, rk3588 as soc, time};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

/// How many fingers a program is told of at most.
pub const MAX_CONTACTS: usize = 10;

/// Its place on the bus when its interrupt line is high as its reset ends
/// (with the line low it would be 0x5D).
pub const ADDR: u8 = 0x14;

/// Its registers: what it is (four letters, the firmware's version), how it is
/// set (a version, its steps along and across, the most fingers), the report.
const WHAT: u16 = 0x8140;
const SET: u16 = 0x8047;
const REPORT: u16 = 0x814E;
const NEW: u8 = 0x80;
/// A finger in the report: its number, its two places, its size, one spare.
const FINGER: usize = 8;

const ALONG: u32 = 1280;
const ACROSS: u32 = 800;

#[derive(Clone, Copy)]
pub struct Point {
    pub x: u32,
    pub y: u32,
    pub id: u8,
}

pub enum Ev {
    NoData,
    Up,
    Down(Point),
}

/// What it says of itself.
pub struct Touch {
    pub id: [u8; 4],
    pub version: u16,
    pub x_max: u16,
    pub y_max: u16,
    pub max_touch: u8,
}

/// Its reset, with its interrupt line held by us to choose its address; then
/// that line is its own to drive. Each line: its GPIO controller and pin.
pub fn reset(rst: (usize, u32), int: (usize, u32)) {
    let drive = |line: (usize, u32), high| {
        soc::gpio_set(line.0, line.1, high);
        soc::gpio_output(line.0, line.1);
    };
    drive(rst, false);
    time::delay_ms(20);
    drive(int, ADDR == 0x14);
    time::delay_us(200);
    drive(rst, true);
    time::delay_ms(10);
    drive(int, false);
    time::delay_ms(50);
    soc::gpio_input(int.0, int.1);
}

fn get(bus: &I2c, at: u16, into: &mut [u8]) -> Result<(), I2cErr> {
    bus.write_read(ADDR, &at.to_be_bytes(), into)
}

fn number(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

/// Is it there, and what is it? Asked a second time when it is still waking.
pub fn probe(bus: &I2c) -> Result<Touch, I2cErr> {
    let (mut what, mut set) = ([0u8; 6], [0u8; 6]);
    if get(bus, WHAT, &mut what).is_err() {
        time::delay_ms(20);
        get(bus, WHAT, &mut what)?;
    }
    get(bus, SET, &mut set)?;
    let most = set[5] & 0x0F;
    Ok(Touch {
        id: [what[0], what[1], what[2], what[3]],
        version: number(&what[4..]),
        x_max: number(&set[1..]),
        y_max: number(&set[3..]),
        max_touch: if most == 0 { MAX_CONTACTS as u8 } else { most },
    })
}

/// The report, when there is a new one: how many of its fingers are in `out`
/// (none: the last one has been lifted). One finger needs one transfer, more
/// of them a second.
fn report(bus: &I2c, t: &Touch, out: &mut [Point]) -> Result<Option<usize>, I2cErr> {
    let mut all = [0u8; 1 + FINGER * MAX_CONTACTS];
    let (first, more) = all.split_at_mut(1 + FINGER);
    get(bus, REPORT, first)?;
    if first[0] & NEW == 0 {
        return Ok(None);
    }
    let down = (first[0] & 0x0F) as usize;
    // more than it can follow: not a report to go by
    let n = if down > MAX_CONTACTS.min(t.max_touch as usize) { 0 } else { down.min(out.len()) };
    if n > 1 {
        get(bus, REPORT + 1 + FINGER as u16, &mut more[..(n - 1) * FINGER])?;
    }
    let [high, low] = REPORT.to_be_bytes();
    bus.write(ADDR, &[high, low, 0])?;
    for (p, f) in out.iter_mut().zip(all[1..].chunks_exact(FINGER)).take(n) {
        let (along, across) = (number(&f[1..]) as u32, number(&f[3..]) as u32);
        *p = Point { x: across.min(ACROSS - 1), y: ALONG - 1 - along.min(ALONG - 1), id: f[0] & 0x0F };
    }
    Ok(Some(n))
}

/// The first finger, or every one of them, when that has changed.
pub fn poll(bus: &I2c, t: &Touch) -> Result<Ev, I2cErr> {
    let mut one = [Point { x: 0, y: 0, id: 0 }];
    Ok(match report(bus, t, &mut one)? {
        None => Ev::NoData,
        Some(0) => Ev::Up,
        Some(_) => Ev::Down(one[0]),
    })
}

pub fn poll_all(bus: &I2c, t: &Touch, out: &mut [Point; MAX_CONTACTS]) -> Result<Option<usize>, I2cErr> {
    report(bus, t, out)
}

// ---- its interrupt line. The report is asked for every 20 ms in any case;
// the interrupt only has it asked for at once.
static GPIO: AtomicUsize = AtomicUsize::new(0);
static PIN: AtomicU32 = AtomicU32::new(0);
static NUMBER: AtomicU32 = AtomicU32::new(0);
static MOVED: AtomicBool = AtomicBool::new(false);
/// Interrupts since the tenth of a second that began at SINCE.
static SINCE: AtomicU64 = AtomicU64::new(0);
static MANY: AtomicU32 = AtomicU32::new(0);

/// `number`: the interrupt of the line's GPIO bank.
pub fn irq_setup(gpio: usize, pin: u32, number: u32) {
    GPIO.store(gpio, Relaxed);
    PIN.store(pin, Relaxed);
    NUMBER.store(number, Relaxed);
    soc::gpio_irq_enable(gpio, pin);
    gic::enable_spi(number);
}

pub fn irq_intid() -> u32 {
    NUMBER.load(Relaxed)
}

/// The bank's interrupt. A line that sends 2000 of them in a tenth of a second
/// is not a touch controller at work: it is left to the asking from then on.
pub fn irq() {
    let (gpio, pin) = (GPIO.load(Relaxed), PIN.load(Relaxed));
    if gpio == 0 {
        return;
    }
    if soc::gpio_irq_take(gpio) & 1 << pin != 0 {
        MOVED.store(true, Relaxed);
    }
    let now = time::uptime_ms_raw();
    if now.saturating_sub(SINCE.load(Relaxed)) >= 100 {
        SINCE.store(now, Relaxed);
        MANY.store(0, Relaxed);
    } else if MANY.fetch_add(1, Relaxed) >= 2000 {
        soc::gpio_irq_disable(gpio, pin);
        gic::disable_spi(irq_intid());
        GPIO.store(0, Relaxed);
    }
}

/// True once after the line has moved.
pub fn irq_take_flag() -> bool {
    MOVED.swap(false, Relaxed)
}
