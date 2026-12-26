//! Fan header: a pwm-fan on the board's own PWM channel and pin (board::FAN;
//! the Orange Pi 5 Plus: PWM3, pwm3m1 = GPIO3_B2 function 11, 50 us period
//! = 20 kHz per its device tree). thermal.rs drives it from the temperature;
//! `fan <0-100>` holds it by hand, `fan auto` hands it back. 0 drives the pin
//! low and stops the channel. A board with no fan header wired has nothing
//! driven here.

use crate::board;
use crate::mmio::wr;
use crate::rk3588 as soc;

const PERIOD: usize = 0x04;
const DUTY: usize = 0x08;
const CTRL: usize = 0x0C;
// The PWM input clock on this block is 24 MHz (the backlight's 40 kHz = 600
// ticks); the fan's 20 kHz is 1200 ticks, the board's period_ticks.

static mut LEVEL: u8 = 0;

pub fn level() -> u8 {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(LEVEL)) }
}

/// Does this board have a fan header HOM3OS drives?
pub fn wired() -> bool {
    board::FAN.is_some()
}

/// What `set(percent)` runs the fan at: the percent asked, never under the
/// board's own lowest running level when it runs at all.
pub fn would_set(percent: u8) -> u8 {
    let p = percent.min(100);
    match board::FAN {
        Some(f) if p != 0 && p < f.floor => f.floor,
        _ => p,
    }
}

/// 0 = off (pin held low), 1..=100 = duty percent (never under the board's
/// own lowest running level).
pub fn set(percent: u8) {
    let f = match board::FAN {
        Some(f) if wired() => f,
        _ => return,
    };
    let (bank, pin, func) = f.pin;
    let p = would_set(percent);
    if p == 0 {
        wr(f.pwm + CTRL, 0);
        soc::iomux(bank, pin, 0);
        soc::gpio_set(f.gpio, pin, false);
        soc::gpio_output(f.gpio, pin);
    } else {
        wr(f.pwm + CTRL, 0);
        wr(f.pwm + PERIOD, f.period_ticks);
        wr(f.pwm + DUTY, f.period_ticks * p as u32 / 100);
        soc::iomux(bank, pin, func);
        wr(f.pwm + CTRL, 0x0B); // enable, continuous mode, duty-positive: as the backlight channel
    }
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(LEVEL), p) }
}
