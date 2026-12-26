//! A panel that may or may not be plugged in. Nothing says so by itself, and
//! the panel cannot be asked before it is set up. Its touch controller can: it
//! answers a tenth of a second after its supply comes on. Asked at every start,
//! before the display, and a second time when it was silent: a controller slow
//! to wake must not leave its owner without a panel.
//!
//! With no answer the panel's lines go low again and the monitor is the
//! screen. The start menu can decide it too: `hom3os.panel=on` takes a panel as
//! there whatever its touch side says, `hom3os.panel=off` does not look.

use crate::board::{self, Panel, Touch};
use crate::i2c::{self, I2cErr};
use crate::rk3588 as soc;
use crate::{panel, put_dec, puts, time, touch};

/// The panel's supply on, its touch controller woken and asked.
fn ask(p: &Panel, t: &Touch) -> Result<(), I2cErr> {
    soc::gpio_clocks();
    for (base, pin) in [p.enable, p.reset] {
        soc::gpio_set(base, pin, false);
        soc::gpio_output(base, pin);
        if let Some(bank) = (0..5).find(|&b| soc::gpio_base(b) == base) {
            soc::iomux(bank, pin, 0);
        }
    }
    power(p, true);
    let bus = i2c::up(&t.bus);
    soc::iomux(t.bank, t.rst.1, 0);
    soc::iomux(t.bank, t.int.1, 0);
    touch::reset(t.rst, t.int);
    let mut r = touch::probe(&bus).map(|_| ());
    if r.is_err() {
        time::delay_ms(200);
        touch::reset(t.rst, t.int);
        r = touch::probe(&bus).map(|_| ());
    }
    if r.is_err() {
        soc::gpio_set(t.rst.0, t.rst.1, false);
        power(p, false);
    }
    r
}

fn power(p: &Panel, on: bool) {
    soc::gpio_set(p.enable.0, p.enable.1, on);
    if on {
        time::delay_ms(panel::T_ENABLE_MS as u64);
    }
}

/// `text`: the card's panel.txt, as the boot loader handed it over. `word`:
/// what the start menu says, if anything.
pub fn look(text: Option<&[u8]>, word: Option<bool>) {
    let (p, t) = match (board::PANEL, board::TOUCH) {
        (Some(p), Some(t)) => (p, t),
        _ => return,
    };
    let known = match text.map(panel::read) {
        Some(Ok(_)) if word == Some(false) => Err((0, "not looked for: hom3os.panel=off")),
        Some(r) => r,
        None => Err((0, "none is described on this card (panel.txt)")),
    };
    puts("    panel: ");
    match known {
        Err((line, why)) => {
            if line != 0 {
                puts("panel.txt, line ");
                put_dec(line);
                puts(": ");
            }
            puts(why);
            board::own_panel(false, false);
        }
        Ok(settings) => {
            let there = ask(&p, &t);
            match there {
                Ok(()) => puts("one is plugged in (its touch controller answers): "),
                Err(e) => {
                    puts("no touch controller answers on its bus (");
                    puts(e.as_str());
                    puts(if word == Some(true) { "), and hom3os.panel=on: " } else { "): none is plugged in" });
                }
            }
            let there = (there.is_ok() || word == Some(true), there.is_ok());
            if there.0 {
                puts(panel::name());
                puts(", ");
                put_dec(settings);
                puts(" settings from panel.txt");
            }
            board::own_panel(there.0, there.1);
        }
    }
    puts(if board::panel().is_some() { "\n" } else { ". The HDMI monitor is the screen\n" });
}

/// `panel on` at the prompt: a panel whose touch side is silent. True: it
/// counts as there from now on, and the display can be brought up on it.
pub fn by_hand() -> bool {
    if board::panel().is_some() || !panel::known() {
        return false;
    }
    board::own_panel(true, false);
    true
}
