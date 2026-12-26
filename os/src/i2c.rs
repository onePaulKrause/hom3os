//! The chip's I2C controllers, asked and waited for (no interrupts). HOM3OS
//! needs two kinds of transfer: bytes to a device, and bytes from it after a
//! register address of up to three bytes.
//!
//! The controller works in pieces of 32 bytes: a buffer of eight words each
//! way, a count that starts it, and flags for "sent", "received", "started",
//! "stopped" and "nobody acknowledged". For a read it sends the device's
//! address and the register's by itself, then turns the bus around.
//!
//! Where the facts come from: Linux's driver for these controllers, for the
//! places and bits of their registers, and the I2C specification for the
//! times on the bus. The code is HOM3's own.

use crate::calc::I2cTiming;
use crate::mmio::{poll_us, rd, wr};
use crate::rk3588 as soc;
use crate::time;

const CONTROL: usize = 0x00; // 0 on, [2:1] kind, 3 start, 4 stop, 5 refuse after the last, 6 stop when refused, [15:8] tuning
const DIVIDERS: usize = 0x04;
const DEVICE: usize = 0x08; // for a read: the address, bits 24.. say which bytes count
const REGISTER: usize = 0x0C; // the same for the register's
const SEND: usize = 0x10; // how many bytes: starts a piece
const RECEIVE: usize = 0x14;
const WATCH: usize = 0x18;
const FLAGS: usize = 0x1C;
const OUT: usize = 0x100;
const IN: usize = 0x200;

const ON: u32 = 1 << 0;
const START: u32 = 1 << 3;
const STOP: u32 = 1 << 4;
const LAST: u32 = 1 << 5;
const HEED: u32 = 1 << 6;
const TUNING: u32 = 0xFF00;
/// The three kinds: send, send an address and turn round, receive.
const SENDING: u32 = 0;
const ASKING: u32 = 1 << 1;
const RECEIVING: u32 = 2 << 1;
const KIND: u32 = 3 << 1;

const SENT: u32 = 1 << 2;
const RECEIVED: u32 = 1 << 3;
const STARTED: u32 = 1 << 4;
const STOPPED: u32 = 1 << 5;
const REFUSED: u32 = 1 << 6;
const EVERY: u32 = 0x7F;

/// The controller's buffer, in bytes.
const PIECE: usize = 32;

#[derive(Clone, Copy, PartialEq)]
pub enum I2cErr {
    Nack,
    Timeout,
    Unsupported,
}

impl I2cErr {
    pub fn as_str(self) -> &'static str {
        match self {
            I2cErr::Nack => "NACK",
            I2cErr::Timeout => "timeout",
            I2cErr::Unsupported => "unsupported transfer shape",
        }
    }
}

pub struct I2c {
    pub base: usize,
}

/// A bus as its board wires it, brought up at 100 kHz: its register clock
/// and its own, its two resets, its two pins. For the chip's I2C1 to I2C8;
/// I2C0 is in the always-on part and has other clocks.
pub fn up(w: &crate::board::Bus) -> I2c {
    let n = w.n;
    soc::ungate(soc::clkgate(10), 1 << (7 + n));
    soc::ungate(soc::clkgate(11), 1 << (n - 1));
    soc::rst_deassert(0xA7 + n);
    soc::rst_deassert(0xAF + n);
    for (bank, pin, function) in [w.scl, w.sda] {
        soc::iomux(bank, pin, function);
    }
    let bus = I2c { base: crate::rtc::I2C_BASES[n as usize] as usize };
    bus.configure(&crate::calc::i2c_v1_timing(crate::rtc::i2c_clk(n), 100_000));
    bus
}

impl I2c {
    fn control(&self, clear: u32, set: u32) {
        let a = self.base + CONTROL;
        wr(a, rd(a) & !clear | set);
    }

    pub fn configure(&self, t: &I2cTiming) {
        self.control(TUNING, t.tuning & TUNING);
        wr(self.base + DIVIDERS, t.div_high << 16 | t.div_low & 0xFFFF);
    }

    pub fn clkdiv(&self) -> u32 {
        rd(self.base + DIVIDERS)
    }

    /// Until `flag` or a refusal shows, 50 ms at most; the flag is taken.
    fn until(&self, flag: u32) -> Result<(), I2cErr> {
        wr(self.base + WATCH, flag | REFUSED);
        if !poll_us(50_000, || rd(self.base + FLAGS) & (flag | REFUSED) != 0) {
            return Err(I2cErr::Timeout);
        }
        let seen = rd(self.base + FLAGS);
        wr(self.base + FLAGS, seen & (flag | REFUSED | STARTED));
        if seen & REFUSED != 0 { Err(I2cErr::Nack) } else { Ok(()) }
    }

    /// A whole transfer: started as `kind`, its pieces, and the bus given
    /// back whatever happened.
    fn transfer(&self, kind: u32, pieces: impl FnOnce() -> Result<(), I2cErr>) -> Result<(), I2cErr> {
        wr(self.base + FLAGS, EVERY);
        self.control(!TUNING, ON | kind | START | HEED);
        let r = self.until(STARTED).and_then(|_| {
            self.control(START, 0);
            pieces()
        });
        let stopped = if r == Err(I2cErr::Timeout) {
            // it does not answer any more: a stop, seen or not
            wr(self.base + WATCH, 0);
            self.control(!TUNING, ON | STOP);
            time::delay_us(200);
            Ok(())
        } else {
            self.control(0, STOP);
            self.until(STOPPED)
        };
        self.control(STOP, 0);
        wr(self.base + FLAGS, EVERY);
        r.and(stopped)
    }

    /// `data` to the device at `addr`.
    pub fn write(&self, addr: u8, data: &[u8]) -> Result<(), I2cErr> {
        self.transfer(SENDING, || {
            // its address leads the first piece
            let mut bytes = core::iter::once(addr << 1).chain(data.iter().copied());
            let mut left = 1 + data.len();
            while left > 0 {
                let n = left.min(PIECE);
                for at in (0..n).step_by(4) {
                    let word = (0..(n - at).min(4)).fold(0, |w, k| w | (bytes.next().unwrap_or(0) as u32) << (8 * k));
                    wr(self.base + OUT + at, word);
                }
                wr(self.base + SEND, n as u32);
                self.until(SENT)?;
                left -= n;
            }
            Ok(())
        })
    }

    /// `buf` from the device at `addr`, after the register address `reg` (up
    /// to three bytes, or none) when it wants one.
    pub fn write_read(&self, addr: u8, reg: &[u8], buf: &mut [u8]) -> Result<(), I2cErr> {
        if reg.len() > 3 || buf.is_empty() {
            return Err(I2cErr::Unsupported);
        }
        // bytes, and for each a bit from 24 on that says it counts
        let known = |b: &[u8]| b.iter().enumerate().fold(0u32, |w, (k, &v)| w | (v as u32) << (8 * k) | 1 << (24 + k));
        wr(self.base + DEVICE, known(&[addr << 1 | reg.is_empty() as u8]));
        wr(self.base + REGISTER, known(reg));
        let pieces = buf.len().div_ceil(PIECE);
        self.transfer(ASKING, || {
            for (k, piece) in buf.chunks_mut(PIECE).enumerate() {
                let kind = if k == 0 { ASKING } else { RECEIVING };
                self.control(KIND | LAST, kind | if k + 1 == pieces { LAST } else { 0 });
                wr(self.base + RECEIVE, piece.len() as u32);
                self.until(RECEIVED)?;
                for (w, bytes) in piece.chunks_mut(4).enumerate() {
                    let word = rd(self.base + IN + 4 * w).to_le_bytes();
                    bytes.copy_from_slice(&word[..bytes.len()]);
                }
            }
            Ok(())
        })
    }

    /// Does anything answer at `addr`?
    pub fn present(&self, addr: u8, reg: &[u8]) -> bool {
        self.write_read(addr, reg, &mut [0]).is_ok()
    }
}
