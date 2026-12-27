//! Bare-metal terminal: line buffer + command parser. The terminal requirement,
//! served natively — same UART that prints the boot log accepts commands.
//! Parsing is pure: bytes in, Action out.

pub const TABS: [&str; 6] = ["HOM3", "MESH", "VAULT", "TERM", "SYS", "BOOT"];
/// Which of them is the terminal.
pub const TERM: usize = 3;

pub enum Action {
    #[allow(dead_code)] // the no-action case
    None,
    /// `help`, or `help board` (true)
    Help(bool),
    Info,
    Uptime,
    Tab(usize),
    Redraw,
    Reboot,
    /// start the dual card's HOM3 Linux from here (SYS > Start HOM3 Linux)
    /// `vm`: start HOM3 Linux as a guest inside HOM3OS, or attach to it
    /// `linux running`: the display left running for Linux
    LinuxPanel,
    /// `linux monitor`: the whole machine's HOM3 Linux on the monitor alone
    LinuxMonitor,
    /// `linux desktop kde|gnome`: which desktop HOM3 Linux's login offers first
    LinuxDesktop(Option<bool>),
    /// `panel hold N`: the panel's link stopped N seconds, then video with nothing sent to the panel
    PanelHold(u32),
    /// `panel on`: a panel that is asked for, although its touch side is silent
    PanelOn,
    About,
    /// `emmc`: the module's eMMC as HOM3OS brought it up, and its partitions (emmc.rs)
    Emmc,
    /// `emmc check`, `emmc copy`, `emmc install`, `emmc loader`, `emmc
    /// restore`: HOM3 on the module's eMMC (install.rs; which: its CHECK, COPY,
    /// INSTALL or OVER, LOADER, RESTORE)
    EmmcRun(u8),
    /// `update`: HOM3OS from the stick labeled HOM3 (update.rs); `update check`: what it
    /// would do, nothing written
    Update(bool),
    /// `backup`: your files on HOM3 to the stick labeled HOM3 (update.rs)
    Backup,
    /// `mesh`: the HOM3 mesh as it stands (this board, its node, who it hears, messages)
    Mesh,
    /// `mesh send <text>`: a message to everyone on the mesh
    MeshSend([u8; LINE], usize),
    Security,
    Gospel,
    Verse,
    Chime,
    Vm,
    VmShell,
    VmScreen,
    VmWindow,
    VmBack,
    VmStop,
    VmInfo,
    /// `vm cpus N`: CPUs for the next HOM3 Linux inside HOM3OS (0: not a number)
    VmCpus(u8),
    /// `vm usb` (0: list), `vm usb give N`, `vm usb take N`: a USB device changes hands
    VmUsb(u8, Option<bool>),
    /// `vm show`: HOM3 Linux's own screen now, whatever is on it
    VmShow,
    Linux,
    /// `shutdown`: save the overlay, then power off
    Shutdown,
    /// `fan auto`: the fan follows the temperature again
    FanAuto,
    /// `temp`: temperatures, fan, over-temperature limits
    Temp,
    Random,
    /// `cpu`: each core cluster's clock and voltage
    Cpu,
    /// `boot`: 0 show the next system, 1 HOM3 Linux now, 2 HOM3OS next
    Boot(u8),
    /// `monitor panel` (Some(true)), `monitor app` (Some(false)), `monitor` (switch)
    Monitor(Option<bool>),
    Mmu,
    Disp,
    /// 0 = through the audio thread, 1 = blocking packed frames, 2 = blocking one word per channel
    Snd(u8),
    /// run the HDMI stages again
    Hdmi,
    /// HDMI + PHY register dump
    HdmiDump,
    Hpd,
    /// read a 32-bit register
    Rd(u64),
    /// write a 32-bit register
    Wr(u64, u32),
    /// bank, pin, state: 0 low, 1 high, 2 input
    Gpio(u32, u32, u8),
    /// I2C7: address, register
    I2cRd(u8, u8),
    /// I2C7: address, register, value
    I2cWr(u8, u8, u8),
    Led(bool),
    Touch,
    Ps,
    Irq,
    Gic,
    /// theme name bytes + length (0 = cycle)
    Theme([u8; 16], usize),
    SdInfo,
    SdRead(u64),
    HdmiForce(u8),
    GicAck,
    GicSgi,
    Store,
    Fan(u8),
    /// directory path on the image + length
    FsLs([u8; LINE], usize),
    /// `fs cat <file>`: print a file (first 2 KiB)
    FsCat([u8; LINE], usize),
    /// `fs stat`: overlay / cache statistics
    FsStat,
    /// `fs save` / `fs load` / `fs drop`: the overlay snapshot on the card
    FsSave,
    FsLoad,
    FsDrop,
    /// `recv <path> <bytes>`: base64 upload into the overlay
    Recv([u8; LINE], usize, u64),
    /// `trace on|off`: print failing system calls
    Trace(bool),
    /// `desk [path]`: open a native screen of the app on the DESK tab
    Desk([u8; LINE], usize),
    /// `cores`: start each other core once and report (first step of the multi-core work)
    Cores,
    /// `date`: show wall time and where it comes from
    Date,
    /// `date set YYYY-MM-DD HH:MM:SS`: set wall time and the clock chip (UTC)
    DateSet([u8; LINE], usize),
    /// python arguments (rest of the line) + length
    Py([u8; LINE], usize),
    /// the whole line after `run` (name, then arguments), and its length
    Run([u8; LINE], usize),
    /// `start <path> [args]`: run in the background
    Start([u8; LINE], usize),
    /// `app`: start the HOM3 app server (command from /etc/hom3os/app)
    App,
    /// `kill`: end the running program
    Kill,
    /// `http <path>`: GET from the app server over loopback
    Http([u8; LINE], usize),
    /// `net`: sockets
    Net,
    Vault,
    VaultReset,
    Unknown,
}

/// Longest command line (UART and on-screen terminal).
pub const LINE: usize = 240;

pub struct Repl {
    buf: [u8; LINE],
    len: usize,
}

impl Repl {
    pub const fn new() -> Self {
        Self { buf: [0; LINE], len: 0 }
    }

    /// The line as typed so far.
    pub fn typed(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Feed one received byte. Returns Some(Action) when a line completes.
    /// Echo handling is the caller's job (typing.rs; so this stays pure).
    pub fn feed(&mut self, b: u8) -> Option<Action> {
        match b {
            b'\r' | b'\n' => {
                let line = &self.buf[..self.len];
                let act = parse(line);
                self.len = 0;
                Some(act)
            }
            0x08 | 0x7f => {
                self.len = self.len.saturating_sub(1);
                None
            }
            0x20..=0x7e => {
                if self.len < self.buf.len() {
                    self.buf[self.len] = b;
                    self.len += 1;
                }
                None
            }
            _ => None,
        }
    }
}

/// Split into at most 4 space-separated tokens.
fn tokens(line: &[u8]) -> ([&[u8]; 4], usize) {
    let mut out: [&[u8]; 4] = [&[], &[], &[], &[]];
    let mut n = 0;
    let mut i = 0;
    while i < line.len() && n < 4 {
        while i < line.len() && line[i] == b' ' {
            i += 1;
        }
        let start = i;
        while i < line.len() && line[i] != b' ' {
            i += 1;
        }
        if i > start {
            out[n] = &line[start..i];
            n += 1;
        }
    }
    (out, n)
}

/// `0x1f` hex, `1f`-style bare hex only with the prefix; otherwise decimal.
pub fn num(t: &[u8]) -> Option<u64> {
    if t.is_empty() {
        return None;
    }
    let (digits, radix) = if t.len() > 2 && (t[0] == b'0') && (t[1] == b'x' || t[1] == b'X') {
        (&t[2..], 16u64)
    } else {
        (t, 10u64)
    };
    if digits.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &c in digits {
        let d = match c {
            b'0'..=b'9' => (c - b'0') as u64,
            b'a'..=b'f' if radix == 16 => (c - b'a' + 10) as u64,
            b'A'..=b'F' if radix == 16 => (c - b'A' + 10) as u64,
            _ => return None,
        };
        v = v.checked_mul(radix)?.checked_add(d)?;
    }
    Some(v)
}

pub fn parse(line: &[u8]) -> Action {
    let (t, n) = tokens(line);
    if n == 0 {
        return Action::Redraw;
    }
    let a1 = if n > 1 { num(t[1]) } else { None };
    let a2 = if n > 2 { num(t[2]) } else { None };
    let a3 = if n > 3 { num(t[3]) } else { None };
    match t[0] {
        b"help" | b"?" => Action::Help(t[1] == b"board"),
        b"about" => Action::About,
        // (a word that was not typed is an empty one here, never a missing one)
        b"emmc" => match t[1] {
            b"" => Action::Emmc,
            b"check" => Action::EmmcRun(crate::install::CHECK),
            b"copy" => Action::EmmcRun(crate::install::COPY),
            b"install" => match t[2] {
                b"" => Action::EmmcRun(crate::install::INSTALL),
                b"over" => Action::EmmcRun(crate::install::OVER),
                _ => Action::Unknown,
            },
            b"loader" => Action::EmmcRun(crate::install::LOADER),
            b"restore" => Action::EmmcRun(crate::install::RESTORE),
            _ => Action::Unknown,
        },
        b"update" => match t[1] {
            b"" => Action::Update(false),
            b"check" => Action::Update(true),
            _ => Action::Unknown,
        },
        b"backup" => Action::Backup,
        b"mesh" => match t.get(1).copied() {
            Some(b"send") => {
                // the text: everything after the word `send`, as typed
                let at = t[1].as_ptr() as usize - line.as_ptr() as usize + t[1].len();
                let (text, k) = rest_after(line, at);
                Action::MeshSend(text, k)
            }
            _ => Action::Mesh,
        },
        b"security" => Action::Security,
        b"jesus" | b"gospel" => Action::Gospel,
        b"verse" => Action::Verse,
        b"chime" => Action::Chime,
        b"info" => Action::Info,
        b"uptime" => Action::Uptime,
        b"redraw" | b"clear" => Action::Redraw,
        b"reboot" => Action::Reboot,
        b"linux" => match t.get(1).copied() {
            Some(b"desktop") => match t.get(2).copied() {
                Some(b"kde") | Some(b"plasma") => Action::LinuxDesktop(Some(true)),
                Some(b"gnome") => Action::LinuxDesktop(Some(false)),
                _ => Action::LinuxDesktop(None),
            },
            Some(b"monitor") => Action::LinuxMonitor, // the monitor alone: the panel's output off in the tree
            Some(b"running") => Action::LinuxPanel, // the panel's video left running for Linux to adopt
            _ => Action::Linux, // the panel kept set up by HOM3OS, the display handed over clean
        },
        b"monitor" => match t.get(1).copied() {
            Some(b"panel") | Some(b"linux") => Action::Monitor(Some(true)),
            Some(b"app") => Action::Monitor(Some(false)),
            Some(b"") | None => Action::Monitor(None),
            _ => Action::Unknown,
        },
        b"vm" => match t.get(1).copied() {
            Some(b"stop") => Action::VmStop,
            Some(b"info") => Action::VmInfo,
            Some(b"shell") => Action::VmShell,
            Some(b"screen") => Action::VmScreen,
            Some(b"window") => Action::VmWindow,
            Some(b"show") => Action::VmShow,
            Some(b"back") => Action::VmBack,
            Some(b"usb") => {
                let n = t.get(3).copied().and_then(num).filter(|n| *n >= 1 && *n <= 8).unwrap_or(0) as u8;
                match t.get(2).copied() {
                    Some(b"give") if n > 0 => Action::VmUsb(n, Some(true)),
                    Some(b"take") if n > 0 => Action::VmUsb(n, Some(false)),
                    _ => Action::VmUsb(0, None),
                }
            }
            Some(b"cpus") => Action::VmCpus(t.get(2).copied().and_then(num).filter(|n| *n <= 255).unwrap_or(0) as u8),
            _ => Action::Vm,
        },
        b"panel" => match t.get(1).copied() {
            Some(b"hold") => Action::PanelHold(t.get(2).copied().and_then(num).filter(|n| *n >= 1 && *n <= 120).unwrap_or(20) as u32),
            Some(b"on") => Action::PanelOn,
            _ => Action::Unknown,
        },
        b"shutdown" => Action::Shutdown,
        b"boot" => match t.get(1).copied() {
            Some(b"linux") => Action::Boot(1),
            Some(b"hom3os") => Action::Boot(2),
            _ => Action::Boot(0),
        },
        b"mmu" => Action::Mmu,
        b"disp" => Action::Disp,
        b"snd" => match t.get(1).copied() {
            Some(b"a") => Action::Snd(1),
            Some(b"b") => Action::Snd(2),
            _ => Action::Snd(0),
        },
        b"gic" => {
            if n > 1 && t[1] == b"ack" {
                Action::GicAck
            } else if n > 1 && t[1] == b"sgi" {
                Action::GicSgi
            } else {
                Action::Gic
            }
        }
        b"sd" => match (t[1], a2) {
            (b"rd", Some(l)) => Action::SdRead(l),
            _ => Action::SdInfo,
        },
        b"store" => Action::Store,
        b"fan" => match (a1, t.get(1).copied()) {
            (Some(p), _) if p <= 100 => Action::Fan(p as u8),
            (_, Some(b"auto")) => Action::FanAuto,
            _ => Action::Unknown,
        },
        b"temp" => Action::Temp,
        b"random" => Action::Random,
        b"cpu" => Action::Cpu,
        b"py" => {
            let (rest, n) = rest_after(line, 2);
            Action::Py(rest, n)
        }
        b"fs" => {
            if n > 1 && t[1] == b"stat" {
                return Action::FsStat;
            }
            if n > 1 && t[1] == b"save" {
                return Action::FsSave;
            }
            if n > 1 && t[1] == b"load" {
                return Action::FsLoad;
            }
            if n > 1 && t[1] == b"drop" {
                return Action::FsDrop;
            }
            if n > 2 && t[1] == b"cat" {
                let mut path = [0u8; LINE];
                let m = t[2].len().min(LINE);
                path[..m].copy_from_slice(&t[2][..m]);
                return Action::FsCat(path, m);
            }
            let mut path = [0u8; LINE];
            let src: &[u8] = if n > 2 { t[2] } else { &b"/"[..] };
            let m = src.len().min(LINE);
            path[..m].copy_from_slice(&src[..m]);
            Action::FsLs(path, m)
        }
        b"run" => {
            // everything after "run " verbatim: program name and its arguments
            let (rest, n) = rest_after(line, 3);
            if n == 0 {
                return Action::Unknown;
            }
            Action::Run(rest, n)
        }
        b"start" => {
            let (rest, n) = rest_after(line, 5);
            if n == 0 {
                return Action::Unknown;
            }
            Action::Start(rest, n)
        }
        b"recv" => match (n > 2, a2) {
            (true, Some(bytes)) => {
                let mut path = [0u8; LINE];
                let m = t[1].len().min(LINE);
                path[..m].copy_from_slice(&t[1][..m]);
                Action::Recv(path, m, bytes)
            }
            _ => Action::Unknown,
        },
        b"trace" => Action::Trace(!(n > 1 && t[1] == b"off")),
        b"cores" => Action::Cores,
        b"date" => {
            if n > 1 && t[1] == b"set" {
                let (rest, k) = rest_after(line, 8);
                Action::DateSet(rest, k)
            } else {
                Action::Date
            }
        }
        b"desk" => {
            let (mut rest, mut n) = rest_after(line, 4);
            if n == 0 {
                rest[..4].copy_from_slice(b"/ui/");
                n = 4;
            }
            Action::Desk(rest, n)
        }
        b"app" => Action::App,
        b"kill" => Action::Kill,
        b"net" => Action::Net,
        b"http" => {
            let (mut rest, mut n) = rest_after(line, 4);
            if n == 0 {
                rest[0] = b'/';
                n = 1;
            }
            Action::Http(rest, n)
        }
        b"vault" => {
            if t[1] == b"reset" {
                Action::VaultReset
            } else {
                Action::Vault
            }
        }
        b"theme" => {
            let mut name = [0u8; 16];
            let mut n = 0;
            if t.len() > 1 {
                for &c in t[1].iter().take(16) {
                    name[n] = c;
                    n += 1;
                }
            }
            Action::Theme(name, n)
        }
        b"hpd" => Action::Hpd,
        b"ps" => Action::Ps,
        b"irq" => Action::Irq,
        b"touch" => Action::Touch,
        b"hdmi" => {
            if n > 1 && t[1] == b"dump" {
                Action::HdmiDump
            } else if n > 1 && t[1] == b"force" {
                Action::HdmiForce(a2.unwrap_or(0).min(1) as u8)
            } else {
                Action::Hdmi
            }
        }
        b"tab" if n > 1 => {
            for (i, name) in TABS.iter().enumerate() {
                if eq_ignore_case(t[1], name.as_bytes()) {
                    return Action::Tab(i);
                }
            }
            Action::Unknown
        }
        b"rd" => match a1 {
            Some(a) if a & 3 == 0 => Action::Rd(a),
            _ => Action::Unknown,
        },
        b"wr" => match (a1, a2) {
            (Some(a), Some(v)) if a & 3 == 0 && v <= 0xFFFF_FFFF => Action::Wr(a, v as u32),
            _ => Action::Unknown,
        },
        b"gpio" => match (a1, a2) {
            (Some(b), Some(p)) if b <= 4 && p < 32 && n > 3 => {
                let st = match t[3] {
                    b"0" | b"low" => 0u8,
                    b"1" | b"high" => 1,
                    b"in" => 2,
                    _ => return Action::Unknown,
                };
                Action::Gpio(b as u32, p as u32, st)
            }
            _ => Action::Unknown,
        },
        b"i2c" => match (a1, a2) {
            (Some(a), Some(reg)) if a < 0x80 && reg < 0x100 => Action::I2cRd(a as u8, reg as u8),
            _ => Action::Unknown,
        },
        b"i2cw" => match (a1, a2, a3) {
            (Some(a), Some(reg), Some(v)) if a < 0x80 && reg < 0x100 && v < 0x100 => {
                Action::I2cWr(a as u8, reg as u8, v as u8)
            }
            _ => Action::Unknown,
        },
        b"led" => match t.get(1).copied() {
            Some(b"1") | Some(b"on") => Action::Led(true),
            Some(b"0") | Some(b"off") => Action::Led(false),
            _ => Action::Unknown,
        },
        _ => Action::Unknown,
    }
}

/// The line after a command word of `skip` bytes, verbatim, trimmed.
fn rest_after(line: &[u8], skip: usize) -> ([u8; LINE], usize) {
    let mut rest = [0u8; LINE];
    let mut n = 0;
    let mut i = skip;
    while i < line.len() && line[i] == b' ' {
        i += 1;
    }
    while i < line.len() && n < LINE {
        rest[n] = line[i];
        n += 1;
        i += 1;
    }
    while n > 0 && rest[n - 1] == b' ' {
        n -= 1;
    }
    (rest, n)
}

fn eq_ignore_case(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.to_ascii_uppercase() == y.to_ascii_uppercase())
}
