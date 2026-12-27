//! HOM3OS's own screens: the themes, one screen for each tab, an on-screen
//! keyboard and the PIN pad, in the proportional fonts. Every screen is a
//! function of (state, node info); touch goes through the hit regions the last
//! drawing produced. A screen offers nothing that is not there: a part the
//! board or the card does not have is said to be absent.

use crate::draw::{self, Canvas, Rect};
use crate::font;

#[derive(Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    pub bg: u32,
    pub panel: u32,
    pub text: u32,
    pub dim: u32,
    pub accent: u32,
    pub warn: u32,
}

/// The app's own five themes (app/static/style.css, hom3_gamer.css,
/// hom3_celestial.css), in the app's order; the device follows whichever one
/// HOM3 Settings > Appearance holds (data/ui_prefs.json). bg/panel/text/dim/
/// accent/warn are the app's --bg / --bg-raised / --ink / --ink-dim /
/// --accent / --bad (gamer and celestial: their void/carbon/text/dim/neon or
/// sun/blood or warn tokens).
pub const THEMES: [Theme; 5] = [
    Theme { name: "Cyber", bg: 0x000B_0E0C, panel: 0x0012_1714, text: 0x00D7_E6DD, dim: 0x006F_8479, accent: 0x005C_FFB3, warn: 0x00FF_5C7A },
    Theme { name: "Corporate", bg: 0x00F3_F7FB, panel: 0x00FF_FFFF, text: 0x0016_324F, dim: 0x005A_7392, accent: 0x001F_6FD6, warn: 0x00C5_3049 },
    Theme { name: "Nautical", bg: 0x0007_1523, panel: 0x000C_2236, text: 0x00DC_EBF5, dim: 0x007F_9DB3, accent: 0x00D9_A441, warn: 0x00FF_6B6B },
    Theme { name: "Gamer", bg: 0x0007_030A, panel: 0x0012_0609, text: 0x00F2_E9EC, dim: 0x00B3_919C, accent: 0x00FF_2B4A, warn: 0x00FF_B020 },
    Theme { name: "Celestial", bg: 0x0005_0D1F, panel: 0x000C_1A34, text: 0x00E8_F0FA, dim: 0x008A_A3C0, accent: 0x00F5_C542, warn: 0x00FF_B020 },
];

/// Facts the screens display; filled by the main loop each repaint.
#[derive(Clone, Copy)]
pub struct Info {
    pub uptime_s: u64,
    pub el: u64,
    pub mmu_on: bool,
    pub threads_on: bool,
    pub ticks: u64,
    pub panel: (usize, usize),
    pub hdmi: Option<(usize, usize)>,
    pub touch_ok: bool,
    pub audio_ok: bool,
    pub last_tap: Option<(u32, u32)>,
    pub card_blocks: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Key {
    None,
    Char(u8),
    Backspace,
    Enter,
    Space,
    Shift,
    /// the touch keyboard's symbol layer
    Sym,
    Clear,
    Theme,
    PgUp,
    PgDn,
    Restart,
    Shutdown,
    /// BOOT > Mobile (GNOME): HOM3 Linux as the whole machine, GNOME (two taps)
    Linux,
    /// BOOT > Desktop (KDE Plasma): HOM3 Linux as the whole machine, KDE Plasma (two taps)
    LinuxKde,
    /// BOOT: the whole machine's HOM3 Linux on the monitor alone (two taps)
    LinuxMonitor,
    /// BOOT: HOM3 Linux's desktop in its window and on the monitor alone (GNOME / KDE Plasma)
    Desktop,
    /// BOOT, HOM3 Linux running: USB device N (as `vm usb` numbers them) changes hands
    Usb(u8),
    /// BOOT: two or four CPUs for HOM3 Linux's next start in its window
    Cpus,
    /// BOOT: HOM3 Linux inside HOM3OS, its console (TERM): start it, or show it
    Vm,
    /// BOOT: HOM3 Linux inside HOM3OS in its own screen: start it, or show it
    VmWindow,
    /// BOOT: end HOM3 Linux inside HOM3OS (two taps)
    VmStop,
    /// BOOT: the monitor shows the panel's view or the app's page
    Monitor,
    /// SYS > Storage: the sticks' files (read-only)
    Files,
    FilesBack,
    FileRow(u8),
    /// the next page (true) or the previous one (false)
    FilesMore(bool),
    /// SYS > Background: the sticks' files, to pick a JPEG picture from
    Background,
    /// SYS > Background, the original: the user's own picture taken away (two taps)
    BackgroundOriginal,
    /// a JPEG picture open in the files view: it becomes the background
    FileBackground,
    /// BOOT > HOM3OS and the stick: its view opens and checks the stick
    Stick,
    /// in that view: update HOM3OS from the stick (two taps)
    StickUpdate,
    /// in that view: back up your files to the stick (two taps)
    StickBackup,
    /// in that view: back to BOOT's cards
    StickBack,
}

#[derive(Clone, Copy, PartialEq)]
pub enum PinState {
    Unset,
    Confirm,
    Locked,
    Unlocked,
    Wrong,
}

pub enum Action {
    None,
    Repaint,
    Tab(usize),
    /// a command line typed on the on-screen keyboard (bytes, length)
    Command([u8; 64], usize),
    /// a new PIN was set and confirmed: persist it
    PinSet([u8; 6]),
    /// an unlock attempt: the caller verifies (vault or session) and sets pin_state
    PinTry([u8; 6]),
    /// a finger went down on the DESK body (the desk tracks it until release)
    DeskPress,
    /// Restart (true) or Shut down (false), confirmed by a second tap
    Power(bool),
    /// HOM3 tapped while a program's screen is set aside: back to it
    Resume,
    /// HOM3 Linux as the whole machine with GNOME (Mobile), confirmed by a second tap
    Linux,
    /// HOM3 Linux as the whole machine with KDE Plasma (Desktop), confirmed by a second tap
    LinuxKde,
    /// HOM3 Linux on the monitor alone, confirmed by a second tap
    LinuxMonitor,
    /// the other desktop for HOM3 Linux in its window and on the monitor alone
    Desktop,
    /// USB device N goes to HOM3 Linux, or comes back
    Usb(u8),
    /// the other CPU count for HOM3 Linux in its window
    Cpus,
    /// HOM3 Linux inside HOM3OS, its console: start or show
    Vm,
    /// HOM3 Linux inside HOM3OS in its own screen: start or show
    VmWindow,
    /// end HOM3 Linux inside HOM3OS, confirmed by a second tap
    VmStop,
    /// the monitor: the panel's view or the app's page (switch)
    Monitor,
    /// BOOT > HOM3OS and the stick (update.rs): 0 check, 1 update, 2 back up
    Stick(u8),
}

const MAX_HITS: usize = 72;
/// a power card needs a second tap within this window
const POWER_CONFIRM_MS: u64 = 5_000;

pub struct Ui {
    pub theme: usize,
    pub tab: usize,
    hits: [(Rect, Key); MAX_HITS],
    nhits: usize,
    shift: bool,
    sym: bool,
    input: [u8; 64],
    input_len: usize,
    pin: [u8; 6],
    pin_len: usize,
    pin_set: [u8; 6],
    pin_set_len: usize,
    pub pin_state: PinState,
    pub persistent: bool,
    term_scroll: usize,
    /// a card armed by a first tap (5 s window): 1 Restart, 2 Shut down, 3 to 6
    /// BOOT's starts and stop, 7 SYS > Background, the original, 8 and 9 BOOT >
    /// HOM3OS and the stick's update and backup
    power_armed: u8,
    armed_ms: u64,
    /// BOOT shows HOM3OS and the stick's view in place of its cards
    stick_view: bool,
}

const NO_HIT: (Rect, Key) = (Rect { x: 0, y: 0, w: 0, h: 0 }, Key::None);

impl Ui {
    pub const fn new() -> Ui {
        Ui {
            theme: 0,
            tab: 0,
            hits: [NO_HIT; MAX_HITS],
            nhits: 0,
            shift: false,
            sym: false,
            input: [0; 64],
            input_len: 0,
            pin: [0; 6],
            pin_len: 0,
            pin_set: [0; 6],
            pin_set_len: 0,
            pin_state: PinState::Unset,
            persistent: false,
            term_scroll: 0,
            power_armed: 0,
            armed_ms: 0,
            stick_view: false,
        }
    }

    fn theme(&self) -> &'static Theme {
        &THEMES[self.theme % THEMES.len()]
    }

    fn hit(&mut self, r: Rect, k: Key) {
        if self.nhits < MAX_HITS {
            self.hits[self.nhits] = (r, k);
            self.nhits += 1;
        }
    }

    pub fn theme_name(&self) -> &'static str {
        self.theme().name
    }

    pub fn set_theme(&mut self, name: &[u8]) -> bool {
        for (i, t) in THEMES.iter().enumerate() {
            if t.name.len() == name.len() && t.name.as_bytes().iter().zip(name).all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase()) {
                self.theme = i;
                return true;
            }
        }
        false
    }
}

/// Follow the app's theme: HOM3 keeps it in data/ui_prefs.json under its
/// working directory (/app on the device), written by Settings > Appearance.
/// No file yet means the app's default (cyber); a value the app would reject
/// is ignored. True when the theme changed (repaint).
pub fn follow_app_theme(ui: &mut Ui) -> bool {
    let id = match crate::ramfs::find(b"app/data/ui_prefs.json") {
        Some(i) => i,
        None => return false,
    };
    let mut buf = [0u8; 2048];
    let n = crate::ramfs::read(id, 0, &mut buf).min(buf.len());
    let s = &buf[..n];
    let key = b"\"theme\"";
    let mut i = 0;
    while i + key.len() <= s.len() && &s[i..i + key.len()] != key {
        i += 1;
    }
    if i + key.len() > s.len() {
        return false;
    }
    let mut j = i + key.len();
    while j < s.len() && (s[j] == b' ' || s[j] == b':' || s[j] == b'\t' || s[j] == b'\r' || s[j] == b'\n') {
        j += 1;
    }
    if j >= s.len() || s[j] != b'"' {
        return false;
    }
    j += 1;
    let st = j;
    while j < s.len() && s[j] != b'"' {
        j += 1;
    }
    let before = ui.theme;
    if !ui.set_theme(&s[st..j]) {
        return false;
    }
    ui.theme != before
}

// ---------------------------------------------------------------- log mirror
const LOG_LINES: usize = 40;
const LOG_COLS: usize = 96;
static mut LOG: [[u8; LOG_COLS]; LOG_LINES] = [[0; LOG_COLS]; LOG_LINES];
static mut LOG_LEN: [u8; LOG_LINES] = [0; LOG_LINES];
static mut LOG_HEAD: usize = 0; // line being written
static mut LOG_COUNT: usize = 0;

/// Mirror of everything sent to the UART, for the TERM screen.
// Terminal colour and cursor codes (ESC [ ... final byte, ESC + one byte) are
// not text: Linux's console uses them (systemd's [ OK ] in green); the TERM
// view drops them so its lines read cleanly. 0 = text, 1 = after ESC, 2 = in
// a CSI sequence.
static mut ESC_STATE: u8 = 0;

/// A tab for the main loop to show on HOM3OS's screens (usize::MAX: none):
/// hv.rs asks for TERM when HOM3 Linux has no screen of its own.
pub static WANT_TAB: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(usize::MAX);

pub fn log_byte(b: u8) {
    unsafe {
        match core::ptr::read_volatile(core::ptr::addr_of!(ESC_STATE)) {
            1 => {
                core::ptr::write_volatile(core::ptr::addr_of_mut!(ESC_STATE), if b == b'[' { 2 } else { 0 });
                return;
            }
            2 => {
                if (0x40..=0x7E).contains(&b) {
                    core::ptr::write_volatile(core::ptr::addr_of_mut!(ESC_STATE), 0); // the final byte ends it
                }
                return;
            }
            _ => {}
        }
        if b == 0x1B {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(ESC_STATE), 1);
            return;
        }
        let head = core::ptr::read_volatile(core::ptr::addr_of!(LOG_HEAD));
        if b == b'\n' {
            let next = (head + 1) % LOG_LINES;
            core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_LEN[next]), 0);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_HEAD), next);
            let c = core::ptr::read_volatile(core::ptr::addr_of!(LOG_COUNT));
            core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_COUNT), c.saturating_add(1));
            return;
        }
        if b == 0x08 {
            // a byte typed and taken back (typing.rs)
            let n = core::ptr::read_volatile(core::ptr::addr_of!(LOG_LEN[head]));
            core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_LEN[head]), n.saturating_sub(1));
            return;
        }
        if b == b'\r' || b < 0x20 {
            return;
        }
        let mut head = head;
        let mut len = core::ptr::read_volatile(core::ptr::addr_of!(LOG_LEN[head])) as usize;
        if len >= LOG_COLS {
            // a long line wraps instead of losing its end (a stall report's
            // "it is at <where>" was cut there): at the last space within the
            // line's final quarter, else hard; the rest goes on, indented
            let line = &*core::ptr::addr_of!(LOG[head]);
            let mut cut = LOG_COLS;
            let mut i = LOG_COLS;
            while i > LOG_COLS - LOG_COLS / 4 {
                i -= 1;
                if line[i] == b' ' {
                    cut = i;
                    break;
                }
            }
            let next = (head + 1) % LOG_LINES;
            let mut n = 0usize;
            for _ in 0..WRAP_INDENT {
                core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG[next][n]), b' ');
                n += 1;
            }
            let mut j = if cut < LOG_COLS { cut + 1 } else { LOG_COLS };
            while j < LOG_COLS {
                core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG[next][n]), line[j]);
                n += 1;
                j += 1;
            }
            core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_LEN[head]), cut as u8);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_LEN[next]), n as u8);
            core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_HEAD), next);
            let c = core::ptr::read_volatile(core::ptr::addr_of!(LOG_COUNT));
            core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_COUNT), c.saturating_add(1));
            head = next;
            len = n;
        }
        core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG[head][len]), b);
        core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_LEN[head]), (len + 1) as u8);
    }
}

/// What stands on the log's last line, off it (typing.rs clears the
/// terminal's the same way).
pub fn log_line_off() {
    unsafe {
        let head = core::ptr::read_volatile(core::ptr::addr_of!(LOG_HEAD));
        core::ptr::write_volatile(core::ptr::addr_of_mut!(LOG_LEN[head]), 0);
    }
}

/// A wrapped line's continuation starts this far in.
const WRAP_INDENT: usize = 2;

/// Lines committed to the log so far (grows forever; wraps in the ring).
pub fn log_count() -> usize {
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(LOG_COUNT)) }
}

fn log_line(back: usize) -> &'static str {
    unsafe {
        let head = core::ptr::read_volatile(core::ptr::addr_of!(LOG_HEAD));
        let i = (head + LOG_LINES - back) % LOG_LINES;
        let len = core::ptr::read_volatile(core::ptr::addr_of!(LOG_LEN[i])) as usize;
        let p = core::ptr::addr_of!(LOG[i]) as *const u8;
        let s = core::slice::from_raw_parts(p, len.min(LOG_COLS));
        core::str::from_utf8(s).unwrap_or("?")
    }
}

// ---------------------------------------------------------------- rendering
struct Frame {
    pad: usize,
    body_y: usize,
    #[allow(dead_code)] // layout fact
    status_y: usize,
}

fn header(cv: &Canvas, ui: &mut Ui, info: &Info, status: &str) -> Frame {
    let t = ui.theme();
    cv.clear(t.bg);
    let pad = (cv.w / 40).max(8);
    let mark = font::TITLE.line_h as usize; // small copy of the mark, title height
    let k = (draw::LOGO_W / mark.max(1)).max(1);
    draw::logo(cv, pad, pad, 1, k, draw::BRAND);
    cv.text_font("HOM3", pad + draw::LOGO_W / k + pad / 2, pad, &font::TITLE, t.accent);
    let ds = font::UI.line_h as usize / 2;
    cv.rect(cv.w - pad - ds, pad + ds / 2, ds, ds, if info.threads_on { t.accent } else { t.warn });
    let sep_y = pad + font::TITLE.line_h as usize + pad / 2;
    cv.rect(pad, sep_y, cv.w - 2 * pad, 2, t.dim);
    let (rects, n) = draw::tab_rects(cv, &crate::repl::TABS);
    for i in 0..n {
        let r = rects[i];
        let sel = i == ui.tab;
        if sel {
            cv.rect(r.x, r.y, r.w, r.h, t.panel);
            cv.frame_rect(r.x, r.y, r.w, r.h, t.accent);
        }
        cv.text_font(crate::repl::TABS[i], r.x + pad / 2, r.y + pad / 4, &font::UI, if sel { t.accent } else { t.text });
    }
    let status_y = rects[0].y + rects[0].h + pad;
    cv.rect(pad, status_y - pad / 2, cv.w - 2 * pad, 2, t.dim);
    cv.text_font(status, pad, status_y, &font::UI, t.text);
    Frame { pad, body_y: status_y + font::UI.line_h as usize + pad, status_y }
}

fn card(cv: &Canvas, t: &Theme, r: Rect, title: &str, lines: &[&str]) {
    cv.rect(r.x, r.y, r.w, r.h, t.panel);
    cv.frame_rect(r.x, r.y, r.w, r.h, t.dim);
    let pad = (cv.w / 40).max(8);
    cv.text_font(title, r.x + pad / 2, r.y + pad / 2, &font::UI, t.accent);
    let mut y = r.y + pad / 2 + font::UI.line_h as usize + 4;
    for l in lines {
        cv.text_font(l, r.x + pad / 2, y, &font::SMALL, t.text);
        y += font::SMALL.line_h as usize;
    }
}

struct Buf {
    b: [u8; 48],
    n: usize,
}
impl Buf {
    const fn new() -> Buf {
        Buf { b: [0; 48], n: 0 }
    }
    fn s(&mut self, s: &str) {
        for &c in s.as_bytes() {
            if self.n < 48 {
                self.b[self.n] = c;
                self.n += 1;
            }
        }
    }
    fn u(&mut self, mut v: u64) {
        let mut d = [0u8; 20];
        let mut i = 0;
        if v == 0 {
            self.s("0");
            return;
        }
        while v > 0 && i < 20 {
            d[i] = b'0' + (v % 10) as u8;
            v /= 10;
            i += 1;
        }
        while i > 0 {
            i -= 1;
            if self.n < 48 {
                self.b[self.n] = d[i];
                self.n += 1;
            }
        }
    }
    /// four hex digits (a USB vendor or product id)
    fn h4(&mut self, v: u16) {
        for k in (0..4).rev() {
            let d = ((v >> (k * 4)) & 0xF) as u8;
            if self.n < 48 {
                self.b[self.n] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
                self.n += 1;
            }
        }
    }
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.n]).unwrap_or("?")
    }
}

fn home(cv: &Canvas, ui: &mut Ui, info: &Info, f: &Frame) {
    if files_active() {
        files_view(cv, ui, f);
        return;
    }
    let t = ui.theme();
    let pad = f.pad;
    let cols = if cv.w >= 1200 { 3 } else { 2 };
    let cw = (cv.w - pad * (cols + 1)) / cols;
    let ch = font::UI.line_h as usize + 3 * font::SMALL.line_h as usize + pad + 8;
    let mut i = 0;
    let mut place = |ui: &mut Ui, title: &str, lines: &[&str], key: Key| {
        let r = Rect { x: pad + (i % cols) * (cw + pad), y: f.body_y + (i / cols) * (ch + pad), w: cw, h: ch };
        card(cv, t, r, title, lines);
        if key != Key::None {
            ui.hit(r, key);
        }
        i += 1;
    };
    let mut b1 = Buf::new();
    b1.s("up ");
    b1.u(info.uptime_s);
    b1.s(" s  EL");
    b1.u(info.el);
    let mut b2 = Buf::new();
    b2.s(if info.mmu_on { "mmu on" } else { "mmu off" });
    b2.s(if info.threads_on { "  threads on, ticks " } else { "  threads off" });
    if info.threads_on {
        b2.u(info.ticks);
    }
    let mut b3 = Buf::new();
    let ncores = crate::cpu::online().count_ones();
    b3.u(ncores as u64);
    b3.s(if ncores == 1 { " core running, HOM3OS native" } else { " cores running, HOM3OS native" });
    let mut node = Buf::new();
    node.s("Node: ");
    node.s(crate::board::NAME);
    place(ui, node.as_str(), &[b1.as_str(), b2.as_str(), b3.as_str()], Key::None);

    let mut d1 = Buf::new();
    if crate::board::panel().is_some() {
        d1.s("panel ");
        d1.u(info.panel.0 as u64);
        d1.s("x");
        d1.u(info.panel.1 as u64);
        d1.s(" DSI");
    } else if crate::board::VM {
        d1.s("a window on your computer");
    } else {
        d1.s("no panel: the monitor is the screen");
    }
    let mut d2 = Buf::new();
    match info.hdmi {
        Some((w, h)) => {
            if !crate::board::VM {
                d2.s("HDMI ");
            }
            d2.u(w as u64);
            d2.s("x");
            d2.u(h as u64);
        }
        None if crate::board::VM => d2.s("(started without one)"),
        None => d2.s("HDMI: no sink detected"),
    }
    place(ui, "Display", &[d1.as_str(), d2.as_str(), ""], Key::None);

    let mut t1 = Buf::new();
    match info.last_tap {
        Some((x, y)) => {
            t1.s("last tap ");
            t1.u(x as u64);
            t1.s(",");
            t1.u(y as u64);
        }
        None => t1.s(if info.touch_ok { "ready: tap anywhere" } else { "controller not found" }),
    }
    let mut pres = [0u8; 160];
    let pn = crate::usb::presence_text(&mut pres);
    let ptext = core::str::from_utf8(&pres[..pn]).unwrap_or("");
    let (kbd, mouse) = (ptext.contains("keyboard"), ptext.contains("mouse"));
    let usb_in = match (kbd, mouse) {
        (true, true) if crate::board::VM => "your keyboard and mouse",
        (true, true) => "USB keyboard and mouse plugged in",
        (true, false) => "USB keyboard plugged in",
        (false, true) => "USB mouse plugged in",
        _ => "no USB keyboard or mouse",
    };
    let mut t2 = Buf::new();
    match crate::board::touch() {
        Some(w) => {
            t2.s("GT9271 over I2C");
            t2.u(w.bus.n as u64);
        }
        None if crate::board::VM => t2.s("no touch in a virtual machine"),
        None => t2.s("none on this board"),
    }
    place(ui, "Touch", &[t1.as_str(), t2.as_str(), usb_in], Key::None);

    let snd = match (crate::board::sound().map(|s| s.out), info.audio_ok) {
        (None, _) if crate::board::VM => "none in a virtual machine",
        (None, _) => "none on this board",
        (Some(crate::board::Out::Codec(_)), true) => "ES8388 + I2S0 ready",
        (Some(crate::board::Out::Codec(_)), false) => "codec not initialised",
        (Some(crate::board::Out::Amps { .. }), true) => "two MAX98357A + I2S0 ready",
        (Some(crate::board::Out::Amps { .. }), false) => "I2S0 not running",
    };
    place(ui, "Sound", &[snd, if info.threads_on { "non-blocking playback" } else { "blocking playback" }, ""], Key::None);

    let mut th = Buf::new();
    th.s("theme: ");
    th.s(ui.theme_name());
    let rec = if ui.persistent { "vault region ready" } else { "vault: session only" };
    place(ui, "Settings", &[th.as_str(), "set in HOM3 Settings > Appearance", rec], Key::Theme);
    // the background image the app draws behind its screens (wallpaper.rs):
    // which one it is, and a tap to pick another from a USB stick
    let bg = crate::wallpaper::state();
    let mut g1 = Buf::new();
    match bg.kind {
        crate::wallpaper::Kind::Yours => {
            g1.s("yours: ");
            g1.s(core::str::from_utf8(&bg.name[..bg.name_len]).unwrap_or("?"));
        }
        crate::wallpaper::Kind::Built => g1.s("the original (from this build)"),
        crate::wallpaper::Kind::None => g1.s("none (the app's own colours)"),
    }
    let mut g2 = Buf::new();
    if bg.kind != crate::wallpaper::Kind::None {
        human(&mut g2, bg.bytes);
        g2.s("; the app shows it at its start");
    }
    let (pick, key) = if crate::board::VM { ("yours: from a USB stick, on a board", Key::None) } else { ("tap: pick a JPEG from a USB stick", Key::Background) };
    place(ui, "Background", &[fit_head(g1.as_str(), cw.saturating_sub(pad), &font::SMALL), g2.as_str(), pick], key);
    if bg.kind == crate::wallpaper::Kind::Yours {
        // a second tap within the window, as Restart and Shut down ask
        let again = ui.power_armed == 7 && crate::time::uptime_ms_raw().saturating_sub(ui.armed_ms) <= POWER_CONFIRM_MS;
        let then = if bg.built { "the original shows again" } else { "none is shown then" };
        place(ui, "Background: the original", &[if again { "tap again to take yours away" } else { "takes your picture away," }, if again { "" } else { then }, ""], Key::BackgroundOriginal);
    }
    let stor = if crate::board::VM {
        if info.card_blocks == 0 { "no disk: nothing is kept" } else { "the machine's disk (raw)" }
    } else if info.card_blocks == 0 { "no SD card" } else if crate::sd::on_emmc() { "the module's eMMC (raw)" } else { "SD card mounted (raw)" };
    let (saves, _, _, err) = crate::overlay::save_stats();
    let mut sv = Buf::new();
    if crate::overlay::dropped() {
        sv.s("snapshot dropped: restart starts fresh");
    } else if !err.is_empty() {
        sv.s("save failed: ");
        sv.s(err);
    } else if crate::overlay::unsaved() {
        sv.s("changes not yet saved");
    } else {
        sv.s("saved automatically (");
        sv.u(saves as u64);
        sv.s(" this boot)");
    }
    // the stick's volume (media.rs), when one is in
    let mut vol = Buf::new();
    let mut nvol = 0;
    for i in 0..crate::media::MAX_MEDIA {
        if let Some(v) = crate::media::volume(i) {
            if nvol == 0 {
                vol.s("USB /media/usb");
                vol.u(i as u64 + 1);
                vol.s(": ");
                if v.label_len > 0 {
                    vol.s(core::str::from_utf8(&v.label[..v.label_len]).unwrap_or("?"));
                    vol.s(", ");
                }
                vol.u(v.bytes / (1024 * 1024 * 1024));
                vol.s(" GB, read-only");
            }
            nvol += 1;
        }
    }
    if nvol == 0 {
        vol.s(if crate::board::VM { "no USB sticks in a virtual machine" } else { "no USB stick (one appears as /media/usb1)" });
    } else if nvol > 1 {
        vol.s(" +");
        vol.u(nvol as u64 - 1);
    }
    place(ui, "Storage", &[stor, vol.as_str(), sv.as_str()], Key::Files);

    let mut c1 = Buf::new();
    let w = crate::rtc::wall_offset();
    if w == 0 {
        c1.s("not set (build date in use)");
    } else {
        let mut b = [0u8; 19];
        let n = crate::rtc::format(w + info.uptime_s, &mut b);
        c1.s(core::str::from_utf8(&b[..n]).unwrap_or("?"));
        c1.s(" UTC");
    }
    let src = match crate::rtc::source() {
        crate::rtc::SRC_CHIP if crate::board::VM => "from your computer's clock",
        crate::rtc::SRC_CHIP => "from the board's clock chip",
        crate::rtc::SRC_SET => "set by hand (no clock chip)",
        _ => "TERM: date set YYYY-MM-DD HH:MM:SS",
    };
    place(ui, "Clock", &[c1.as_str(), src, ""], Key::None);

    let armed = if crate::time::uptime_ms_raw().saturating_sub(ui.armed_ms) <= POWER_CONFIRM_MS { ui.power_armed } else { 0 };
    place(ui, "Restart", &[if armed == 1 { "tap again to restart" } else { "saves your changes," }, if armed == 1 { "" } else { "then restarts" }, ""], Key::Restart);
    place(ui, "Shut down", &[if armed == 2 { "tap again to shut down" } else { "saves your changes," }, if armed == 2 { "" } else { "then powers off" }, ""], Key::Shutdown);
}

/// The BOOT tab's grid: the SYS screen's cards in rows, under headings; a
/// heading starts a row of its own, so each group keeps its place on the tab.
struct Grid {
    x0: usize,
    /// the top of the row being filled
    y: usize,
    /// the next card's column in that row (0: nothing in it yet)
    col: usize,
    cols: usize,
    cw: usize,
    ch: usize,
    pad: usize,
}

impl Grid {
    /// a card in the next place; a tap on it is `key` (Key::None: not tappable)
    fn card(&mut self, cv: &Canvas, t: &Theme, ui: &mut Ui, title: &str, lines: &[&str], key: Key) {
        if self.col == self.cols {
            self.col = 0;
            self.y += self.ch + self.pad;
        }
        let r = Rect { x: self.x0 + self.col * (self.cw + self.pad), y: self.y, w: self.cw, h: self.ch };
        card(cv, t, r, title, lines);
        if key != Key::None {
            ui.hit(r, key);
        }
        self.col += 1;
    }

    /// a group's heading, below everything placed before it
    fn heading(&mut self, cv: &Canvas, t: &Theme, text: &str) {
        if self.col > 0 {
            self.col = 0;
            self.y += self.ch + self.pad;
        }
        cv.text_font(text, self.x0, self.y, &font::SMALL, t.accent);
        self.y += font::SMALL.line_h as usize + self.pad / 2;
    }
}

/// `s` as at most three lines of a card (the small font, `w` pixels wide),
/// broken at spaces; the third line takes whatever is left.
fn wrap3(s: &str, w: usize) -> [&str; 3] {
    let s = s.trim();
    let mut out = [""; 3];
    let mut at = 0; // where the rest of `s` starts
    for k in 0..3 {
        let rest = s[at..].trim_start();
        at = s.len() - rest.len();
        if rest.is_empty() {
            break;
        }
        if k == 2 || crate::draw::text_w_font(rest, &font::SMALL) <= w {
            out[k] = rest;
            break;
        }
        // the longest start of it that ends before a space and fits
        let mut cut = 0;
        for (i, ch) in rest.char_indices() {
            if ch == ' ' && i > 0 && crate::draw::text_w_font(&rest[..i], &font::SMALL) <= w {
                cut = i;
            }
        }
        if cut == 0 {
            cut = rest.find(' ').unwrap_or(rest.len());
        }
        out[k] = &rest[..cut];
        at += cut;
    }
    out
}

/// BOOT: the ways to start HOM3 Linux, as taps instead of typed commands, in
/// two groups that keep their places whatever runs: HOM3 Linux as the whole
/// machine first (HOM3OS ends; the board is HOM3 Linux's until it is powered
/// off and on), then HOM3 Linux inside HOM3OS (its window and its terminal).
fn boot_screen(cv: &Canvas, ui: &mut Ui, f: &Frame) {
    if ui.stick_view {
        stick_screen(cv, ui, f);
        return;
    }
    let t = ui.theme();
    let pad = f.pad;
    let cols = if cv.w >= 1200 { 3 } else { 2 };
    let cw = (cv.w - pad * (cols + 1)) / cols;
    let ch = font::UI.line_h as usize + 3 * font::SMALL.line_h as usize + pad + 8;
    let mut g = Grid { x0: pad, y: f.body_y, col: 0, cols, cw, ch, pad };
    let armed = if crate::time::uptime_ms_raw().saturating_sub(ui.armed_ms) <= POWER_CONFIRM_MS { ui.power_armed } else { 0 };
    let avail = crate::linux::available();
    let running = crate::hv::running();
    // HOM3 Linux as the whole machine only where this board's image offers it
    // (board::WHOLE_LINUX); its window is HOM3OS's own and on every board
    let whole = crate::board::WHOLE_LINUX;
    // where HOM3 Linux's window shows: the panel, or the monitor on a board with no panel
    let glass = if crate::board::panel().is_some() { "on the panel; the top band" } else { "on the monitor; the top band" };
    let glass2 = if crate::board::panel().is_some() { "screen on the panel; the" } else { "screen on the monitor; the" };

    // a card that came without HOM3 Linux says so once, and offers none of it
    let without = crate::linux::absent() && !running;
    if without {
        g.heading(cv, t, "HOM3 Linux");
        if crate::board::VM {
            g.card(cv, t, ui, "Not in a virtual machine", &["HOM3 Linux beside", "HOM3OS needs a board", ""], Key::None);
        } else {
            g.card(cv, t, ui, "Not on this card", &["it came with HOM3OS", "alone", ""], Key::None);
        }
    }
    // ---- HOM3 Linux, the whole machine: by its desktop, two taps each
    if whole && !without {
        g.heading(cv, t, "HOM3 Linux, the whole machine (HOM3OS ends)");
        if avail {
            g.card(cv, t, ui, "Mobile (GNOME)", &[if armed == 3 { "tap again to start it" } else { "HOM3 Linux, the whole" }, if armed == 3 { "" } else { "machine: GNOME, for touch" }, "power off and on for HOM3OS"], Key::Linux);
            if crate::linux::has_kde() {
                g.card(cv, t, ui, "Desktop (KDE Plasma)", &[if armed == 6 { "tap again to start it" } else { "HOM3 Linux, the whole" }, if armed == 6 { "" } else { "machine: KDE Plasma" }, "power off and on for HOM3OS"], Key::LinuxKde);
            } else {
                g.card(cv, t, ui, "Desktop (KDE Plasma)", &["not installed in HOM3", "Linux", ""], Key::None);
            }
            g.card(cv, t, ui, "HOM3 Linux, the monitor alone", &[if armed == 4 { "tap again to start it" } else { "the whole machine, the" }, if armed == 4 { "" } else { "panel left off" }, "power off and on for HOM3OS"], Key::LinuxMonitor);
            // a start that HOM3OS refused and restarted from (laststart.rs):
            // its reason, after the cards that keep their places, until a
            // start goes over
            if let Some((_, why)) = crate::laststart::note() {
                let w = wrap3(why, cw.saturating_sub(pad));
                g.card(cv, t, ui, "Not started last time", &[w[0], w[1], w[2]], Key::None);
            }
        } else {
            // what this start found instead: the probe's own reason (main.rs)
            let why = crate::linux::why();
            let w = wrap3(if why.is_empty() { "HOM3 Linux was not looked for at this start" } else { why }, cw.saturating_sub(pad));
            g.card(cv, t, ui, "Not found on this card", &[w[0], w[1], w[2]], Key::None);
        }
    }

    // ---- HOM3 Linux inside HOM3OS: its window and its terminal
    if !without {
        g.heading(cv, t, "HOM3 Linux inside HOM3OS (HOM3OS keeps running)");
    }
    if running {
        g.card(cv, t, ui, "HOM3 Linux: its window", &["running: its own screen", glass, "comes back here"], Key::VmWindow);
        g.card(cv, t, ui, "HOM3 Linux: its terminal", &["running: its console on", "TERM and the serial line;", "Ctrl-] there: HOM3OS back"], Key::Vm);
        g.card(cv, t, ui, "Stop HOM3 Linux inside HOM3OS", &[if armed == 5 { "tap again to stop it" } else { "powers it off cleanly;" }, if armed == 5 { "" } else { "HOM3OS keeps running" }, ""], Key::VmStop);
        // its USB: one card for each device on the blue port or its hub (never
        // the hub itself); a tap hands it to HOM3 Linux, another takes it back
        let mut cands = [crate::usb::NO_CAND; 8];
        let nc = crate::usb::candidates(&mut cands);
        for (k, d) in cands[..nc.min(4)].iter().enumerate() {
            let mut title = Buf::new();
            title.s("USB ");
            title.s(if d.given { "device" } else { crate::vusb::kind_name(d.kind) });
            title.s(" ");
            title.h4(d.vid);
            title.s(":");
            title.h4(d.pid);
            if d.given {
                g.card(cv, t, ui, title.as_str(), &["HOM3 Linux's now: its own", "drivers use it", "tap: back to HOM3OS"], Key::Usb(k as u8 + 1));
            } else if crate::vusb::helper_up() {
                g.card(cv, t, ui, title.as_str(), &["HOM3OS's now", "tap: hand it to HOM3 Linux", "(HOM3OS lets go of it)"], Key::Usb(k as u8 + 1));
            } else if !crate::hv::usb_kernel() {
                g.card(cv, t, ui, title.as_str(), &["HOM3OS's now; HOM3 Linux's", "kernel has no USB link", ""], Key::None);
            } else {
                g.card(cv, t, ui, title.as_str(), &["HOM3OS's now; HOM3 Linux's", "USB helper is not up yet", "(its login first; its setup)"], Key::None);
            }
        }
        if crate::hdmiout::owned() && crate::board::panel().is_some() {
            if crate::hdmiout::following() {
                g.card(cv, t, ui, "Monitor: the panel's view", &["shows HOM3 Linux's window", "with the panel; tap: the", "app's page back on it"], Key::Monitor);
            } else {
                g.card(cv, t, ui, "Monitor: the app's page", &["tap: the monitor shows", "the panel's view (HOM3", "Linux's window there too)"], Key::Monitor);
            }
        }
    } else if !without {
        g.card(cv, t, ui, "HOM3 Linux in a window", &["inside HOM3OS: its own", glass2, "top band comes back here"], Key::VmWindow);
        g.card(cv, t, ui, "HOM3 Linux terminal", &["inside HOM3OS: its console", "on TERM and the serial line;", "Ctrl-] there: HOM3OS back"], Key::Vm);
        if avail {
            if crate::hv::cpus() >= 4 {
                g.card(cv, t, ui, "HOM3 Linux window: 4 CPUs", &["its start is faster; HOM3's", "app runs on the small cores", "meanwhile; tap: 2 CPUs"], Key::Cpus);
            } else {
                g.card(cv, t, ui, "HOM3 Linux window: 2 CPUs", &["HOM3's app keeps two fast", "cores; tap: 4 CPUs, for a", "faster start of the window"], Key::Cpus);
            }
        }
    }
    if avail && crate::linux::has_kde() {
        if crate::linux::kde() {
            g.card(cv, t, ui, "Window desktop: KDE Plasma", &["HOM3 Linux in a window, and", "on the monitor alone;", "tap: GNOME"], Key::Desktop);
        } else {
            g.card(cv, t, ui, "Window desktop: GNOME", &["HOM3 Linux in a window, and", "on the monitor alone;", "tap: KDE Plasma"], Key::Desktop);
        }
    }
    // HOM3OS's own update from the stick and the backup of your files (update.rs):
    // not while HOM3 Linux runs inside HOM3OS (it may hold the stick)
    if !running && !crate::board::VM {
        g.card(cv, t, ui, "HOM3OS and the stick", &["update HOM3OS from the", "stick labeled HOM3; back", "up your files to it"], Key::Stick);
    }
    g.card(cv, t, ui, "Restart HOM3OS", &[if armed == 1 { "tap again to restart" } else { "saves your changes," }, if armed == 1 { "" } else { "then restarts" }, ""], Key::Restart);
}

/// BOOT > HOM3OS and the stick: what the last check, update or backup said
/// (update.rs's lines, each cut to the screen's width), then its taps.
fn stick_screen(cv: &Canvas, ui: &mut Ui, f: &Frame) {
    let t = ui.theme();
    let pad = f.pad;
    let w = cv.w.saturating_sub(2 * pad);
    let mut y = f.body_y;
    cv.text_font("HOM3OS and the stick labeled HOM3", pad, y, &font::SMALL, t.accent);
    y += font::SMALL.line_h as usize + pad / 2;
    let cols = if cv.w >= 1200 { 3 } else { 2 };
    let cw = (cv.w - pad * (cols + 1)) / cols;
    let ch = font::UI.line_h as usize + 3 * font::SMALL.line_h as usize + pad + 8;
    // the lines, each wrapped to at most three; the newest kept when they do
    // not all fit above the two rows of cards
    let lh = font::SMALL.line_h as usize;
    let rows = (3 + cols - 1) / cols;
    let room = cv.h.saturating_sub(y + rows * (ch + pad) + pad) / lh;
    let n = crate::update::lines();
    let rows_of = |i: usize| wrap3(crate::update::line(i), w).iter().filter(|l| !l.is_empty()).count().max(1);
    let mut first = 0usize;
    let mut used: usize = (0..n).map(rows_of).sum();
    while first < n && used > room {
        used -= rows_of(first);
        first += 1;
    }
    if n == 0 {
        cv.text_font("checking the stick and what HOM3 has...", pad, y, &font::SMALL, t.dim);
        y += lh;
    }
    for i in first..n {
        let l = crate::update::line(i);
        for part in wrap3(l, w).iter().filter(|p| !p.is_empty()) {
            cv.text_font(fit_head(part, w, &font::SMALL), pad, y, &font::SMALL, if l.starts_with("STOP") { t.warn } else { t.text });
            y += lh;
        }
    }
    let mut g = Grid { x0: pad, y: y + pad, col: 0, cols, cw, ch, pad };
    let armed = if crate::time::uptime_ms_raw().saturating_sub(ui.armed_ms) <= POWER_CONFIRM_MS { ui.power_armed } else { 0 };
    let st = crate::update::state();
    if st == crate::update::UPDATED {
        g.card(cv, t, ui, "Restart HOM3OS", &[if armed == 1 { "tap again to restart" } else { "the new HOM3OS starts;" }, if armed == 1 { "" } else { "your changes are saved" }, "first"], Key::Restart);
    } else {
        g.card(cv, t, ui, "Update HOM3OS", &[if armed == 8 { "tap again to update" } else { "from the stick; the old" }, if armed == 8 { "" } else { "files are kept beside the" }, if armed == 8 { "" } else { "new ones" }], Key::StickUpdate);
    }
    g.card(cv, t, ui, "Back up your files", &[if armed == 9 { "tap again to back up" } else { "to the stick's folder" }, if armed == 9 { "" } else { "hom3-backups; plain, as" }, if armed == 9 { "" } else { "kept here (not encrypted)" }], Key::StickBackup);
    g.card(cv, t, ui, "Back", &["to BOOT's cards (the card", "there checks again)", ""], Key::StickBack);
}

/// The last screen before a restart or power-off.
/// HOM3 Linux's view while it starts: HOM3's mark as at first light, and
/// what is happening under it, until its own login is drawn (hv.rs).
pub fn linux_splash(cv: &Canvas, _ui: &Ui) {
    // on the boot screen's own dark ground whatever the theme: its colours, not the theme's
    struct T { text: u32, dim: u32 }
    let t = T { text: crate::draw::BRAND, dim: 0x0080_8890 };
    crate::draw::boot_screen(cv);
    let l1 = "HOM3 Linux is starting";
    let l2 = "it opens by itself; swipe down from the top for HOM3OS";
    let y = cv.h.saturating_sub(4 * font::UI.line_h as usize);
    let w1 = crate::draw::text_w_font(l1, &font::UI);
    cv.text_font(l1, cv.w.saturating_sub(w1) / 2, y, &font::UI, t.text);
    let w2 = crate::draw::text_w_font(l2, &font::SMALL);
    cv.text_font(l2, cv.w.saturating_sub(w2) / 2, y + font::UI.line_h as usize + 8, &font::SMALL, t.dim);
}

/// A screen that says one thing and why: a heading, the reason on up to three
/// lines, and what happens next (main.rs: a start of HOM3 Linux refused).
pub fn notice_screen(cv: &Canvas, ui: &Ui, head: &str, why: &str, foot: &str) {
    let t = ui.theme();
    cv.clear(t.bg);
    let lh = font::SMALL.line_h as usize + 6;
    let y = (cv.h / 2).saturating_sub(font::UI.line_h as usize + 2 * lh);
    let wh = crate::draw::text_w_font(head, &font::UI);
    cv.text_font(head, cv.w.saturating_sub(wh) / 2, y, &font::UI, t.text);
    let lines = wrap3(why, cv.w.saturating_sub(4 * 16));
    let mut ly = y + font::UI.line_h as usize + 16;
    for l in lines.iter() {
        if !l.is_empty() {
            let w = crate::draw::text_w_font(l, &font::SMALL);
            cv.text_font(l, cv.w.saturating_sub(w) / 2, ly, &font::SMALL, t.text);
            ly += lh;
        }
    }
    let wf = crate::draw::text_w_font(foot, &font::SMALL);
    cv.text_font(foot, cv.w.saturating_sub(wf) / 2, ly + 16, &font::SMALL, t.dim);
}

pub fn final_screen(cv: &Canvas, ui: &Ui, line1: &str, line2: &str) {
    let t = ui.theme();
    cv.clear(t.bg);
    let y = cv.h / 2 - font::UI.line_h as usize;
    let w1 = crate::draw::text_w_font(line1, &font::UI);
    cv.text_font(line1, cv.w.saturating_sub(w1) / 2, y, &font::UI, t.text);
    let w2 = crate::draw::text_w_font(line2, &font::SMALL);
    cv.text_font(line2, cv.w.saturating_sub(w2) / 2, y + font::UI.line_h as usize + 12, &font::SMALL, t.dim);
}

fn pinpad(cv: &Canvas, ui: &mut Ui, f: &Frame) {
    let t = ui.theme();
    let pad = f.pad;
    let msg = match ui.pin_state {
        PinState::Unset => "Welcome to HOM3: set a 6-digit PIN",
        PinState::Confirm => "enter it again to confirm",
        PinState::Locked => "enter your PIN",
        PinState::Unlocked => "unlocked",
        PinState::Wrong => "wrong PIN, try again",
    };
    // the PIN gate: the HOM3 mark above the pad
    let gate = ui.pin_state != PinState::Unlocked;
    let y0 = if gate {
        let lw = draw::LOGO_W / 2;
        draw::logo(cv, cv.w.saturating_sub(lw) / 2, f.body_y, 1, 2, draw::BRAND);
        f.body_y + draw::LOGO_H / 2 + pad
    } else {
        f.body_y
    };
    cv.text_font(msg, pad, y0, &font::UI, if ui.pin_state == PinState::Wrong { t.warn } else { t.text });
    // dots
    let dy = y0 + font::UI.line_h as usize + pad;
    let ds = font::UI.line_h as usize / 2;
    for i in 0..6 {
        let x = pad + i * (ds * 2);
        if i < ui.pin_len {
            cv.rect(x, dy, ds, ds, t.accent);
        } else {
            cv.frame_rect(x, dy, ds, ds, t.dim);
        }
    }
    cv.text_font(if ui.persistent { if crate::sd::on_emmc() { "stored on the module's eMMC" } else { "stored on the card" } } else { "no card: session only" }, pad, dy + ds + pad / 2, &font::SMALL, t.dim);
    // keypad 3 x 4
    let top = dy + ds + pad / 2 + font::SMALL.line_h as usize + pad;
    let kw = ((cv.w - 2 * pad) / 3).min(220);
    let kh = (font::TITLE.line_h as usize + pad / 2).min(96);
    let labels: [(&str, Key); 12] = [
        ("1", Key::Char(b'1')), ("2", Key::Char(b'2')), ("3", Key::Char(b'3')),
        ("4", Key::Char(b'4')), ("5", Key::Char(b'5')), ("6", Key::Char(b'6')),
        ("7", Key::Char(b'7')), ("8", Key::Char(b'8')), ("9", Key::Char(b'9')),
        ("C", Key::Clear), ("0", Key::Char(b'0')), ("OK", Key::Enter),
    ];
    for (i, (l, k)) in labels.iter().enumerate() {
        let r = Rect { x: pad + (i % 3) * (kw + pad / 2), y: top + (i / 3) * (kh + pad / 2), w: kw, h: kh };
        cv.rect(r.x, r.y, r.w, r.h, t.panel);
        cv.frame_rect(r.x, r.y, r.w, r.h, t.dim);
        let tw = draw::text_w_font(l, &font::TITLE);
        cv.text_font(l, r.x + (r.w.saturating_sub(tw)) / 2, r.y + (r.h.saturating_sub(font::TITLE.line_h as usize)) / 2, &font::TITLE, t.text);
        ui.hit(r, *k);
    }
}

const ROWS: [&[u8]; 4] = [b"1234567890", b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"];
// The symbol page: every ASCII symbol a shell or code needs (the letters page
// has the digits), at most ten a row (the layout centres shorter rows).
const SYM_ROWS: [&[u8]; 4] = [b"/\\|`~^-_=+", b"!@#$%&*()?", b"[]{}<>:;,.", b"'\""];

fn term(cv: &Canvas, ui: &mut Ui, f: &Frame) {
    let t = ui.theme();
    let pad = f.pad;
    // keyboard at the bottom: 4 rows + control row; none while a USB
    // keyboard is plugged in (it types into the same line)
    let usb_kbd = crate::usb::keyboard_present();
    let kh = (font::UI.line_h as usize + pad / 2).min(64);
    let rows_h = if usb_kbd { font::SMALL.line_h as usize + pad / 2 } else { 5 * (kh + pad / 4) };
    let kb_top = cv.h.saturating_sub(rows_h + pad);
    let lh = font::SMALL.line_h as usize;
    // log: as many lines as fit between the body and the input line
    let input_y = kb_top.saturating_sub(font::UI.line_h as usize + pad);
    let avail = input_y.saturating_sub(f.body_y);
    let nlines = (avail / lh).min(30);
    let max_scroll = LOG_LINES.saturating_sub(nlines + 1);
    if ui.term_scroll > max_scroll {
        ui.term_scroll = max_scroll;
    }
    for k in 0..nlines {
        let back = nlines - k + ui.term_scroll; // oldest first; scrolled back by term_scroll lines
        let line = log_line(back);
        cv.text_font(line, pad, f.body_y + k * lh, &font::SMALL, t.text);
    }
    // input line
    let mut ib = Buf::new();
    ib.s("> ");
    ib.s(core::str::from_utf8(&ui.input[..ui.input_len]).unwrap_or(""));
    ib.s("_");
    cv.rect(pad, input_y - 4, cv.w - 2 * pad, 2, t.dim);
    cv.text_font(ib.as_str(), pad, input_y, &font::UI, t.accent);
    if usb_kbd {
        cv.text_font("USB keyboard: type here; Enter runs the line", pad, kb_top, &font::SMALL, t.dim);
        return;
    }
    // keys
    let cols = 10;
    let kw = (cv.w - 2 * pad - (cols - 1) * (pad / 4)) / cols;
    let rows: &[&[u8]; 4] = if ui.sym { &SYM_ROWS } else { &ROWS };
    for (ri, row) in rows.iter().enumerate() {
        let indent = (cols - row.len()) * (kw + pad / 4) / 2;
        for (ci, &c) in row.iter().enumerate() {
            let r = Rect { x: pad + indent + ci * (kw + pad / 4), y: kb_top + ri * (kh + pad / 4), w: kw, h: kh };
            cv.rect(r.x, r.y, r.w, r.h, t.panel);
            let ch = if ui.shift && !ui.sym { c.to_ascii_uppercase() } else { c };
            let s = [ch];
            let label = core::str::from_utf8(&s).unwrap_or("?");
            let tw = draw::text_w_font(label, &font::UI);
            cv.text_font(label, r.x + (r.w.saturating_sub(tw)) / 2, r.y + (r.h.saturating_sub(font::UI.line_h as usize)) / 2, &font::UI, t.text);
            ui.hit(r, Key::Char(ch));
        }
    }
    // control row: shift, symbols, space, backspace, enter, scroll
    let y = kb_top + 4 * (kh + pad / 4);
    let ctl: [(&str, Key, usize); 7] = [("shift", Key::Shift, 1), (if ui.sym { "abc" } else { "#+=" }, Key::Sym, 1), ("space", Key::Space, 2), ("del", Key::Backspace, 2), ("enter", Key::Enter, 2), ("up", Key::PgUp, 1), ("dn", Key::PgDn, 1)];
    let mut x = pad;
    for (l, k, span) in ctl.iter() {
        let w = span * kw + (span - 1) * (pad / 4);
        let r = Rect { x, y, w, h: kh };
        cv.rect(r.x, r.y, r.w, r.h, if *k == Key::Enter { t.accent } else { t.panel });
        let tw = draw::text_w_font(l, &font::SMALL);
        cv.text_font(l, r.x + (r.w.saturating_sub(tw)) / 2, r.y + (r.h.saturating_sub(font::SMALL.line_h as usize)) / 2, &font::SMALL, if *k == Key::Enter { t.bg } else { t.text });
        ui.hit(r, *k);
        x += w + pad / 4;
    }
}

/// Full repaint of the current tab.
pub fn render(cv: &Canvas, ui: &mut Ui, info: &Info, status: &str) {
    crate::screen::cursor_lift(); // the mouse's cursor off the buffer while it is painted
    ui.nhits = 0;
    let f = header(cv, ui, info, status);
    match ui.tab {
        0 | 1 => desk_body(cv, ui, &f),
        2 => pinpad(cv, ui, &f),
        3 => term(cv, ui, &f),
        5 => boot_screen(cv, ui, &f),
        _ => home(cv, ui, info, &f),
    }
    crate::screen::cursor_redraw();
}

fn desk_body(cv: &Canvas, ui: &mut Ui, f: &Frame) {
    let area = Rect { x: 0, y: f.body_y, w: cv.w, h: cv.h.saturating_sub(f.body_y) };
    crate::desk::render(cv, ui.theme(), area);
}

/// DESK body only (scrolling): header and status stay as drawn.
pub fn render_desk(cv: &Canvas, ui: &mut Ui) {
    let pad = (cv.w / 40).max(8);
    let (rects, _) = draw::tab_rects(cv, &crate::repl::TABS);
    let status_y = rects[0].y + rects[0].h + pad;
    let body_y = status_y + font::UI.line_h as usize + pad;
    let area = Rect { x: 0, y: body_y, w: cv.w, h: cv.h.saturating_sub(body_y) };
    crate::screen::cursor_lift();
    crate::desk::render(cv, ui.theme(), area);
    crate::screen::cursor_redraw();
}

/// Status line only (no flicker on the single buffer).
pub fn render_status(cv: &Canvas, ui: &Ui, status: &str) {
    let t = ui.theme();
    let pad = (cv.w / 40).max(8);
    let (rects, _) = draw::tab_rects(cv, &crate::repl::TABS);
    let status_y = rects[0].y + rects[0].h + pad;
    crate::screen::cursor_lift();
    cv.rect(pad, status_y, cv.w.saturating_sub(2 * pad), font::UI.line_h as usize, t.bg);
    cv.text_font(status, pad, status_y, &font::UI, t.text);
    crate::screen::cursor_redraw();
}

/// A finger-down at (x, y) in canvas coordinates.
/// A byte from a USB keyboard while HOM3OS's own screens are up: the TERM
/// line or the PIN pad, as a tap on the touch keyboard would be.
pub fn usb_key(ui: &mut Ui, b: u8) -> Action {
    let key = match b {
        b'\r' | b'\n' => Key::Enter,
        0x08 | 0x7F => Key::Backspace,
        b' ' => Key::Space,
        0x20..=0x7E => Key::Char(b),
        _ => return Action::None,
    };
    if ui.tab == 2 {
        if let Key::Char(c) = key {
            if !c.is_ascii_digit() {
                return Action::None;
            }
        }
        pin_key(ui, key)
    } else if ui.tab == 3 {
        term_key(ui, key)
    } else {
        Action::None
    }
}

pub fn tap(cv: &Canvas, ui: &mut Ui, x: usize, y: usize) -> Action {
    if let Some(i) = draw::tab_at(cv, &crate::repl::TABS, x, y) {
        if crate::screen::gated() {
            return Action::None; // the PIN gate (welcome or lock): no tab until it opens
        }
        if i == 0 && (crate::screen::suspended() || crate::hdmiout::away()) {
            return Action::Resume;
        }
        files_close(); // a tab tapped: SYS opens on its cards again
        ui.stick_view = false; // and BOOT on its cards
        ui.tab = i;
        return Action::Tab(i);
    }
    if ui.tab <= 1 {
        crate::desk::press(x, y);
        return Action::DeskPress;
    }
    let mut key = Key::None;
    let mut at = NO_HIT.0;
    for (r, k) in ui.hits[..ui.nhits].iter() {
        if x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h {
            key = *k;
            at = *r;
            break;
        }
    }
    match key {
        Key::None => Action::None,
        Key::Theme => Action::Repaint, // the theme is the app's (Settings > Appearance)
        Key::Files => {
            files_open();
            Action::Repaint
        }
        Key::Background => {
            files_open();
            fv().note = NOTE_PICK;
            Action::Repaint
        }
        Key::FileBackground => {
            // the copy from the stick takes a moment: the button says so first
            // (this buffer is the one on the panel), then the view is drawn again
            let t = ui.theme();
            let pad = (cv.w / 40).max(8);
            crate::screen::cursor_lift();
            cv.rect(at.x, at.y, at.w, at.h, t.panel);
            cv.frame_rect(at.x, at.y, at.w, at.h, t.dim);
            cv.text_font("Copying...", at.x + pad / 2, at.y + pad / 4, &font::UI, t.dim);
            crate::screen::cursor_redraw();
            files_background();
            Action::Repaint
        }
        Key::FilesBack => {
            files_back();
            Action::Repaint
        }
        Key::FileRow(i) => {
            files_row(i as usize);
            Action::Repaint
        }
        Key::FilesMore(next) => {
            files_more(next);
            Action::Repaint
        }
        Key::Stick => {
            ui.stick_view = true;
            Action::Stick(0)
        }
        Key::StickBack => {
            ui.stick_view = false;
            Action::Repaint
        }
        Key::StickUpdate | Key::StickBackup => {
            let want = if key == Key::StickUpdate { 8 } else { 9 };
            let now = crate::time::uptime_ms_raw();
            if ui.power_armed == want && now.saturating_sub(ui.armed_ms) <= POWER_CONFIRM_MS {
                ui.power_armed = 0;
                Action::Stick(if want == 8 { 1 } else { 2 })
            } else {
                ui.power_armed = want;
                ui.armed_ms = now;
                Action::Repaint
            }
        }
        Key::Vm => Action::Vm,
        Key::VmWindow => Action::VmWindow,
        Key::Desktop => Action::Desktop,
        Key::Usb(n) => Action::Usb(n),
        Key::Cpus => Action::Cpus,
        Key::Monitor => Action::Monitor,
        Key::Restart | Key::Shutdown | Key::Linux | Key::LinuxMonitor | Key::VmStop | Key::LinuxKde | Key::BackgroundOriginal => {
            let want = match key {
                Key::Restart => 1,
                Key::Shutdown => 2,
                Key::Linux => 3,
                Key::LinuxMonitor => 4,
                Key::LinuxKde => 6,
                Key::BackgroundOriginal => 7,
                _ => 5,
            };
            let now = crate::time::uptime_ms_raw();
            if ui.power_armed == want && now.saturating_sub(ui.armed_ms) <= POWER_CONFIRM_MS {
                ui.power_armed = 0;
                match want {
                    3 => Action::Linux,
                    4 => Action::LinuxMonitor,
                    5 => Action::VmStop,
                    6 => Action::LinuxKde,
                    7 => {
                        // the user's own picture out of the overlay: the image's own shows again
                        crate::wallpaper::reset();
                        Action::Repaint
                    }
                    _ => Action::Power(want == 1),
                }
            } else {
                ui.power_armed = want;
                ui.armed_ms = now;
                Action::Repaint
            }
        }
        _ if ui.tab == 2 => pin_key(ui, key),
        _ => term_key(ui, key),
    }
}

fn pin_key(ui: &mut Ui, key: Key) -> Action {
    match key {
        Key::Char(c) => {
            if ui.pin_len < 6 {
                ui.pin[ui.pin_len] = c;
                ui.pin_len += 1;
            }
            if ui.pin_state == PinState::Wrong {
                ui.pin_state = PinState::Locked;
            }
        }
        Key::Clear => ui.pin_len = 0,
        Key::Enter => {
            if ui.pin_len == 6 {
                let pin = ui.pin;
                ui.pin_len = 0;
                match ui.pin_state {
                    PinState::Unset => {
                        ui.pin_set = pin;
                        ui.pin_set_len = 6;
                        ui.pin_state = PinState::Confirm;
                    }
                    PinState::Confirm => {
                        if pin == ui.pin_set {
                            ui.pin_state = PinState::Unlocked;
                            return Action::PinSet(pin);
                        }
                        ui.pin_state = PinState::Unset;
                    }
                    PinState::Locked | PinState::Wrong => return Action::PinTry(pin),
                    PinState::Unlocked => ui.pin_state = PinState::Locked,
                }
            }
        }
        _ => {}
    }
    Action::Repaint
}

impl Ui {
    /// Session fallback when no card holds a record.
    pub fn session_verify(&self, pin: &[u8; 6]) -> bool {
        self.pin_set_len == 6 && self.pin_set == *pin
    }
}

fn term_key(ui: &mut Ui, key: Key) -> Action {
    match key {
        Key::Char(c) => {
            if ui.input_len < 63 {
                ui.input[ui.input_len] = c;
                ui.input_len += 1;
            }
            ui.shift = false;
        }
        Key::Space => {
            if ui.input_len < 63 {
                ui.input[ui.input_len] = b' ';
                ui.input_len += 1;
            }
        }
        Key::Backspace => ui.input_len = ui.input_len.saturating_sub(1),
        Key::Shift => ui.shift = !ui.shift,
        Key::Sym => ui.sym = !ui.sym,
        Key::PgUp => ui.term_scroll += 8,
        Key::PgDn => ui.term_scroll = ui.term_scroll.saturating_sub(8),
        Key::Enter => {
            let line = ui.input;
            let n = ui.input_len;
            ui.input_len = 0;
            return Action::Command(line, n);
        }
        _ => {}
    }
    Action::Repaint
}

// ---------------------------------------------------------------- SYS > Storage: files
// The sticks' files on HOM3OS's own screen, read-only like the mount
// (media.rs): the volumes, then folders a page at a time, then a file's
// first bytes as text. The stick is read only when a row is tapped, never
// while drawing; a stick pulled (or replaced in its slot) while shown sends
// the view back to the volumes. Names are shown in the panel's ASCII font,
// one '?' per character it cannot draw (TERM's `fs ls` prints them whole).

const FILE_ROWS: usize = 12;
const FNAME_MAX: usize = 60;
const PREVIEW_MAX: usize = 1536;
const FILE_DEPTH: usize = 8;

#[derive(Clone, Copy)]
struct FRow {
    name: [u8; FNAME_MAX],
    len: usize,
    dir: bool,
    size: u64,
    node: crate::media::Node,
    /// at the top: the volume this row opens
    vol: u8,
}

const NO_NODE: crate::media::Node = crate::media::Node { vol: 0, dir: false, first: 0, size: 0, nofat: false, root: false };
const NO_FROW: FRow = FRow { name: [0; FNAME_MAX], len: 0, dir: false, size: 0, node: NO_NODE, vol: 0 };

struct Files {
    active: bool,
    /// 0: the volumes (/media); n: n folders deep, the last at stack[n - 1]
    depth: usize,
    stack: [crate::media::Node; FILE_DEPTH],
    /// the page shown at each depth, kept for the way back up
    start_at: [u32; FILE_DEPTH + 1],
    path: [u8; 96],
    path_len: usize,
    path_at: [usize; FILE_DEPTH + 1],
    vol: u8,
    gen: u32,
    rows: [FRow; FILE_ROWS],
    nrows: usize,
    more: bool,
    open: bool,
    opened: FRow,
    preview: [u8; PREVIEW_MAX],
    preview_len: usize,
    note: &'static str,
}

const NO_FILES: Files = Files {
    active: false,
    depth: 0,
    stack: [NO_NODE; FILE_DEPTH],
    start_at: [0; FILE_DEPTH + 1],
    path: [0; 96],
    path_len: 0,
    path_at: [0; FILE_DEPTH + 1],
    vol: 0,
    gen: 0,
    rows: [NO_FROW; FILE_ROWS],
    nrows: 0,
    more: false,
    open: false,
    opened: NO_FROW,
    preview: [0; PREVIEW_MAX],
    preview_len: 0,
    note: "",
};

/// The view's state: one view, driven by the main loop only.
static mut FILES: Files = NO_FILES;

fn fv() -> &'static mut Files {
    unsafe { &mut *core::ptr::addr_of_mut!(FILES) }
}

fn files_active() -> bool {
    fv().active
}

fn files_close() {
    fv().active = false;
}

/// A name for the panel's ASCII font: printable ASCII as it is, one '?' per
/// other character (a control byte, or a UTF-8 sequence's first byte).
fn ascii_name(src: &[u8], out: &mut [u8; FNAME_MAX]) -> usize {
    let mut n = 0;
    for &b in src {
        if n >= FNAME_MAX {
            break;
        }
        if (0x20..0x7F).contains(&b) {
            out[n] = b;
            n += 1;
        } else if b < 0x80 || b & 0xC0 != 0x80 {
            out[n] = b'?';
            n += 1;
        }
    }
    n
}

fn path_set(fs: &mut Files, s: &[u8]) {
    let n = s.len().min(fs.path.len());
    fs.path[..n].copy_from_slice(&s[..n]);
    fs.path_len = n;
}

fn path_push(fs: &mut Files, part: &[u8]) {
    let mut n = fs.path_len;
    if n < fs.path.len() {
        fs.path[n] = b'/';
        n += 1;
    }
    for &b in part {
        if n < fs.path.len() {
            fs.path[n] = b;
            n += 1;
        }
    }
    fs.path_len = n;
}

/// The volumes, from memory (no reads from the sticks).
fn load_top(fs: &mut Files) {
    fs.depth = 0;
    fs.open = false;
    fs.more = false;
    path_set(fs, b"/media");
    fs.path_at[0] = fs.path_len;
    let mut n = 0;
    for i in 0..crate::media::MAX_MEDIA {
        if n >= FILE_ROWS {
            break;
        }
        if let Some(v) = crate::media::volume(i) {
            let mut nb = Buf::new();
            nb.s("usb");
            nb.u(i as u64 + 1);
            if v.label_len > 0 {
                nb.s("  ");
                nb.s(core::str::from_utf8(&v.label[..v.label_len]).unwrap_or("?"));
            }
            nb.s("  ");
            nb.s(v.fs_name());
            let mut r = NO_FROW;
            r.len = ascii_name(&nb.b[..nb.n], &mut r.name);
            r.dir = true;
            r.size = v.bytes;
            r.vol = i as u8;
            fs.rows[n] = r;
            n += 1;
        }
    }
    fs.nrows = n;
}

/// The volume shown is still the one in its slot.
fn same_stick(fs: &Files) -> bool {
    matches!(crate::media::volume(fs.vol as usize), Some(v) if v.gen == fs.gen)
}

/// The page of the folder at the current depth (reads the stick). Needs depth >= 1.
fn load_dir(fs: &mut Files) {
    if fs.depth == 0 || !same_stick(fs) {
        load_top(fs);
        fs.note = "the stick was removed";
        return;
    }
    let d = fs.stack[fs.depth - 1];
    let start = fs.start_at[fs.depth];
    let mut rows = [NO_FROW; FILE_ROWS];
    let mut n = 0usize;
    let more = crate::media::list(&d, start, FILE_ROWS as u32, &mut |e: &crate::media::Ent| {
        if n < FILE_ROWS {
            let mut r = NO_FROW;
            r.len = ascii_name(&e.name[..e.len], &mut r.name);
            r.dir = e.node.dir;
            r.size = e.node.size;
            r.node = e.node;
            rows[n] = r;
            n += 1;
        }
    });
    fs.rows = rows;
    fs.nrows = n;
    fs.more = more;
}

fn files_open() {
    let fs = fv();
    fs.active = true;
    fs.note = "";
    load_top(fs);
}

/// A row tapped: a volume or a folder opens, a file shows its first bytes.
fn files_row(i: usize) {
    let fs = fv();
    fs.note = "";
    if fs.open || i >= fs.nrows {
        return;
    }
    let r = fs.rows[i];
    if fs.depth == 0 {
        let vi = r.vol as usize;
        match (crate::media::volume(vi), crate::media::root(vi)) {
            (Some(v), Some(root)) => {
                fs.vol = r.vol;
                fs.gen = v.gen;
                fs.stack[0] = root;
                fs.depth = 1;
                fs.start_at[1] = 0;
                let mut nb = Buf::new();
                nb.s("usb");
                nb.u(vi as u64 + 1);
                path_push(fs, &nb.b[..nb.n]);
                fs.path_at[1] = fs.path_len;
                load_dir(fs);
            }
            _ => fs.note = "the stick was removed",
        }
        return;
    }
    if r.dir {
        if fs.depth >= FILE_DEPTH {
            fs.note = "folders this deep: TERM, fs ls";
            return;
        }
        fs.stack[fs.depth] = r.node;
        fs.depth += 1;
        fs.start_at[fs.depth] = 0;
        path_push(fs, &r.name[..r.len]);
        fs.path_at[fs.depth] = fs.path_len;
        load_dir(fs);
        return;
    }
    if !same_stick(fs) {
        load_top(fs);
        fs.note = "the stick was removed";
        return;
    }
    let mut buf = [0u8; PREVIEW_MAX];
    let n = crate::media::read(&r.node, 0, &mut buf);
    fs.preview = buf;
    fs.preview_len = n;
    fs.opened = r;
    fs.open = true;
}

/// Back: out of a file, up a folder, out of the volume, out of the view.
fn files_back() {
    let fs = fv();
    fs.note = "";
    if fs.open {
        fs.open = false;
        return;
    }
    if fs.depth == 0 {
        fs.active = false;
        return;
    }
    fs.depth -= 1;
    if fs.depth == 0 {
        load_top(fs);
    } else {
        fs.path_len = fs.path_at[fs.depth];
        load_dir(fs);
    }
}

fn files_more(next: bool) {
    let fs = fv();
    fs.note = "";
    if fs.open || fs.depth == 0 {
        return;
    }
    let d = fs.depth;
    if next {
        if !fs.more {
            return;
        }
        fs.start_at[d] = fs.start_at[d].saturating_add(FILE_ROWS as u32);
    } else {
        if fs.start_at[d] == 0 {
            return;
        }
        fs.start_at[d] = fs.start_at[d].saturating_sub(FILE_ROWS as u32);
    }
    load_dir(fs);
}

/// What the files view says at its top when SYS > Background opened it, and
/// when a picture has just become the background; and, under a JPEG picture
/// that is too large to be one, why it has no button.
const NOTE_PICK: &str = "to change the background: open a JPEG picture, then Use as background";
const NOTE_SET: &str = "this is the background now: the app shows it from its next start (SYS > Restart)";
const NOTE_LARGE: &str = "over 8 MB: too large to be the background (a smaller copy of it will do)";

/// The JPEG picture that is open becomes the background (wallpaper.rs): a
/// copy from the stick into the overlay, a second or so. On a tap only, and
/// only from the stick the view was reading.
fn files_background() {
    let fs = fv();
    if !fs.open {
        return;
    }
    if !same_stick(fs) {
        load_top(fs);
        fs.note = "the stick was removed";
        return;
    }
    let r = fs.opened;
    fs.note = match crate::wallpaper::set(&r.node, &r.name[..r.len]) {
        Ok(_) => NOTE_SET,
        Err(why) => why,
    };
}

fn human(b: &mut Buf, n: u64) {
    if n < 1024 {
        b.u(n);
        b.s(" B");
    } else if n < 1024 * 1024 {
        b.u(n / 1024);
        b.s(" KB");
    } else if n < 1024 * 1024 * 1024 {
        b.u(n / (1024 * 1024));
        b.s(" MB");
    } else {
        b.u(n / (1024 * 1024 * 1024));
        b.s(" GB");
    }
}

/// The longest start of `s` that fits `avail` pixels.
fn fit_head<'a>(s: &'a str, avail: usize, fnt: &font::Font) -> &'a str {
    let mut k = s.len();
    while k > 0 && (!s.is_char_boundary(k) || draw::text_w_font(&s[..k], fnt) > avail) {
        k -= 1;
    }
    &s[..k]
}

/// The longest end of `s` that fits `avail` pixels; true when cut.
fn fit_tail<'a>(s: &'a str, avail: usize, fnt: &font::Font) -> (&'a str, bool) {
    let mut k = 0;
    while k < s.len() && (!s.is_char_boundary(k) || draw::text_w_font(&s[k..], fnt) > avail) {
        k += 1;
    }
    (&s[k..], k > 0)
}

/// Text, as far as the first bytes tell: no NUL, few other control bytes.
fn looks_like_text(d: &[u8]) -> bool {
    let mut odd = 0usize;
    for &b in d {
        if b == 0 {
            return false;
        }
        if b < 0x20 && b != b'\n' && b != b'\r' && b != b'\t' && b != 0x0C {
            odd += 1;
        }
    }
    odd * 50 <= d.len()
}

fn files_view(cv: &Canvas, ui: &mut Ui, f: &Frame) {
    let t = ui.theme();
    let pad = f.pad;
    let fs = fv();
    // from memory only: the volumes follow sticks coming and going, and a
    // stick pulled while its folder is shown sends the view back
    if fs.depth == 0 {
        load_top(fs);
    } else if !same_stick(fs) {
        load_top(fs);
        fs.note = "the stick was removed";
    }
    let line = font::UI.line_h as usize;
    let small = font::SMALL.line_h as usize;
    let bottom = cv.h.saturating_sub(pad);
    let mut y = f.body_y;
    // the bar: back, and where this is
    let label = if fs.depth == 0 && !fs.open { "< SYS" } else { "< Back" };
    let bw = draw::text_w_font(label, &font::UI) + pad;
    let bh = line + pad / 2;
    let back = Rect { x: pad, y, w: bw, h: bh };
    cv.rect(back.x, back.y, back.w, back.h, t.panel);
    cv.frame_rect(back.x, back.y, back.w, back.h, t.dim);
    cv.text_font(label, back.x + pad / 2, back.y + pad / 4, &font::UI, t.accent);
    ui.hit(back, Key::FilesBack);
    let px = back.x + back.w + pad;
    let path = core::str::from_utf8(&fs.path[..fs.path_len]).unwrap_or("/media");
    let dots = draw::text_w_font("..", &font::UI);
    let (tail, cut) = fit_tail(path, cv.w.saturating_sub(px + pad + dots), &font::UI);
    let mut tx = px;
    if cut {
        tx += cv.text_font("..", tx, back.y + pad / 4, &font::UI, t.dim);
    }
    cv.text_font(tail, tx, back.y + pad / 4, &font::UI, t.text);
    y += bh + pad / 2;
    if !fs.note.is_empty() {
        // what to do next, or that it is done, in the accent; what went wrong as a warning
        let good = fs.note == NOTE_PICK || fs.note == NOTE_SET;
        cv.text_font(fs.note, pad, y, &font::SMALL, if good { t.accent } else { t.warn });
        y += small + pad / 4;
    }
    if fs.open {
        files_preview(cv, ui, fs, pad, y, bottom);
        return;
    }
    let pager_h = line + pad / 2;
    let rows_bottom = bottom.saturating_sub(pager_h + pad / 2);
    let rh = (line + pad / 2).min(rows_bottom.saturating_sub(y) / FILE_ROWS).max(small + 4);
    if fs.nrows == 0 {
        let msg = if fs.depth == 0 { "no USB stick: one shows here when plugged in" } else { "(empty folder)" };
        cv.text_font(msg, pad, y, &font::SMALL, t.dim);
    }
    for i in 0..fs.nrows {
        let r = fs.rows[i];
        let rr = Rect { x: pad, y: y + i * rh, w: cv.w.saturating_sub(2 * pad), h: rh.saturating_sub(4) };
        cv.rect(rr.x, rr.y, rr.w, rr.h, t.panel);
        let mut sb = Buf::new();
        if r.dir && fs.depth > 0 {
            sb.s("folder");
        } else {
            human(&mut sb, r.size);
        }
        let sw = draw::text_w_font(sb.as_str(), &font::SMALL);
        cv.text_font(sb.as_str(), rr.x + rr.w.saturating_sub(sw + pad / 2), rr.y + rr.h.saturating_sub(small) / 2, &font::SMALL, t.dim);
        let name = core::str::from_utf8(&r.name[..r.len]).unwrap_or("?");
        let shown = fit_head(name, rr.w.saturating_sub(sw + 2 * pad), &font::UI);
        cv.text_font(shown, rr.x + pad / 2, rr.y + rr.h.saturating_sub(line) / 2, &font::UI, if r.dir { t.accent } else { t.text });
        ui.hit(rr, Key::FileRow(i as u8));
    }
    // a page at a time: previous / next
    let start = fs.start_at[fs.depth.min(FILE_DEPTH)];
    if fs.depth > 0 && (fs.more || start > 0) {
        let py = y + FILE_ROWS * rh + pad / 4;
        let half = cv.w.saturating_sub(3 * pad) / 2;
        let prev = Rect { x: pad, y: py, w: half, h: pager_h };
        let next = Rect { x: 2 * pad + half, y: py, w: half, h: pager_h };
        cv.rect(prev.x, prev.y, prev.w, prev.h, t.panel);
        cv.rect(next.x, next.y, next.w, next.h, t.panel);
        cv.text_font("< previous", prev.x + pad / 2, prev.y + pad / 4, &font::UI, if start > 0 { t.accent } else { t.dim });
        cv.text_font("next >", next.x + pad / 2, next.y + pad / 4, &font::UI, if fs.more { t.accent } else { t.dim });
        if start > 0 {
            ui.hit(prev, Key::FilesMore(false));
        }
        if fs.more {
            ui.hit(next, Key::FilesMore(true));
        }
    }
}

/// A file opened: its name, size, and its first bytes when they are text. A
/// JPEG picture can become the background from here (wallpaper.rs); drawing
/// tells one by the first bytes already read, the stick is not asked again.
fn files_preview(cv: &Canvas, ui: &mut Ui, fs: &Files, pad: usize, top: usize, bottom: usize) {
    let t = ui.theme();
    let line = font::UI.line_h as usize;
    let small = font::SMALL.line_h as usize;
    let mut y = top;
    let name = core::str::from_utf8(&fs.opened.name[..fs.opened.len]).unwrap_or("?");
    cv.text_font(fit_head(name, cv.w.saturating_sub(2 * pad), &font::UI), pad, y, &font::UI, t.accent);
    y += line + 4;
    let n = fs.preview_len;
    let data = &fs.preview[..n];
    let text = looks_like_text(data);
    let jpeg = crate::wallpaper::is_jpeg(data);
    let mut sb = Buf::new();
    human(&mut sb, fs.opened.size);
    if jpeg {
        sb.s(", a JPEG picture");
    } else if !text {
        sb.s(", not text: not shown here");
    } else if fs.opened.size > n as u64 {
        sb.s(", the first ");
        human(&mut sb, n as u64);
        sb.s(" below");
    }
    cv.text_font(sb.as_str(), pad, y, &font::SMALL, t.dim);
    y += small + pad / 2;
    if jpeg {
        if fs.opened.size > crate::wallpaper::MAX_BYTES {
            cv.text_font(NOTE_LARGE, pad, y, &font::SMALL, t.dim);
        } else if fs.note != NOTE_SET {
            let label = "Use as background";
            let b = Rect { x: pad, y, w: draw::text_w_font(label, &font::UI) + pad, h: line + pad / 2 };
            cv.rect(b.x, b.y, b.w, b.h, t.panel);
            cv.frame_rect(b.x, b.y, b.w, b.h, t.dim);
            cv.text_font(label, b.x + pad / 2, b.y + pad / 4, &font::UI, t.accent);
            ui.hit(b, Key::FileBackground);
        }
        return;
    }
    if !text {
        return;
    }
    // line by line, each cut to the width: tabs as spaces, other control
    // bytes and non-ASCII characters as '?', CR dropped
    let maxw = cv.w.saturating_sub(2 * pad);
    let mut lb = [0u8; 160];
    let mut ln = 0usize;
    let mut i = 0usize;
    while i <= n && y + small <= bottom {
        let b = if i == n { b'\n' } else { data[i] };
        if b == b'\n' {
            let s = core::str::from_utf8(&lb[..ln]).unwrap_or("?");
            cv.text_font(fit_head(s, maxw, &font::SMALL), pad, y, &font::SMALL, t.text);
            y += small;
            ln = 0;
        } else if b != b'\r' && ln < lb.len() {
            let c = if b == b'\t' {
                b' '
            } else if (0x20..0x7F).contains(&b) {
                b
            } else if b & 0xC0 == 0x80 {
                0 // a UTF-8 continuation byte: its character is already a '?'
            } else {
                b'?'
            };
            if c != 0 {
                lb[ln] = c;
                ln += 1;
            }
        }
        i += 1;
    }
}
