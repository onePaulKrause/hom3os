//! HOM3OS's own screen, 800 x 1280, and the panel that may show it.
//!
//! With no panel the screen lives in memory, video port 3 keeps its time by
//! the numbers below, and an HDMI monitor shows it. With a panel plugged in
//! (glass.rs asks for one) the card has to say what panel it is: a text file
//! beside HOM3OS, panel.txt, which the boot loader hands over at every start.
//! No panel's settings are part of this program.
//!
//! The file has one thing a line, and a # starts a remark:
//!
//!     name    maker,model
//!     clock   70000            pixels a second, in thousands
//!     across  800 48 16 32     pixels shown, front porch, sync, back porch
//!     down    1280 16 8 24     the same for its lines
//!     lanes   4
//!     05 78 01 11              the settings, in the order they are sent
//!     15 00 02 35 00
//!
//! A setting is written as in the `panel-init-sequence` of a Rockchip device
//! tree, the form in which panel makers give them out for these boards. Every
//! number of it is hexadecimal: the packet's kind, the milliseconds to wait
//! after it, how many bytes follow, the bytes.

/// HOM3OS's own screen: 62.5 MHz is a 24th of the chip's 1500 MHz PLL, and
/// 865 x 1327 clocks a frame make 54.4 frames a second. Both sync pulses come
/// well before the picture.
pub const PCLK_KHZ: u32 = 62_500;
pub const HACTIVE: u32 = 800;
pub const HFP: u32 = 24;
pub const HSYNC: u32 = 16;
pub const HBP: u32 = 25;
pub const HTOTAL: u32 = HACTIVE + HFP + HSYNC + HBP;
pub const VACTIVE: u32 = 1280;
pub const VFP: u32 = 12;
pub const VSYNC: u32 = 10;
pub const VBP: u32 = 25;
pub const VTOTAL: u32 = VACTIVE + VFP + VSYNC + VBP;

/// The display controller and the port that keeps this screen's time.
pub const VOP2_BASE: usize = 0xFDD9_0000;
pub const VOP2_VP: u32 = 3;

/// Bits a pixel on the link.
pub const BITS: u64 = 24;

/// Milliseconds: from a panel's supply to its reset, in the reset, from there to
/// its first setting, from the picture to "display on", and from that to its
/// light. All of them long: MIPI gives a panel up to 120 ms after a reset.
pub const T_ENABLE_MS: u32 = 30;
pub const T_RESET_ASSERT_MS: u32 = 30;
pub const T_RESET_RELEASE_MS: u32 = 240;
pub const T_PRE_ON_MS: u32 = 160;
pub const T_POST_ON_MS: u32 = 60;

/// Shown, front porch, sync, back porch.
pub type Porches = [u32; 4];

const ROOM: usize = 8192;
/// What the file said. The settings stay as they are written there: kind,
/// wait, count, bytes, one after the other.
struct Panel {
    clock: u32,
    across: Porches,
    down: Porches,
    lanes: u32,
    name: [u8; 40],
    named: usize,
    set: [u8; ROOM],
    used: usize,
}

/// With no panel: the screen's own time.
const NONE: Panel = Panel {
    clock: PCLK_KHZ,
    across: [HACTIVE, HFP, HSYNC, HBP],
    down: [VACTIVE, VFP, VSYNC, VBP],
    lanes: 4,
    name: [0; 40],
    named: 0,
    set: [0; ROOM],
    used: 0,
};
static mut PANEL: Panel = NONE;

fn here() -> &'static Panel {
    unsafe { &*core::ptr::addr_of!(PANEL) }
}

pub fn pclk_khz() -> u32 {
    here().clock
}

pub fn across() -> Porches {
    here().across
}

pub fn down() -> Porches {
    here().down
}

pub fn lanes() -> u32 {
    here().lanes
}

pub fn name() -> &'static str {
    core::str::from_utf8(&here().name[..here().named]).unwrap_or("")
}

/// Every setting in turn: its packet's kind, its bytes, the wait after it.
pub fn settings(mut f: impl FnMut(u8, &[u8], u32)) {
    let mut left = &here().set[..here().used];
    while let [kind, wait, count, more @ ..] = left {
        let (bytes, next) = more.split_at(*count as usize);
        f(*kind, bytes, *wait as u32);
        left = next;
    }
}

/// How many bytes a packet of this kind can carry; none: no kind a panel is
/// set up with.
fn carries(kind: u8) -> Option<core::ops::RangeInclusive<usize>> {
    match kind {
        0x05 => Some(1..=1),
        0x15 => Some(2..=2),
        0x03 => Some(0..=0),
        0x13 => Some(1..=1),
        0x23 => Some(2..=2),
        0x29 | 0x39 => Some(1..=255),
        _ => None,
    }
}

/// The file read, at the start, before anything asks for the panel: how many
/// settings it has, or the line that is wrong and what is wrong with it. A
/// file with a mistake in it describes no panel.
pub fn read(text: &[u8]) -> Result<u32, (u32, &'static str)> {
    let p = unsafe { &mut *core::ptr::addr_of_mut!(PANEL) };
    *p = NONE;
    let r = fill(p, text);
    if r.is_err() {
        *p = NONE;
    }
    r
}

/// Has a panel been described?
pub fn known() -> bool {
    here().used != 0
}

fn fill(p: &mut Panel, text: &[u8]) -> Result<u32, (u32, &'static str)> {
    let text = core::str::from_utf8(text).map_err(|_| (1, "this is not a text file"))?;
    let mut count = 0;
    let mut said = 0; // the words a timing needs, a bit for each one given
    for (n, line) in text.lines().enumerate() {
        let wrong = |why| (n as u32 + 1, why);
        let mut words = line.split('#').next().unwrap_or("").split_whitespace();
        let Some(first) = words.next() else { continue };
        let mut numbers = |out: &mut [u32], why| -> Result<(), (u32, &'static str)> {
            for v in out.iter_mut() {
                *v = words.next().and_then(|w| w.parse().ok()).ok_or(wrong(why))?;
            }
            words.next().map_or(Ok(()), |_| Err(wrong(why)))
        };
        match first {
            "name" => {
                let w = words.next().unwrap_or("").as_bytes();
                p.named = w.len().min(p.name.len());
                p.name[..p.named].copy_from_slice(&w[..p.named]);
            }
            "clock" => {
                numbers(core::slice::from_mut(&mut p.clock), "clock: one number, in thousands of pixels a second")?;
                said |= 1;
            }
            "lanes" => {
                numbers(core::slice::from_mut(&mut p.lanes), "lanes: one number")?;
                said |= 2;
            }
            "across" => {
                numbers(&mut p.across, "across: four numbers, pixels, front porch, sync, back porch")?;
                said |= 4;
            }
            "down" => {
                numbers(&mut p.down, "down: four numbers, lines, front porch, sync, back porch")?;
                said |= 8;
            }
            _ => {
                let from = p.used;
                for w in core::iter::once(first).chain(words) {
                    let b = u8::from_str_radix(w, 16).map_err(|_| wrong("neither a word of this file nor a byte in hexadecimal"))?;
                    *p.set.get_mut(p.used).ok_or(wrong("more settings than there is room for"))? = b;
                    p.used += 1;
                }
                match &p.set[from..p.used] {
                    [kind, _, n, bytes @ ..] if *n as usize == bytes.len() && carries(*kind).is_some_and(|c| c.contains(&bytes.len())) => count += 1,
                    [kind, _, n, bytes @ ..] if *n as usize == bytes.len() && carries(*kind).is_some() => return Err(wrong("a packet of this kind carries another number of bytes")),
                    [_, _, n, bytes @ ..] if *n as usize == bytes.len() => return Err(wrong("no kind of packet a panel is set up with (05, 15, 39, 03, 13, 23, 29)")),
                    _ => return Err(wrong("a setting: its kind, its wait, how many bytes follow, and as many bytes")),
                }
            }
        }
    }
    let sum = |a: &Porches| a.iter().fold(0u32, |s, &v| s.saturating_add(v));
    let fits = |a: &Porches| a.iter().all(|&v| v > 0) && sum(a) < 4096;
    if p.across[0] != HACTIVE || p.down[0] != VACTIVE {
        Err((0, "HOM3OS's screen is 800 x 1280: it drives no panel of another size yet"))
    } else if !fits(&p.across) || !fits(&p.down) {
        Err((0, "across, down: every number is above 0, and the four together under 4096"))
    } else if !(1..=4).contains(&p.lanes) {
        Err((0, "lanes: 1 to 4"))
    } else if !(10_000..=300_000).contains(&p.clock) {
        Err((0, "clock: 10000 to 300000, in thousands of pixels a second"))
    } else if count == 0 {
        Err((0, "panel.txt describes none (it has no settings)"))
    } else if said != 15 {
        Err((0, "panel.txt has settings, but not all of clock, across, down and lanes"))
    } else {
        Ok(count)
    }
}
