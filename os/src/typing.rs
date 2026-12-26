//! What is typed at the prompt stays whole while a program writes its log to
//! the same console. The app writes a line for every page it serves, one a
//! second while its sky waits behind the lock. A program's line goes above
//! what is being typed: the typed text is taken off the terminal's last line, the program's line
//! written there, and the prompt with the typed text put back under it.
//! Backspace shows as well.
//!
//! The line itself is repl.rs's; here is only what the terminal shows of it.
//! With nothing typed a program's bytes go out exactly as they came. Both
//! sides run under the kernel lock: a program's write never lands inside an
//! echo.

use crate::repl::{Action, Repl, LINE};
use crate::{cpu, gic, putb, ui};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The typed text as the terminal should show it.
static mut TEXT: [u8; LINE] = [0; LINE];
static N: AtomicUsize = AtomicUsize::new(0);
/// The terminal's last line is a program's, and not finished.
static MID: AtomicBool = AtomicBool::new(false);

fn whole<T>(f: impl FnOnce() -> T) -> T {
    if cpu::smp() {
        gic::critical(f)
    } else {
        f()
    }
}

/// The prompt and the typed text.
fn show() {
    putb(b'>');
    putb(b' ');
    for k in 0..N.load(Ordering::Relaxed).min(LINE) {
        putb(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(TEXT[k])) });
    }
}

/// One byte typed (main.rs, from the console or the keyboard on TERM): into
/// the line, and the terminal shows the line as it then reads. The action
/// when it ends one.
pub fn byte(r: &mut Repl, b: u8) -> Option<Action> {
    whole(|| {
        if MID.swap(false, Ordering::Relaxed) {
            // a program stopped in the middle of a line: what is typed goes on below it
            putb(b'\r');
            putb(b'\n');
            show();
        }
        let had = r.typed().len();
        let act = r.feed(b);
        let now = r.typed();
        match b {
            b'\r' | b'\n' => {
                putb(b'\r');
                putb(b'\n');
            }
            _ if now.len() > had => putb(b),
            _ if now.len() < had => {
                for c in [0x08, b' ', 0x08] {
                    putb(c);
                }
            }
            _ => {}
        }
        for (k, &c) in now.iter().enumerate() {
            unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(TEXT[k]), c) };
        }
        N.store(now.len(), Ordering::Relaxed);
        act
    })
}

/// A program's bytes for the console (syscall.rs).
pub fn program(buf: &[u8]) {
    whole(|| {
        let last = match buf.last() {
            Some(&b) => b,
            None => return,
        };
        let typed = N.load(Ordering::Relaxed) > 0;
        if typed && !MID.load(Ordering::Relaxed) {
            // to the line's start, and what stands on it cleared
            for &c in b"\r\x1b[K" {
                putb(c);
            }
            ui::log_line_off();
        }
        for &b in buf {
            if b == b'\n' {
                putb(b'\r');
            }
            putb(b);
        }
        MID.store(last != b'\n', Ordering::Relaxed);
        if typed && last == b'\n' {
            show();
        }
    })
}
