//! The display controller (VOP2, 0xfdd90000). It has four video ports, each
//! sending one picture to one output, and eight windows, each reading one
//! picture from memory. HOM3OS uses at most two of each: port 3 with window
//! Esmart3 keeps its own 800 x 1280 screen running, and the port of the HDMI
//! output in use with window Esmart0 shows that screen, or a program's own
//! picture, on the monitor.
//!
//! The registers of ports and windows are held back: what is written takes
//! effect at the next frame after `cfg_done`, and until then a read gives the
//! value still in use. So each such register is put together from one read
//! and written once.
//!
//! Where the facts come from: Linux's display driver for this chip, for the
//! places and bits of its registers, and the registers of a running board
//! (October 2026). The code is HOM3's own.

use crate::calc::VpRegs;
use crate::mmio::{poll_us, rd, rmw, show, wr};
use crate::time;

/// What an RK3588's says in its version register.
pub const VERSION_RK3588: u32 = 0x4017_6786;

// ---- the controller's own registers ----------------------------------------------------
const COMMIT: usize = 0x000; // bit 15 all, bit n port n, bit 16+n lets bit n be written
const VERSION: usize = 0x004;
const GATING: usize = 0x008; // bit 31: clocks stopped by itself when idle
const OUTPUTS: usize = 0x028; // which outputs are fed, and by which port
const OUTPUT_CLOCKS: usize = 0x02C;
const OUTPUT_SIGNS: usize = 0x030; // bit 28: the three words above act at once
const WINDOW_POWER: usize = 0x034; // bits 0-3 the clusters, bit 7 the Esmarts: 1 = off
const LINE_MARK: usize = 0x070; // per port
const BUS_IRQ: [usize; 2] = [0x080, 0x090]; // on, clear, seen, raw
const PORT_IRQ: usize = 0x0A0; // per port, 0x10 apart: on, clear, seen, raw
const BUS_ERROR: u32 = 1 << 1;
const FRAME_START: u32 = 1 << 0;
const STARVED: u32 = 1 << 4; // a frame's pixels were not there in time

// ---- mixing: which window on which port, and in what order --------------------------------
const MIX: usize = 0x600; // bits 31:30 whose frame latches the order, 28 at once, n port n in YUV
const ORDER: usize = 0x604; // eight windows, four bits each, the lowest first
const OWNERS: usize = 0x608; // [15:0] each port's last layer (8 none), above: two bits a window, its port
const BACKDROP: usize = 0x6E0; // per port: its delay in [31:24]
const CLUSTER_DELAY: usize = 0x6F0;
const ESMART_DELAY: usize = 0x6F8;

// ---- a video port, 0xC00 + 0x100 each -------------------------------------------------------
const PORT: usize = 0xC00;
const P_CONTROL: usize = 0x00; // bit 31 asleep, bit 16 dither to eight bits, [3:0] the output's format
const P_MIPI: usize = 0x04;
const P_CLOCKS: usize = 0x0C; // [1:0] pixels a clock inside, [3:2] at the output, as powers of two
const P_BACKGROUND: usize = 0x2C; // ten bits a colour
const P_EARLY: usize = 0x30;
const P_SHOWN: usize = 0x34; // and 0x38: the picture after scaling, across and down
const P_SCALE: usize = 0x3C; // 4096 = as it is
const P_SCALE_ON: usize = 0x40;
const P_TIMES: usize = 0x48; // four words: total and sync, visible from and to; across, then down

// ---- a window -----------------------------------------------------------------------------------
const W_COLOURS: usize = 0x00; // [3:0] conversion between RGB and YUV
const W_FETCH: usize = 0x04; // [8:4] and [16:12] its two bus numbers, 31 upside down
const W_BUS: usize = 0x08; // bit 1: which of the two buses
const W_CONTROL: usize = 0x10; // 0 on, [5:1] format, 8 and 9 every 2nd / 4th line, 12 dither, 14 and 16 swaps
const W_ADDRESS: usize = 0x14;
const W_LINE: usize = 0x1C; // [15:0] words from one line to the next
const W_READS: usize = 0x20; // height and width in memory, less one
const W_SHOWS: usize = 0x24; // the same on the screen
const W_AT: usize = 0x28; // y and x
const W_SCALING: usize = 0x30; // two bits each: across mode, filter, down mode, filter
const W_FACTOR: usize = 0x34;
const W_KEY: usize = 0xD0; // bit 31: one colour left out

/// One of the windows, with its numbers in the shared words.
pub struct Win {
    name: &'static str,
    base: usize,
    /// its number in ORDER
    id: u32,
    /// its two bits in OWNERS, its byte in ESMART_DELAY
    owner_at: u32,
    delay_at: u32,
    /// the bus it reads by, and its two numbers there
    bus: u32,
    reads_as: (u32, u32),
}

pub const ESMART0: Win = Win { name: "Esmart0", base: 0x1800, id: 2, owner_at: 24, delay_at: 0, bus: 0, reads_as: (0x0A, 0x0B) };
pub const ESMART3: Win = Win { name: "Esmart3", base: 0x1E00, id: 7, owner_at: 30, delay_at: 24, bus: 1, reads_as: (0x0C, 0x0D) };
/// An Esmart's place in the pipeline, in pixel clocks.
const ESMART_LEAD: u32 = 23;
/// The background's lead on ports 0 and 3.
pub const VP0_BG_DLY: u32 = 54;
pub const VP3_BG_DLY: u32 = 52;
/// The eight windows' numbers, the four clusters' first.
const EVERY_WINDOW: [u32; 8] = [0, 1, 4, 5, 2, 3, 6, 7];

/// The format an HDMI output takes: ten bits a colour, untouched.
pub const OUT_MODE_AAAA: u32 = 15;

/// 0xRRGGBB with ten bits a colour, as a port's background wants it.
pub fn bg10(rgb: u32) -> u32 {
    [16, 8, 0].iter().fold(0, |w, &at| {
        let c = rgb >> at & 0xFF;
        w << 10 | c << 2 | c >> 6
    })
}

/// Two numbers in one word.
const fn pair(high: u32, low: u32) -> u32 {
    high << 16 | low
}

/// Eight window numbers as ORDER takes them, the lowest layer first.
fn stacked(ids: &[u32; 8]) -> u32 {
    ids.iter().rev().fold(0, |w, &id| w << 4 | id)
}

pub struct Vop {
    pub base: usize,
    pub vp: usize,
}

impl Vop {
    fn port(&self, reg: usize) -> usize {
        self.base + PORT + 0x100 * self.vp + reg
    }

    /// One of this port's four interrupt words.
    fn irq(&self, word: usize) -> usize {
        self.base + PORT_IRQ + 0x10 * self.vp + 4 * word
    }

    fn happened(&self, what: u32) -> bool {
        rd(self.irq(3)) & what != 0
    }

    fn forget(&self, what: u32) {
        wr(self.irq(1), pair(what, what));
    }

    pub fn version(&self) -> u32 {
        rd(self.base + VERSION)
    }

    /// The controller awake: every window's power on, commits allowed, its
    /// clocks kept running, bus errors noted. Returns the order and the
    /// owners found, and the power word.
    pub fn enable(&self) -> (u32, u32, u32) {
        rmw(self.base + WINDOW_POWER, 0b1000_1111, 0);
        time::delay_ms(1);
        let found = (rd(self.base + ORDER), rd(self.base + OWNERS));
        wr(self.base + COMMIT, 1 << 15);
        rmw(self.base + GATING, 1 << 31, 0);
        for irq in BUS_IRQ {
            wr(self.base + irq + 4, pair(BUS_ERROR, BUS_ERROR));
            wr(self.base + irq, pair(BUS_ERROR, BUS_ERROR));
        }
        (found.0, found.1, rd(self.base + WINDOW_POWER))
    }

    // ---- commits and frames --------------------------------------------------------------
    /// What was written for this port and its windows takes effect with the
    /// next frame.
    pub fn cfg_done(&self) {
        if crate::board::VM {
            return crate::virt::commit();
        }
        rmw(self.base + COMMIT, 0, 1 << 15 | pair(1 << self.vp, 1 << self.vp));
    }

    /// Has the last commit taken effect?
    pub fn cfg_latched(&self) -> bool {
        if crate::board::VM {
            return crate::virt::taken();
        }
        rd(self.base + COMMIT) & 1 << self.vp == 0
    }

    pub fn wait_cfg_done(&self, us: u64) -> bool {
        poll_us(us, || self.cfg_latched())
    }

    /// A frame starts within `us`.
    pub fn frames_running(&self, us: u64) -> bool {
        self.forget(FRAME_START);
        poll_us(us, || self.happened(FRAME_START))
    }

    /// The frames that really start, counted for `ms`: thousandths of a hertz.
    pub fn frame_rate_mhz(&self, ms: u64) -> u32 {
        let t0 = time::cntpct();
        let stop = time::Deadline::after_us(ms * 1000);
        let mut frames = 0u64;
        self.forget(FRAME_START);
        while !stop.expired() {
            if self.happened(FRAME_START) {
                self.forget(FRAME_START);
                frames += 1;
            }
        }
        (frames * 1_000_000_000 / time::us_since(t0).max(1)) as u32
    }

    /// Pixels came too late for this port's output at some time.
    pub fn underflow_seen(&self) -> bool {
        self.happened(STARVED)
    }

    /// Every interrupt off and forgotten, the controller's and all ports'.
    pub fn irqs_off(&self) {
        for irq in BUS_IRQ.into_iter().chain((0..4).map(|n| PORT_IRQ + 0x10 * n)) {
            wr(self.base + irq, pair(0xFFFF, 0));
            wr(self.base + irq + 4, pair(0xFFFF, 0xFFFF));
        }
    }

    // ---- a port and its output --------------------------------------------------------------
    /// The three words that join outputs and ports: of the first two the bits
    /// `.0` become `.1`; all three act at once. Returns this port's clocks and
    /// the three words, as written.
    fn feed(&self, clocks: u32, outputs: (u32, u32), dividers: (u32, u32)) -> (u32, u32, u32, u32) {
        let change = |reg: usize, (clear, set): (u32, u32)| {
            let v = rd(self.base + reg) & !clear | set;
            wr(self.base + reg, v);
            v
        };
        wr(self.port(P_CLOCKS), clocks);
        (clocks, change(OUTPUTS, outputs), change(OUTPUT_CLOCKS, dividers), change(OUTPUT_SIGNS, (0, 1 << 28)))
    }

    /// This port to a MIPI link: four pixels a clock inside and at the link.
    pub fn intf_mux_mipi(&self, link: u32, _pixel_hz: u64) -> (u32, u32, u32, u32) {
        let (on, from, dividers) = match (link, self.vp) {
            (0, vp) => (1 << 6, (1 << 20, ((vp & 1) as u32) << 20), 0b11 << 24), // port 2, or 1 / 3
            (_, 1) => (1 << 7, (0b11 << 21, 3 << 21), 0b11 << 26),
            (_, 3) => (1 << 7, (0b11 << 21, 1 << 21), 0b11 << 26),
            _ => (1 << 7, (0b11 << 21, 0), 0b11 << 26),
        };
        self.feed(0b1010, (from.0, on | from.1), (dividers, 0))
    }

    /// This port to an HDMI output, which is clocked at a half and a quarter
    /// of the pixel clock. The signs of the syncs (`true`: low) and the choice
    /// between HDMI and the eDP that shares the physical layer are in the
    /// general register files.
    pub fn intf_mux_hdmi(&self, output: u8, nhsync: bool, nvsync: bool) -> (u32, u32, u32, u32) {
        let second = (output != 0) as u32;
        let (on, from, dividers) = (1 << (3 + 2 * second), 16 + 2 * second, 16 + 4 * second);
        let words = self.feed(
            0b10,
            (0b11 << from, on | (self.vp as u32) << from),
            (0b111 << dividers, 0b110 << dividers), // [1:0] by 4, bit 2 by 2
        );
        let hdmi = 1 << (1 + 3 * second);
        wr(0xFD5A_4000 + 0x08, pair(hdmi, hdmi));
        let signs = 5 + 2 * second;
        wr(0xFD5A_8000, pair(0b11 << signs, (nhsync as u32 | (nvsync as u32) << 1) << signs));
        words
    }

    /// The port runs at this timing over a plain background, ready for a
    /// panel's eight bits a colour.
    pub fn vp_enable(&self, t: &VpRegs, background: u32) -> u32 {
        self.vp_enable_out(t, background, 1 << 16)
    }

    /// The same with the control word given (`OUT_MODE_AAAA` for HDMI).
    pub fn vp_enable_out(&self, t: &VpRegs, background: u32, control: u32) -> u32 {
        self.forget(STARVED);
        wr(self.irq(0), pair(STARVED, STARVED));
        let times = [pair(t.x.total, t.x.sync), pair(t.x.from, t.x.to), pair(t.y.total, t.y.sync), pair(t.y.from, t.y.to)];
        for (k, w) in times.into_iter().enumerate() {
            wr(self.port(P_TIMES + 4 * k), w);
        }
        wr(self.base + LINE_MARK + 4 * self.vp, pair(t.y.to, t.y.to));
        wr(self.port(P_MIPI), 0);
        // the background starts `lead` clocks early, so that everything
        // meets at the first pixel; nothing is scaled on the way out
        wr(self.base + BACKDROP + 4 * self.vp, t.lead << 24);
        wr(self.port(P_EARLY), pair(t.lead + (t.x.to - t.x.from) / 2 - 1, t.x.sync));
        wr(self.port(P_SHOWN), times[1]);
        wr(self.port(P_SHOWN + 4), times[3]);
        wr(self.port(P_SCALE), pair(1 << 12, 1 << 12));
        wr(self.port(P_SCALE_ON), 0);
        self.set_bg(background);
        self.cfg_done();
        wr(self.port(P_CONTROL), control);
        control
    }

    /// The port asleep (at the next commit).
    pub fn vp_standby(&self) {
        wr(self.port(P_CONTROL), 1 << 31);
    }

    pub fn set_bg(&self, background: u32) {
        wr(self.port(P_BACKGROUND), background);
    }

    // ---- windows ----------------------------------------------------------------------------------
    /// One window, on this port and lowest there; no other port has any.
    /// `order` and `owners` are the words found (`enable`). Returns the two
    /// now, whether the owners took effect, and whether the order found named
    /// every window once.
    pub fn setup_overlay(&self, win: &Win, order: u32, owners: u32) -> (u32, u32, bool, bool) {
        let mut ids: [u32; 8] = core::array::from_fn(|k| order >> (4 * k) & 0xF);
        let sound = (0..8).all(|id| ids.contains(&id));
        if !sound {
            ids = EVERY_WINDOW;
        }
        // to the bottom: it changes places with the one there; an order made
        // anew keeps the others as they come
        let at = ids.iter().position(|&id| id == win.id).unwrap_or(0);
        if sound {
            ids.swap(0, at);
        } else {
            ids[..=at].rotate_right(1);
        }
        let new_order = stacked(&ids);
        let layers = (0..4).fold(0, |w, n| w | if n == self.vp || n == 3 { 7 } else { 8 } << (4 * n));
        let new_owners = owners & !(0xFFFF | 0b11 << win.owner_at) | layers | (self.vp as u32) << win.owner_at;
        // whose frame the order waits for, when there is something new
        let news = new_order != order || new_owners != owners;
        rmw(self.base + MIX, 0b11 << 30 | 1 << 28 | 1 << self.vp, if news { (self.vp as u32) << 30 } else { 0 });
        let mut taken = true;
        if new_owners != owners {
            wr(self.base + OWNERS, new_owners);
            self.cfg_done();
            taken = poll_us(50_000, || rd(self.base + OWNERS) == new_owners);
        }
        wr(self.base + ORDER, new_order);
        wr(self.base + CLUSTER_DELAY, 0);
        wr(self.base + ESMART_DELAY, ESMART_LEAD << win.delay_at);
        (new_order, new_owners, taken, sound)
    }

    /// Two ports at work: `mine`, lowest, on HDMI's port `hvp`; `ui` and all
    /// the others on port 3. At once: it moves a window that is showing.
    pub fn setup_overlay_dual(&self, mine: &Win, hvp: u32, ui: &Win, owners: u32) -> (u32, u32) {
        let mut ids = [mine.id, ui.id, 0, 0, 0, 0, 0, 0];
        for (k, id) in EVERY_WINDOW.into_iter().filter(|&id| id != mine.id && id != ui.id).enumerate() {
            ids[2 + k] = id;
        }
        let order = stacked(&ids);
        let layers = 0x7888 & !(0xF << (4 * hvp)); // layer 0 is HDMI's, up to 7 port 3's
        let owners = owners & !(0xFFFF | 0b11 << mine.owner_at | 0b11 << ui.owner_at) | layers | hvp << mine.owner_at | 3 << ui.owner_at;
        rmw(self.base + MIX, 0b1011, 1 << 28);
        wr(self.base + OWNERS, owners);
        wr(self.base + ORDER, order);
        wr(self.base + ESMART_DELAY, ESMART_LEAD << mine.delay_at | ESMART_LEAD << ui.delay_at);
        (order, owners)
    }

    pub fn port_sel(&self) -> u32 {
        rd(self.base + OWNERS)
    }

    /// Another buffer for a window (at the next commit).
    pub fn set_addr(&self, win: &Win, addr: u32) {
        if crate::board::VM {
            // (the one window a virtual machine's monitor has)
            if win.id == ESMART0.id {
                crate::virt::picture(addr as usize);
            }
            return;
        }
        wr(self.base + win.base + W_ADDRESS, addr);
    }

    pub fn window_disable(&self, win: &Win) {
        rmw(self.base + win.base + W_CONTROL, 1, 0);
    }

    /// A picture shown as it is, from the top left corner.
    pub fn window_update(&self, win: &Win, fb: u32, w: u32, h: u32, pitch: u32) {
        self.window_scaled(win, fb, w, h, pitch, 0, 0, w, h);
    }

    /// A picture of `sw` x `sh` pixels (four bytes each, `pitch` bytes a line)
    /// shown at (x, y) as `dw` x `dh`. Going down across, `dw` is even.
    pub fn window_scaled(&self, win: &Win, fb: u32, sw: u32, sh: u32, pitch: u32, x: u32, y: u32, dw: u32, dh: u32) {
        if crate::board::VM {
            if win.id == ESMART0.id {
                crate::virt::window(fb as usize, sw as usize, sh as usize, pitch as usize, x as usize, y as usize, dw as usize, dh as usize);
            }
            return;
        }
        let w = self.base + win.base;
        rmw(w + W_BUS, 1 << 1, win.bus << 1);
        rmw(w + W_FETCH, 1 << 31 | 0x1F << 12 | 0x1F << 4, win.reads_as.1 << 12 | win.reads_as.0 << 4);
        rmw(w + W_COLOURS, 0xF, 0);
        rmw(w + W_LINE, 0xFFFF, pitch.div_ceil(4) & 0xFFFF);
        wr(w + W_ADDRESS, fb);
        // much smaller down: every second or fourth line is read
        let skip = if sh >= 4 * dh { 2 } else { (sh >= 2 * dh) as u32 };
        let lines = sh >> skip;
        let (ax, ay) = (Scaling::of(sw, dw), Scaling::of(lines, dh));
        wr(w + W_FACTOR, pair(ay.step, ax.step));
        // the filters: across, bicubic going up and bilinear else; down, bilinear
        let across = if ax.mode == UP { 2 } else { 1 };
        rmw(w + W_SCALING, 0xFF, ax.mode | across << 2 | ay.mode << 4 | 1 << 6);
        rmw(w + W_KEY, 1 << 31, 0);
        wr(w + W_READS, pair(sh - 1, sw - 1));
        wr(w + W_SHOWS, pair(dh - 1, dw - 1));
        wr(w + W_AT, pair(y, x));
        // on: eight bits a colour in the usual order, no dither, no swaps
        let how = [0, 1 << 8, 1 << 9][skip as usize];
        rmw(w + W_CONTROL, 1 << 16 | 1 << 14 | 1 << 12 | 0b11 << 8 | 0x1F << 1, how | 1);
    }

    // ---- said -------------------------------------------------------------------------------------
    pub fn dump_sys(&self) {
        show("VOP commit", self.base + COMMIT);
        show("VOP window power", self.base + WINDOW_POWER);
        show("VOP outputs", self.base + OUTPUTS);
        show("VOP output clocks", self.base + OUTPUT_CLOCKS);
        show("VOP output signs", self.base + OUTPUT_SIGNS);
        show("VOP bus errors", self.base + BUS_IRQ[0] + 8);
        show("VOP mixing", self.base + MIX);
        show("VOP window order", self.base + ORDER);
        show("VOP window owners", self.base + OWNERS);
    }

    pub fn dump_vp(&self) {
        show("VP control", self.port(P_CONTROL));
        show("VP clocks", self.port(P_CLOCKS));
        show("VP background", self.port(P_BACKGROUND));
        for (k, name) in ["VP across, total and sync", "VP across, visible", "VP down, total and sync", "VP down, visible"].into_iter().enumerate() {
            show(name, self.port(P_TIMES + 4 * k));
        }
        show("VP events", self.irq(3));
    }

    pub fn dump_win(&self, win: &Win) {
        crate::puts("    [");
        crate::puts(win.name);
        crate::puts("]\n");
        let w = self.base + win.base;
        show("WIN control", w + W_CONTROL);
        show("WIN address", w + W_ADDRESS);
        show("WIN line", w + W_LINE);
        show("WIN reads", w + W_READS);
        show("WIN shows", w + W_SHOWS);
    }
}

/// One direction's scaling.
struct Scaling {
    mode: u32,
    step: u32,
}
const UP: u32 = 1;
const DOWN: u32 = 2;

impl Scaling {
    /// From `src` to `dst` pixels: how far the source moves on for each pixel
    /// shown, from the first to the last of both, just under the exact value
    /// so the last one is never passed. In 65536ths going up, in 4096ths
    /// going down.
    fn of(src: u32, dst: u32) -> Scaling {
        if src == dst {
            return Scaling { mode: 0, step: 0 };
        }
        let (mode, one) = if src < dst { (UP, 1u64 << 16) } else { (DOWN, 1 << 12) };
        let step = match (src, dst) {
            (_, 0 | 1) => 0xFFFF,
            (0 | 1, _) => 0,
            _ => (((src - 1) as u64 * one - 1) / (dst - 1) as u64).min(0xFFFF) as u32,
        };
        Scaling { mode, step }
    }
}
