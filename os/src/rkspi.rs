//! Rockchip SPI controller, master, programmed I/O, and the RK806 PMIC's
//! register access over it (the PMIC that powers the little cores, on SPI2).
//!
//! Sources: drivers/spi/spi-rockchip.c (register map, CTRLR0 fields, SR bits;
//! chip select is the SER bit, set to assert, as rockchip_spi_set_cs does);
//! drivers/mfd/rk8xx-spi.c and U-Boot's rk8xx PMIC code (one command byte:
//! [7] write, [6] CRC, [3:0] payload bytes - 1; then the register address,
//! low byte first, then the data; RK806 identifies as 0x8060 in registers
//! 0x5A/0x5B under the mask 0xFFF0).

use crate::mmio::{rd, wr};
use crate::rk3588 as soc;
use crate::time;

const CTRLR0: usize = 0x00;
const SSIENR: usize = 0x08;
const SER: usize = 0x0C;
const BAUDR: usize = 0x10;
const SR: usize = 0x24;
const TXDR: usize = 0x400;
const RXDR: usize = 0x800;
const SR_BUSY: u32 = 1 << 0;
const SR_TF_FULL: u32 = 1 << 1;
const SR_RF_EMPTY: u32 = 1 << 3;
/// Exactly rockchip_spi_config's word for 8-bit mode 0: DFS 8-bit (bit 0),
/// SCPH = SCPOL = 0, chip select kept low across frames (CSM = 0), one
/// sclk_out cycle from select to clock (SSD = 1, bit 10), EM big (bit 11),
/// MSB first, 8-bit APB transfers (BHT = 1, bit 13), no sample delay,
/// Motorola SPI (FRF = 0), transmit and receive (XFM = 0), master (OPM = 0)
pub const CR0: u32 = (1 << 0) | (1 << 10) | (1 << 11) | (1 << 13);
/// Longest exchange: a command byte, two address bytes, up to 4 data bytes.
pub const MAX_XFER: usize = 8;

#[derive(Clone, Copy)]
pub struct Spi {
    pub base: usize,
}

impl Spi {
    /// Master, mode 0, SCLK = input clock / `div` (even, 2..65534).
    pub fn setup(&self, div: u32) {
        let d = div.clamp(2, 65534) & !1;
        wr(self.base + SSIENR, 0);
        wr(self.base + CTRLR0, CR0);
        wr(self.base + BAUDR, d);
        wr(self.base + SER, 0);
    }

    /// Full duplex: `tx` out while `rx` comes in (same length, at most
    /// MAX_XFER), chip select `cs` held for the whole exchange. False on a
    /// timeout (nothing answered, or the controller stayed busy).
    pub fn xfer(&self, cs: u32, tx: &[u8], rx: &mut [u8]) -> bool {
        if tx.len() != rx.len() || tx.is_empty() || tx.len() > MAX_XFER || cs > 1 {
            return false;
        }
        let b = self.base;
        wr(b + SSIENR, 0); // also empties both FIFOs
        wr(b + CTRLR0, CR0);
        wr(b + SER, 1 << cs);
        wr(b + SSIENR, 1);
        let t0 = time::uptime_ms_raw();
        for &byte in tx {
            while rd(b + SR) & SR_TF_FULL != 0 {
                if time::uptime_ms_raw().saturating_sub(t0) > 5 {
                    self.stop();
                    return false;
                }
            }
            wr(b + TXDR, byte as u32);
        }
        let mut got = 0;
        while got < rx.len() {
            if rd(b + SR) & SR_RF_EMPTY == 0 {
                rx[got] = rd(b + RXDR) as u8;
                got += 1;
            } else if time::uptime_ms_raw().saturating_sub(t0) > 5 {
                break;
            }
        }
        while rd(b + SR) & SR_BUSY != 0 && time::uptime_ms_raw().saturating_sub(t0) <= 5 {}
        self.stop();
        got == rx.len()
    }

    fn stop(&self) {
        wr(self.base + SSIENR, 0);
        wr(self.base + SER, 0);
    }
}

// ---------------------------------------------------------------- RK806
pub const RK806_CMD_WRITE: u8 = 1 << 7;
pub const RK806_CMD_READ: u8 = 0;
pub const RK806_ID_MSB: u16 = 0x5A;
pub const RK806_ID_LSB: u16 = 0x5B;
pub const RK806_ID: u16 = 0x8060;
pub const RK8XX_ID_MSK: u16 = 0xFFF0;

/// The ON voltage register of BUCK n (1..10): RK806_BUCK_ON_VSEL(n) = 0x1A + n - 1.
pub fn buck_on_vsel(n: u32) -> Option<u16> {
    if (1..=10).contains(&n) {
        Some(0x1A + n as u16 - 1)
    } else {
        None
    }
}

/// A BUCK selector as microvolts: 0x00-0x9F 0.5 V + 6.25 mV steps, 0xA0-0xEB
/// 1.5 V + 25 mV steps, 0xEC-0xFF 3.4 V.
pub fn buck_uv(sel: u8) -> u32 {
    let s = sel as u32;
    if s <= 0x9F {
        500_000 + 6_250 * s
    } else if s <= 0xEB {
        1_500_000 + 25_000 * (s - 0xA0)
    } else {
        3_400_000
    }
}

/// The frame for reading `n` bytes from `reg` (followed by n clocking bytes).
pub fn read_frame(reg: u16, n: usize, out: &mut [u8; MAX_XFER]) -> usize {
    *out = [0; MAX_XFER];
    out[0] = RK806_CMD_READ | (n as u8 - 1);
    out[1] = reg as u8;
    out[2] = (reg >> 8) as u8;
    3 + n
}

/// The frame for writing one byte `v` to `reg`.
pub fn write_frame(reg: u16, v: u8, out: &mut [u8; MAX_XFER]) -> usize {
    *out = [0; MAX_XFER];
    out[0] = RK806_CMD_WRITE | 0;
    out[1] = reg as u8;
    out[2] = (reg >> 8) as u8;
    out[3] = v;
    4
}

pub fn read(spi: &Spi, cs: u32, reg: u16) -> Option<u8> {
    let mut tx = [0u8; MAX_XFER];
    let mut rx = [0u8; MAX_XFER];
    let n = read_frame(reg, 1, &mut tx);
    if !spi.xfer(cs, &tx[..n], &mut rx[..n]) {
        return None;
    }
    // the raw exchange, for the log while the bus is being proven
    crate::puts(", rx ");
    for b in rx[..n].iter() {
        crate::put_hex(*b as u64);
        crate::puts(" ");
    }
    Some(rx[3])
}

/// Write, then read back: true only if the register now holds `v`.
pub fn write(spi: &Spi, cs: u32, reg: u16, v: u8) -> bool {
    let mut tx = [0u8; MAX_XFER];
    let mut rx = [0u8; MAX_XFER];
    let n = write_frame(reg, v, &mut tx);
    spi.xfer(cs, &tx[..n], &mut rx[..n]) && read(spi, cs, reg) == Some(v)
}

// ---------------------------------------------------------------- 3-wire buses
/// The bus's pins as GPIO (bank, pin): for a board that ties the chip's
/// data-in and data-out together (a 3-wire, half-duplex SPI: the RK806
/// supports it, and the Orange Pi 5 Plus wires it so). The controller
/// cannot let go of the data wire while the chip answers, so the whole
/// exchange is clocked by hand on the same pins: mode 0, the master drives
/// the command and address, releases the wire, then clocks the answer in.
/// Writes are master-driven throughout. ~250 kHz, well under the chip's
/// 1 MHz. On a 4-wire board the same code works: the answer is read on the
/// data-in pin either way.
#[derive(Clone, Copy)]
pub struct Pins {
    pub cs: (u32, u32),
    pub clk: (u32, u32),
    pub mosi: (u32, u32),
    pub miso: (u32, u32),
}

pub const NO_PINS: Pins = Pins { cs: (0, 0), clk: (0, 0), mosi: (0, 0), miso: (0, 0) };

fn gb(p: (u32, u32)) -> usize {
    soc::gpio_base(p.0)
}

impl Pins {
    /// The four pins as GPIO: select high, clock low (mode 0), data-out low,
    /// data-in an input. The mux changes are journaled like every other.
    pub fn claim(&self) {
        for p in [self.cs, self.clk, self.mosi, self.miso] {
            soc::iomux(p.0, p.1, 0);
        }
        soc::gpio_output(gb(self.cs), self.cs.1);
        soc::gpio_set(gb(self.cs), self.cs.1, true);
        soc::gpio_output(gb(self.clk), self.clk.1);
        soc::gpio_set(gb(self.clk), self.clk.1, false);
        soc::gpio_output(gb(self.mosi), self.mosi.1);
        soc::gpio_set(gb(self.mosi), self.mosi.1, false);
        soc::gpio_input(gb(self.miso), self.miso.1);
        time::delay_us(10);
    }

    fn clock_out(&self, byte: u8) {
        for bit in (0..8).rev() {
            soc::gpio_set(gb(self.mosi), self.mosi.1, (byte >> bit) & 1 != 0);
            time::delay_us(2);
            soc::gpio_set(gb(self.clk), self.clk.1, true);
            time::delay_us(2);
            soc::gpio_set(gb(self.clk), self.clk.1, false);
        }
    }

    fn clock_in(&self) -> u8 {
        let mut v = 0u8;
        for _ in 0..8 {
            time::delay_us(2);
            soc::gpio_set(gb(self.clk), self.clk.1, true);
            time::delay_us(1);
            v = (v << 1) | (soc::gpio_level(gb(self.miso), self.miso.1) & 1) as u8;
            time::delay_us(1);
            soc::gpio_set(gb(self.clk), self.clk.1, false);
        }
        v
    }

    /// `tx` out, the data wire released, `rx.len()` bytes in; select held
    /// for the whole exchange.
    pub fn xfer_half(&self, tx: &[u8], rx: &mut [u8]) {
        soc::gpio_set(gb(self.cs), self.cs.1, false);
        time::delay_us(4);
        for b in tx {
            self.clock_out(*b);
        }
        // let go of the wire: the chip drives it from the next falling edge
        soc::gpio_input(gb(self.mosi), self.mosi.1);
        time::delay_us(4);
        for r in rx.iter_mut() {
            *r = self.clock_in();
        }
        time::delay_us(4);
        soc::gpio_set(gb(self.cs), self.cs.1, true);
        soc::gpio_output(gb(self.mosi), self.mosi.1);
        soc::gpio_set(gb(self.mosi), self.mosi.1, false);
        time::delay_us(10);
    }
}

pub fn read_half(p: &Pins, reg: u16) -> Option<u8> {
    let tx = [RK806_CMD_READ, reg as u8, (reg >> 8) as u8];
    let mut rx = [0u8; 1];
    p.xfer_half(&tx, &mut rx);
    Some(rx[0])
}

/// Write, then read back: true only if the register now holds `v`.
pub fn write_half(p: &Pins, reg: u16, v: u8) -> bool {
    let tx = [RK806_CMD_WRITE, reg as u8, (reg >> 8) as u8, v];
    p.xfer_half(&tx, &mut []);
    read_half(p, reg) == Some(v)
}

/// The chip answers as an RK806 over the hand-clocked bus; the id logged.
pub fn identify_half(p: &Pins) -> bool {
    p.claim();
    let m = read_half(p, RK806_ID_MSB).unwrap_or(0);
    let l = read_half(p, RK806_ID_LSB).unwrap_or(0);
    let id = ((m as u16) << 8) | l as u16;
    crate::puts(", hand-clocked 3-wire read: id ");
    crate::put_hex(id as u64);
    (id & RK8XX_ID_MSK) == RK806_ID
}

/// Either way of reaching the chip.
#[derive(Clone, Copy)]
pub enum Wire {
    Ctrl(Spi, u32),
    Gpio(Pins),
}

pub fn read_w(w: &Wire, reg: u16) -> Option<u8> {
    match w {
        Wire::Ctrl(spi, cs) => read(spi, *cs, reg),
        Wire::Gpio(p) => read_half(p, reg),
    }
}

/// The chip answers as an RK806.
pub fn identify(spi: &Spi, cs: u32) -> bool {
    match (read(spi, cs, RK806_ID_MSB), read(spi, cs, RK806_ID_LSB)) {
        (Some(m), Some(l)) => {
            let id = ((m as u16) << 8) | l as u16;
            crate::puts(", id ");
            crate::put_hex(id as u64);
            crate::puts(" (RK806 is 0x8060)");
            if (id & RK8XX_ID_MSK) == RK806_ID {
                return true;
            }
            probe_variants(spi, cs);
            false
        }
        _ => {
            crate::puts(", id read timed out");
            false
        }
    }
}

/// While the bus is being proven: the same identity read two other ways, for
/// the log only. A frame two data bytes long (a chip that answers a byte
/// late shows up in the fifth byte), and the address bytes the other way
/// round (a chip that wants the high byte first answers 0x80 then 0x60).
fn probe_variants(spi: &Spi, cs: u32) {
    let mut tx = [0u8; MAX_XFER];
    let mut rx = [0u8; MAX_XFER];
    let n = read_frame(RK806_ID_MSB, 2, &mut tx);
    if spi.xfer(cs, &tx[..n], &mut rx[..n]) {
        crate::puts(", 5-byte read of 0x5a:");
        for b in rx[..n].iter() {
            crate::puts(" ");
            crate::put_hex(*b as u64);
        }
    }
    tx = [0; MAX_XFER];
    tx[0] = RK806_CMD_READ;
    tx[1] = (RK806_ID_MSB >> 8) as u8;
    tx[2] = RK806_ID_MSB as u8;
    rx = [0; MAX_XFER];
    if spi.xfer(cs, &tx[..4], &mut rx[..4]) {
        crate::puts(", address bytes swapped:");
        for b in rx[..4].iter() {
            crate::puts(" ");
            crate::put_hex(*b as u64);
        }
    }
}
