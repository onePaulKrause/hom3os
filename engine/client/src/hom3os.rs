//! HOM3OS platform: the panel, vsync and touch (/dev/hom3/screen, /dev/hom3/vsync,
//! /dev/input/event0), as docs/OS-ABI.md sets them out. The engine's unsafe code is the
//! three FFI calls here and the QuickJS bridge
//! (js.rs: the C runtime that runs the app's own page scripts, in this process).

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;

use crate::app::Touch;
use crate::gfx::{scr_h, scr_w};

const SCREEN_INFO: u64 = 0x8020_4801; // _IOR('H', 1, 32)
const SCREEN_PRESENT: u64 = 0x4018_4802; // _IOW('H', 2, 24)
const EVIOCSCLOCKID: u64 = 0x4004_45A0; // _IOW('E', 0xA0, int)
const SCREEN_BACKLIGHT: u64 = 0x4004_4803; // _IOW('H', 3, 4)
const O_NONBLOCK: i32 = 0o4000;
const EV_SYN: u16 = 0;
const EV_ABS: u16 = 3;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_WHEEL: u16 = 8;
/// HOM3OS's GAMES tile: the engine shows its GAMES screen (docs/OS-ABI.md, Keys)
const KEY_GAMES: u16 = 0x1a1;
/// HOM3OS's own screen went over the program's, and went away again (docs/OS-ABI.md, Keys)
const KEY_HIDDEN: u16 = 0x1a2;
const KEY_SHOWN: u16 = 0x1a3;
const BTN_RIGHT: u16 = 0x111;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const BTN_MIDDLE: u16 = 0x112;

/// Linux key codes to characters, US layout: (code, plain, shifted).
const KEYMAP: &[(u16, &str, &str)] = &[
    (2, "1", "!"), (3, "2", "@"), (4, "3", "#"), (5, "4", "$"), (6, "5", "%"), (7, "6", "^"), (8, "7", "&"), (9, "8", "*"),
    (10, "9", "("), (11, "0", ")"), (12, "-", "_"), (13, "=", "+"), (16, "q", "Q"), (17, "w", "W"), (18, "e", "E"),
    (19, "r", "R"), (20, "t", "T"), (21, "y", "Y"), (22, "u", "U"), (23, "i", "I"), (24, "o", "O"), (25, "p", "P"),
    (26, "[", "{"), (27, "]", "}"), (30, "a", "A"), (31, "s", "S"), (32, "d", "D"), (33, "f", "F"), (34, "g", "G"),
    (35, "h", "H"), (36, "j", "J"), (37, "k", "K"), (38, "l", "L"), (39, ";", ":"), (40, "'", "\""), (41, "`", "~"),
    (43, "\\", "|"), (44, "z", "Z"), (45, "x", "X"), (46, "c", "C"), (47, "v", "V"), (48, "b", "B"), (49, "n", "N"),
    (50, "m", "M"), (51, ",", "<"), (52, ".", ">"), (53, "/", "?"), (57, " ", " "), (55, "*", "*"), (71, "7", "7"),
    (72, "8", "8"), (73, "9", "9"), (74, "-", "-"), (75, "4", "4"), (76, "5", "5"), (77, "6", "6"), (78, "+", "+"),
    (79, "1", "1"), (80, "2", "2"), (81, "3", "3"), (82, "0", "0"), (83, ".", "."), (98, "/", "/"),
];

fn key_text(code: u16, shift: bool, caps: bool) -> Option<String> {
    match code {
        28 | 96 => return Some("enter".to_string()),
        103 => return Some("up".to_string()),
        108 => return Some("down".to_string()),
        105 => return Some("left".to_string()),
        106 => return Some("right".to_string()),
        14 => return Some("back".to_string()),
        15 => return Some("tab".to_string()),
        1 => return Some("esc".to_string()),
        _ => {}
    }
    let (_, plain, shifted) = KEYMAP.iter().find(|(c, _, _)| *c == code)?;
    let letter = plain.len() == 1 && plain.as_bytes()[0].is_ascii_lowercase();
    let up = if letter { shift != caps } else { shift };
    Some(if up { shifted.to_string() } else { plain.to_string() })
}
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const ABS_MT_SLOT: u16 = 0x2F;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const MAX_RECTS: usize = 64;

const POLLIN: i16 = 1;

extern "C" {
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn sched_setaffinity(pid: i32, size: usize, mask: *const u8) -> i32;
    fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[repr(C)]
struct Present {
    addr: u64,
    stride: u32,
    nrects: u32,
    rects: u64,
}

pub struct Panel {
    screen: File,
    vsync: File,
    touch: File,
    /// the pointer (a USB mouse through HOM3OS): wheel and buttons; left clicks arrive as taps
    pointer: Option<File>,
    pointer_tried: u64,
    wheel: i32,
    buttons: Vec<String>,
    pub w: i32,
    pub h: i32,
    pub refresh_mhz: u32,
    pub vsync_kind: u32,
    /// backlight level when the client took the panel (0..255)
    pub backlight_full: u32,
    backlight_now: u32,
    last: Vec<u32>,
    slot: i32,
    slots: [(i32, i32, i32); 10], // tracking id, x, y
    primary: Option<(i32, i32)>,  // the finger the client follows (lowest active slot)
    shift: bool,
    /// Ctrl is held (with V it pastes, with C it copies; other keys with it type nothing)
    ctrl: bool,
    caps: bool,
    /// a key event arrived (a keyboard is attached): the client re-reads /dev/hom3/usb
    pub saw_key: bool,
    /// where HOM3OS has the mouse, on the panel (its pointer reports absolute places); `moved`
    /// says it changed since last asked (the monitor's dot follows it)
    pub mouse: (i32, i32),
    pub mouse_moved: bool,
    /// a native game is on the screen: fingers, keys and the mouse are told as they are
    /// (Touch::Fingers, Code, Mouse, Click) instead of as taps and typed characters
    raw: bool,
    /// the mouse's movement since last told, and whether HOM3OS sends movement itself (REL_X,
    /// REL_Y: it goes on at the screen's edge, where places stop)
    moved: (i32, i32),
    rel: bool,
    /// the slots whose contact is the mouse's left button (a click arrives as a tap at its place)
    clicked: [bool; 10],
    told: Vec<(i32, i32, i32)>,
    key_log: u32,
}

/// A contact this near the mouse's place, as it comes down, is its left button.
const CLICK_NEAR: i32 = 6;

impl Panel {
    pub fn open() -> Result<Panel, String> {
        let screen = OpenOptions::new().read(true).write(true).open("/dev/hom3/screen").map_err(|e| format!("screen: {}", e))?;
        let mut info = [0u32; 8];
        let rc = unsafe { ioctl(screen.as_raw_fd(), SCREEN_INFO, info.as_mut_ptr()) };
        if rc < 0 {
            return Err("SCREEN_INFO refused".to_string());
        }
        // the engine draws at whatever size the kernel reports (this board or the custom one)
        if !crate::gfx::set_panel(info[0] as i32, info[1] as i32) {
            return Err(format!("panel size {}x{} is out of range", info[0], info[1]));
        }
        let vsync = File::open("/dev/hom3/vsync").map_err(|e| format!("vsync: {}", e))?;
        let touch = OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open("/dev/input/event0").map_err(|e| format!("touch: {}", e))?;
        let pointer = OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open("/dev/input/event1").ok();
        if pointer.is_some() {
            eprintln!("engine: pointer on /dev/input/event1 (wheel scrolls, right button goes back)");
        }
        let monotonic: i32 = 1;
        unsafe {
            ioctl(touch.as_raw_fd(), EVIOCSCLOCKID, &monotonic as *const i32);
            let mask: [u8; 1] = [0xF0]; // CPUs 4-7: the A76s
            sched_setaffinity(0, 1, mask.as_ptr());
        }
        Ok(Panel {
            screen,
            vsync,
            touch,
            pointer,
            pointer_tried: 0,
            wheel: 0,
            buttons: Vec::new(),
            w: info[0] as i32,
            h: info[1] as i32,
            refresh_mhz: info[4],
            vsync_kind: info[5],
            backlight_full: if info[7] == 0 { 255 } else { info[7] },
            backlight_now: if info[7] == 0 { 255 } else { info[7] },
            last: Vec::new(),
            slot: 0,
            slots: [(-1, 0, 0); 10],
            primary: None,
            shift: false,
            ctrl: false,
            caps: false,
            saw_key: false,
            mouse: (info[0] as i32 / 2, info[1] as i32 / 2),
            mouse_moved: false,
            raw: false,
            moved: (0, 0),
            rel: false,
            clicked: [false; 10],
            told: Vec::new(),
            key_log: 0,
        })
    }

    pub fn raw(&self) -> bool {
        self.raw
    }

    /// Tell touches, keys and the mouse as they are (a game has the screen), or as taps and
    /// typed characters again. A finger that is down across the change starts nothing new.
    pub fn set_raw(&mut self, on: bool) {
        if on == self.raw {
            return;
        }
        self.raw = on;
        self.moved = (0, 0);
        self.wheel = 0;
        self.buttons.clear();
        self.clicked = [false; 10];
        let down: Vec<(i32, i32, i32)> = self.slots.iter().filter(|s| s.0 >= 0).copied().collect();
        self.primary = if on { None } else { down.first().map(|s| (s.1, s.2)) };
        self.told = Vec::new();
    }

    /// Copy only the rows that changed since the last present (up to 64 bands).
    pub fn present(&mut self, px: &[u32]) -> Result<usize, String> {
        let w = scr_w() as usize;
        let mut rects: Vec<u32> = Vec::new();
        if self.last.len() != px.len() {
            rects.extend_from_slice(&[0, 0, scr_w() as u32, scr_h() as u32]);
        } else {
            let mut y = 0usize;
            while y < scr_h() as usize {
                if px[y * w..(y + 1) * w] != self.last[y * w..(y + 1) * w] {
                    let y0 = y;
                    while y < scr_h() as usize && px[y * w..(y + 1) * w] != self.last[y * w..(y + 1) * w] {
                        y += 1;
                    }
                    rects.extend_from_slice(&[0, y0 as u32, scr_w() as u32, (y - y0) as u32]);
                } else {
                    y += 1;
                }
            }
            if rects.len() / 4 > MAX_RECTS {
                rects = vec![0, 0, scr_w() as u32, scr_h() as u32];
            }
        }
        let n = rects.len() / 4;
        if n == 0 {
            return Ok(0);
        }
        let arg = Present { addr: px.as_ptr() as u64, stride: (scr_w() * 4) as u32, nrects: n as u32, rects: rects.as_ptr() as u64 };
        let rc = unsafe { ioctl(self.screen.as_raw_fd(), SCREEN_PRESENT, &arg as *const Present) };
        if rc < 0 {
            return Err("SCREEN_PRESENT refused".to_string());
        }
        self.last = px.to_vec();
        Ok(n)
    }

    /// Block until the next frame; returns (frame count, monotonic ns).
    pub fn wait_frame(&mut self) -> Result<(u64, u64), String> {
        let mut b = [0u8; 16];
        self.vsync.read_exact(&mut b).map_err(|e| format!("vsync: {}", e))?;
        let mut c = [0u8; 8];
        c.copy_from_slice(&b[0..8]);
        let mut t = [0u8; 8];
        t.copy_from_slice(&b[8..16]);
        Ok((u64::from_le_bytes(c), u64::from_le_bytes(t)))
    }

    /// Set the backlight, 0 (off) to 255. The kernel restores the shell's level on hand-back.
    pub fn backlight(&mut self, level: u32) -> Result<(), String> {
        let lv: u32 = level.min(255);
        if lv == self.backlight_now {
            return Ok(());
        }
        let rc = unsafe { ioctl(self.screen.as_raw_fd(), SCREEN_BACKLIGHT, &lv as *const u32) };
        if rc < 0 {
            return Err("SCREEN_BACKLIGHT refused".to_string());
        }
        self.backlight_now = lv;
        Ok(())
    }

    pub fn backlight_level(&self) -> u32 {
        self.backlight_now
    }

    /// The kernel refused a backlight change: take the level as given and stop asking.
    pub fn assume_backlight(&mut self, lv: u32) {
        self.backlight_now = lv;
    }

    /// The next present sends the whole frame (the panel may have shown something else).
    pub fn force_full(&mut self) {
        self.last.clear();
    }

    /// Sleep until touch input arrives or timeout_ms passes (idle costs nothing).
    /// Ok(true) = input is waiting. Err = poll is not available: wait per frame instead.
    pub fn wait_touch(&mut self, timeout_ms: i32) -> Result<bool, String> {
        let mut fds = [PollFd { fd: self.touch.as_raw_fd(), events: POLLIN, revents: 0 }, PollFd { fd: -1, events: POLLIN, revents: 0 }];
        let n = match &self.pointer {
            Some(p) => {
                fds[1].fd = p.as_raw_fd();
                2
            }
            None => 1,
        };
        let rc = unsafe { poll(fds.as_mut_ptr(), n as u64, timeout_ms) };
        if rc < 0 {
            return Err("poll refused".to_string());
        }
        Ok(rc > 0)
    }

    /// The pointer device, opened when it appears (a mouse plugged in later); tried every 2 s.
    pub fn pointer_check(&mut self, now_ms: u64) {
        if self.pointer.is_none() && now_ms.saturating_sub(self.pointer_tried) >= 2000 {
            self.pointer_tried = now_ms;
            if let Ok(f) = OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open("/dev/input/event1") {
                eprintln!("engine: pointer on /dev/input/event1 (wheel scrolls, right button goes back)");
                self.pointer = Some(f);
            }
        }
    }

    /// Wheel notches and buttons from the pointer since last asked (left clicks arrive as taps
    /// on the touch screen, so they are not repeated here); its place is kept in `mouse` (HOM3OS
    /// draws it on the panel; the engine draws it when the monitor is the screen).
    pub fn pointer_events(&mut self) -> Vec<Touch> {
        let mut out = Vec::new();
        let mut buf = [0u8; 24 * 64];
        let f = match self.pointer.as_mut() {
            Some(f) => f,
            None => return out,
        };
        let mut reads = 0;
        loop {
            reads += 1;
            if reads > 16 {
                break;
            }
            let n = match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(19) {
                        self.pointer = None; // unplugged (ENODEV): opened again when it returns
                    }
                    break;
                }
            };
            let mut off = 0;
            while off + 24 <= n {
                let typ = u16::from_le_bytes([buf[off + 16], buf[off + 17]]);
                let code = u16::from_le_bytes([buf[off + 18], buf[off + 19]]);
                let val = i32::from_le_bytes([buf[off + 20], buf[off + 21], buf[off + 22], buf[off + 23]]);
                off += 24;
                if typ == EV_ABS && (code == ABS_X || code == ABS_Y) {
                    if code == ABS_X {
                        if !self.rel {
                            self.moved.0 += val - self.mouse.0;
                        }
                        self.mouse.0 = val;
                    } else {
                        if !self.rel {
                            self.moved.1 += val - self.mouse.1;
                        }
                        self.mouse.1 = val;
                    }
                    self.mouse_moved = true;
                } else if typ == EV_REL && (code == REL_X || code == REL_Y) {
                    if !self.rel {
                        self.rel = true;
                        self.moved = (0, 0);
                    }
                    if code == REL_X {
                        self.moved.0 += val;
                    } else {
                        self.moved.1 += val;
                    }
                } else if self.raw && typ == EV_KEY && (code == BTN_RIGHT || code == BTN_MIDDLE) && val != 2 {
                    out.push(Touch::Click(if code == BTN_RIGHT { 2 } else { 1 }, val != 0, self.mouse.0, self.mouse.1));
                } else if typ == EV_REL && code == REL_WHEEL {
                    self.wheel += val;
                } else if typ == EV_KEY && val == 1 && (code == BTN_RIGHT || code == BTN_MIDDLE) {
                    self.buttons.push(if code == BTN_RIGHT { "right".to_string() } else { "middle".to_string() });
                } else if typ == EV_SYN && code == SYN_REPORT {
                    if self.raw && self.moved != (0, 0) {
                        out.push(Touch::Mouse(self.moved.0, self.moved.1, self.mouse.0, self.mouse.1));
                    }
                    self.moved = (0, 0);
                    if self.wheel != 0 {
                        out.push(Touch::Wheel(self.wheel));
                        self.wheel = 0;
                    }
                    for b in self.buttons.drain(..) {
                        out.push(Touch::Button(b));
                    }
                }
            }
            if n < buf.len() {
                break;
            }
        }
        out
    }

    /// Every contact as it is, the mouse's click told apart from the fingers.
    fn report_raw(&mut self, out: &mut Vec<Touch>) {
        let mut now: Vec<(i32, i32, i32)> = Vec::new();
        for i in 0..self.slots.len() {
            let (id, x, y) = self.slots[i];
            if id < 0 {
                if std::mem::take(&mut self.clicked[i]) {
                    out.push(Touch::Click(0, false, x, y));
                }
                continue;
            }
            let new = !self.clicked[i] && !self.told.iter().any(|t| t.0 == id);
            if new && self.pointer.is_some() && (x - self.mouse.0).abs() <= CLICK_NEAR && (y - self.mouse.1).abs() <= CLICK_NEAR {
                self.clicked[i] = true;
                out.push(Touch::Click(0, true, x, y));
            }
            if !self.clicked[i] {
                now.push((id, x, y));
            }
        }
        if now != self.told {
            self.told = now.clone();
            out.push(Touch::Fingers(now));
        }
    }

    /// Multitouch protocol B -> Down/Move/Up of the primary finger.
    pub fn touches(&mut self) -> Vec<Touch> {
        let mut out: Vec<Touch> = Vec::new();
        let mut buf = [0u8; 24 * 64];
        let mut reads = 0;
        loop {
            reads += 1;
            if reads > 16 {
                break; // the rest next frame: a flood of events must not hold the loop
            }
            let n = match self.touch.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => break, // WouldBlock: nothing more this frame
            };
            let mut off = 0;
            while off + 24 <= n {
                let typ = u16::from_le_bytes([buf[off + 16], buf[off + 17]]);
                let code = u16::from_le_bytes([buf[off + 18], buf[off + 19]]);
                let val = i32::from_le_bytes([buf[off + 20], buf[off + 21], buf[off + 22], buf[off + 23]]);
                off += 24;
                if typ == EV_KEY && code < 0x100 && self.key_log < 8 {
                    self.key_log += 1;
                    eprintln!("engine: key event code {} value {}", code, val);
                }
                if typ == EV_KEY && code == KEY_GAMES {
                    if val == 1 {
                        out.push(Touch::Key("games".to_string()));
                    }
                } else if typ == EV_KEY && (code == KEY_HIDDEN || code == KEY_SHOWN) {
                    if val == 1 {
                        out.push(Touch::Key(if code == KEY_HIDDEN { "hidden" } else { "shown" }.to_string()));
                    }
                } else if typ == EV_KEY && code < 0x100 && self.raw {
                    match code {
                        42 | 54 => self.shift = val != 0,
                        29 | 97 => self.ctrl = val != 0,
                        _ => {}
                    }
                    if val != 2 {
                        out.push(Touch::Code(code as i32, val != 0));
                    }
                    self.saw_key = true;
                } else if typ == EV_KEY && code < 0x100 {
                    // a keyboard key (codes from 0x100 are buttons: BTN_TOUCH and the like)
                    match code {
                        42 | 54 => self.shift = val != 0,
                        29 | 97 => self.ctrl = val != 0,
                        // Ctrl+V and Ctrl+C: paste into, and copy from, the field with the keyboard
                        47 if self.ctrl => {
                            if val == 1 {
                                out.push(Touch::Key("paste".to_string()));
                            }
                        }
                        46 if self.ctrl => {
                            if val == 1 {
                                out.push(Touch::Key("copy".to_string()));
                            }
                        }
                        // Ctrl+M: the monitor becomes the screen, or the panel again
                        50 if self.ctrl => {
                            if val == 1 {
                                out.push(Touch::Key("screen".to_string()));
                            }
                        }
                        // Ctrl+G: the GAMES screen
                        34 if self.ctrl => {
                            if val == 1 {
                                out.push(Touch::Key("games".to_string()));
                            }
                        }
                        _ if self.ctrl => {}
                        58 => {
                            if val == 1 {
                                self.caps = !self.caps;
                            }
                        }
                        _ => {
                            if val == 1 || val == 2 {
                                if let Some(k) = key_text(code, self.shift, self.caps) {
                                    // a held Enter must not submit the next page too
                                    let once = k == "enter" || k == "tab" || k == "esc";
                                    if val == 1 || !once {
                                        out.push(Touch::Key(k));
                                    }
                                }
                            } else if val == 0 {
                                // released: games hold keys (a page's own forms never see this)
                                if let Some(k) = key_text(code, false, false) {
                                    out.push(Touch::KeyUp(k));
                                }
                            }
                        }
                    }
                    self.saw_key = true;
                } else if typ == EV_ABS {
                    match code {
                        ABS_MT_SLOT => self.slot = val.max(0).min(9),
                        ABS_MT_TRACKING_ID => self.slots[self.slot as usize].0 = val,
                        ABS_MT_POSITION_X => self.slots[self.slot as usize].1 = val,
                        ABS_MT_POSITION_Y => self.slots[self.slot as usize].2 = val,
                        _ => {}
                    }
                } else if typ == EV_SYN && code == SYN_DROPPED {
                    // the kernel's queue overflowed: forget every contact; a finger still down
                    // reappears with its next report
                    for s in self.slots.iter_mut() {
                        s.0 = -1;
                    }
                    if self.raw {
                        for c in self.clicked.iter_mut() {
                            if std::mem::take(c) {
                                out.push(Touch::Click(0, false, self.mouse.0, self.mouse.1));
                            }
                        }
                        if !self.told.is_empty() {
                            self.told.clear();
                            out.push(Touch::Fingers(Vec::new()));
                        }
                    }
                    if let Some((x, y)) = self.primary {
                        out.push(Touch::Up(x, y));
                    }
                    self.primary = None;
                } else if typ == EV_SYN && code == SYN_REPORT && self.raw {
                    self.report_raw(&mut out);
                } else if typ == EV_SYN && code == SYN_REPORT {
                    let now = self.slots.iter().find(|s| s.0 >= 0).map(|s| (s.1, s.2));
                    match (self.primary, now) {
                        (None, Some((x, y))) => out.push(Touch::Down(x, y)),
                        (Some(_), Some((x, y))) => out.push(Touch::Move(x, y)),
                        (Some((x, y)), None) => out.push(Touch::Up(x, y)),
                        (None, None) => {}
                    }
                    self.primary = now;
                }
            }
            if n < buf.len() {
                break;
            }
        }
        out
    }
}


// ------------------------------------------------------------------ RGA (/dev/hom3/rga)
// The kernel's 2D block (docs/OS-ABI.md, The 2D block): synchronous batches of 80-byte records.
// The engine
// uses COPY between two buffers for scrolling; it is enabled only after a self-test at start
// (a COPY on a test pattern compared with the CPU's own copy). Any refusal: the CPU path.

const RGA_INFO: u64 = 0x8020_5201; // _IOR('R', 1, 32)
const RGA_RUN: u64 = 0x4010_5202; // _IOW('R', 2, 16)
pub const RGA_COPY: u32 = 2;
pub const RGA_XRGB8888: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RgaOp {
    pub op: u32,
    pub flags: u32,
    pub dst: u64,
    pub dst_stride: u32,
    pub dst_fmt: u32,
    pub dx: i32,
    pub dy: i32,
    pub dw: i32,
    pub dh: i32,
    pub src: u64,
    pub src_stride: u32,
    pub src_fmt: u32,
    pub sx: i32,
    pub sy: i32,
    pub sw: i32,
    pub sh: i32,
    pub color: u32,
    pub reserved: u32,
}

#[repr(C)]
struct RgaRun {
    ops: u64,
    count: u32,
    flags: u32,
}

static RGA_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
static RGA_FILE: std::sync::OnceLock<File> = std::sync::OnceLock::new();

fn rga_run(fd: i32, ops: &[RgaOp]) -> bool {
    let mut run = RgaRun { ops: ops.as_ptr() as u64, count: ops.len() as u32, flags: 0 };
    let rc = unsafe { ioctl(fd, RGA_RUN, &mut run as *mut RgaRun) };
    rc == 0
}

/// Open /dev/hom3/rga, read RGA_INFO, prove COPY against the CPU on a test pattern. Returns
/// the line to log; RGA COPY is used only when this passed.
pub fn rga_start() -> String {
    let f = match OpenOptions::new().read(true).write(true).open("/dev/hom3/rga") {
        Ok(f) => f,
        Err(_) => return "rga: not present; scrolling copies on the CPU".to_string(),
    };
    let fd = f.as_raw_fd();
    let mut info = [0u32; 8];
    let rc = unsafe { ioctl(fd, RGA_INFO, info.as_mut_ptr()) };
    if rc != 0 {
        return "rga: RGA_INFO refused; CPU".to_string();
    }
    if (info[3] as i32) < scr_w() || (info[4] as i32) < scr_h() {
        return format!("rga: limits {}x{} below the panel; CPU", info[3], info[4]);
    }
    // the self-test: a 96 x 40 pattern, one rectangle copied to an offset in another buffer
    let (w, h) = (96usize, 40usize);
    let src: Vec<u32> = (0..w * h).map(|i| ((i as u32).wrapping_mul(2654435761)) & 0x00FF_FFFF).collect();
    let mut dst: Vec<u32> = vec![0x0012_3456; w * h];
    let mut want = dst.clone();
    for y in 0..20 {
        for x in 0..50 {
            want[(y + 13) * w + x + 7] = src[(y + 5) * w + x + 3];
        }
    }
    let op = RgaOp {
        op: RGA_COPY,
        dst: dst.as_mut_ptr() as u64,
        dst_stride: (w * 4) as u32,
        dst_fmt: RGA_XRGB8888,
        dx: 7,
        dy: 13,
        dw: 50,
        dh: 20,
        src: src.as_ptr() as u64,
        src_stride: (w * 4) as u32,
        src_fmt: RGA_XRGB8888,
        sx: 3,
        sy: 5,
        sw: 50,
        sh: 20,
        ..Default::default()
    };
    if !rga_run(fd, &[op]) {
        return format!("rga: 0x{:08x} COPY refused by RGA_RUN (ops 0x{:x}, formats 0x{:x}, flags 0x{:x}); CPU",
                       info[0], info[1], info[2], info[6]);
    }
    // XRGB8888: the X byte is ignored by the panel and may be rewritten by the hardware; only
    // the colour bytes count, unless RGA_INFO flags bit 1 says X is preserved
    let mask: u32 = if info[6] & 2 != 0 { 0xFFFF_FFFF } else { 0x00FF_FFFF };
    let first_bad = dst.iter().zip(want.iter()).position(|(a, b)| (a & mask) != (b & mask));
    if let Some(i) = first_bad {
        let bad = dst.iter().zip(want.iter()).filter(|(a, b)| (*a & mask) != (*b & mask)).count();
        return format!(
            "rga: 0x{:08x} COPY XRGB8888 50x20 differs from the CPU in {} of {} pixels (compared 0x{:08x}); \
             first at ({}, {}): expected 0x{:08x} got 0x{:08x}; flags 0x{:x}; CPU",
            info[0], bad, w * h, mask, i % w, i / w, want[i], dst[i], info[6]
        );
    }
    let _ = RGA_FILE.set(f);
    RGA_FD.store(fd, std::sync::atomic::Ordering::Relaxed);
    format!(
        "rga: 0x{:08x} COPY proved against the CPU ({}), used for scrolling (ops 0x{:x}, formats 0x{:x}, flags 0x{:x})",
        info[0],
        if mask == 0xFFFF_FFFF { "all 32 bits" } else { "colour bytes; X not preserved" },
        info[1],
        info[2],
        info[6]
    )
}

/// Rows [sy, sy+rows) of src to rows [dy, dy+rows) of dst (both w wide): true when RGA did it.
pub fn rga_copy_rows(src: &[u32], dst: &mut [u32], w: usize, sy: usize, dy: usize, rows: usize) -> bool {
    let fd = RGA_FD.load(std::sync::atomic::Ordering::Relaxed);
    if fd < 0 || rows == 0 || (sy + rows) * w > src.len() || (dy + rows) * w > dst.len() {
        return false;
    }
    let op = RgaOp {
        op: RGA_COPY,
        dst: dst.as_mut_ptr() as u64,
        dst_stride: (w * 4) as u32,
        dst_fmt: RGA_XRGB8888,
        dx: 0,
        dy: dy as i32,
        dw: w as i32,
        dh: rows as i32,
        src: src.as_ptr() as u64,
        src_stride: (w * 4) as u32,
        src_fmt: RGA_XRGB8888,
        sx: 0,
        sy: sy as i32,
        sw: w as i32,
        sh: rows as i32,
        ..Default::default()
    };
    rga_run(fd, &[op])
}


/// /dev/hom3/usb (read-only text from the kernel): a line naming a keyboard means one is attached.
pub fn usb_keyboard() -> bool {
    match std::fs::read_to_string("/dev/hom3/usb") {
        Ok(t) => t.lines().any(|l| l.to_ascii_lowercase().contains("keyboard")),
        Err(_) => false,
    }
}


// ------------------------------------------------------------------ HDMI (/dev/hom3/hdmi)
// The monitor as a second surface: the same SCREEN_INFO and SCREEN_PRESENT as the panel, no
// touch. Opening it stops the kernel's mirror (black until the first present); closing or the
// program ending brings the mirror back. PRESENT paces itself to the monitor's frames. After
// a replug or a monitor swap the next PRESENT returns ESTALE and the fd polls readable until
// SCREEN_INFO is read again; with no monitor, INFO says 0 x 0 and PRESENT returns ENODEV.

pub const ESTALE: i32 = 116;
pub const ENODEV: i32 = 19;

pub struct Hdmi {
    file: File,
    pub w: i32,
    pub h: i32,
    /// SCREEN_INFO as HOM3OS last gave it (beside the size: what it says of the monitor)
    pub words: [u32; 8],
}

impl Hdmi {
    pub fn open() -> Result<Hdmi, String> {
        let file = OpenOptions::new().read(true).write(true).open("/dev/hom3/hdmi").map_err(|e| format!("{}", e))?;
        let mut h = Hdmi { file, w: 0, h: 0, words: [0; 8] };
        h.info();
        Ok(h)
    }

    /// Read the mode in use (0 x 0: no monitor). True when a monitor is there.
    pub fn info(&mut self) -> bool {
        let mut info = [0u32; 8];
        let rc = unsafe { ioctl(self.file.as_raw_fd(), SCREEN_INFO, info.as_mut_ptr()) };
        self.words = if rc < 0 { [0; 8] } else { info };
        let (w, h) = (info[0] as i32, info[1] as i32);
        if rc < 0 || !(240..=4096).contains(&w) || !(240..=4096).contains(&h) {
            self.w = 0;
            self.h = 0;
            return false;
        }
        self.w = w;
        self.h = h;
        true
    }

    /// The monitor changed (replug, swap): the fd is readable until SCREEN_INFO is read.
    pub fn changed(&self) -> bool {
        let mut p = PollFd { fd: self.file.as_raw_fd(), events: POLLIN, revents: 0 };
        let rc = unsafe { poll(&mut p, 1, 0) };
        rc > 0 && (p.revents & POLLIN) != 0
    }

    /// A whole frame (w x h, XRGB). Err(errno): ESTALE (mode changed), ENODEV (no monitor).
    pub fn present(&mut self, px: &[u32]) -> Result<(), i32> {
        if self.w <= 0 || px.len() != (self.w * self.h) as usize {
            return Err(ENODEV);
        }
        let rects: [u32; 4] = [0, 0, self.w as u32, self.h as u32];
        let arg = Present { addr: px.as_ptr() as u64, stride: (self.w * 4) as u32, nrects: 1, rects: rects.as_ptr() as u64 };
        let rc = unsafe { ioctl(self.file.as_raw_fd(), SCREEN_PRESENT, &arg as *const Present) };
        if rc < 0 {
            return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(ENODEV));
        }
        Ok(())
    }
}


// ------------------------------------------------------------------ sound (/dev/hom3/sound)
// The sound device (docs/OS-ABI.md, Sound): one writer (the engine's mixer,
// sound.rs), interleaved signed 16-bit stereo at 48000 Hz, a write that waits while the ring is
// full (that wait is the mixer's clock). Only the four calls are here; which output is used,
// the pace and what happens when an output goes is sound.rs's `Device`, which the PC checks
// drive too.

const SOUND_INFO: u64 = 0x8020_5301; // _IOR('S', 1, 32)
const SOUND_SET: u64 = 0x4010_5302; // _IOW('S', 2, 16)
const SOUND_STATE: u64 = 0x8010_5304; // _IOR('S', 4, 16)

struct SoundPort {
    file: File,
}

impl crate::sound::Port for SoundPort {
    fn info(&mut self) -> Option<[u32; 8]> {
        let mut info = [0u32; 8];
        let rc = unsafe { ioctl(self.file.as_raw_fd(), SOUND_INFO, info.as_mut_ptr()) };
        if rc != 0 {
            return None;
        }
        Some(info)
    }

    fn set(&mut self, set: [u32; 4]) -> bool {
        let rc = unsafe { ioctl(self.file.as_raw_fd(), SOUND_SET, set.as_ptr()) };
        rc == 0
    }

    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        use std::io::Write;
        (&self.file).write(bytes)
    }

    fn played(&mut self) -> Option<u64> {
        // frames played (u64), underruns (u32), flags (u32)
        let mut st = [0u64; 2];
        let rc = unsafe { ioctl(self.file.as_raw_fd(), SOUND_STATE, st.as_mut_ptr()) };
        if rc != 0 {
            return None;
        }
        Some(st[0])
    }
}

/// Open /dev/hom3/sound and start the mixer's thread on it. Returns the line to log; without
/// the device (or one that cannot do 48000 Hz stereo) the mixer keeps its own time and what
/// the pages play is dropped.
pub fn sound_start() -> String {
    let file = match OpenOptions::new().write(true).open("/dev/hom3/sound") {
        Ok(f) => f,
        Err(e) => return format!("sound: /dev/hom3/sound did not open ({}): the pages' sound is made and dropped", e),
    };
    crate::sound::start_device(SoundPort { file })
}
