//! `help`: the commands of the prompt (repl.rs), and nothing the machine does
//! not have. `help` is what every machine has; `help board` is what a board's
//! own parts have, and a virtual machine has none.

use crate::{board, puts};

/// `help`: what every machine has. All of it is on the terminal at once, which
/// shows 30 lines (ui.rs) and turns back for a finger only, not for a keyboard.
/// (Its letters have different widths, so nothing here is set in columns.)
const HELP: &[&str] = &[
    "commands (type one, then Enter):",
    "  about, mesh, security, verse, jesus - HOM3's own words",
    "  tab <name> - one of the screens: HOM3 MESH VAULT TERM SYS BOOT",
    "  theme [name] - the colors: Cyber Corporate Nautical Gamer Celestial",
    "  fs ls <folder> - what is in it; fs cat <file> - the start of a file",
    "  fs save - your files onto the card now; fs load - back from it; fs drop - erase them there",
    "  fs stat - how much room they take",
    "  recv <path> <bytes> - takes a file, pasted as one line of base64",
    "  date - the time, in UTC; date set YYYY-MM-DD HH:MM:SS - sets it",
    "  random - where the random numbers come from, and if they can be relied on",
    "  vault - is a PIN set; vault reset - forget it",
    "  sd - the card; sd rd <sector> - what is in one",
    "  info, uptime, mmu, ps, irq, gic - the machine, its memory, threads and interrupts",
    "  rd <addr> - read a register; wr <addr> <value> - write one (0x... is hex)",
    "  reboot, shutdown - both save your files first",
];
/// The same, on a card with programs.
const HELP_PROGRAMS: &[&str] = &[
    "  app - start the HOM3 app; kill - end the program that runs",
    "  run <path> [args] - run a program; start <path> [args] - run it in the background",
    "  py <args> - Python; store - the files of the program store",
    "  net - connections; http <path> - ask the app's server for a page",
    "  desk [path] - a page of the app, on the HOM3 tab",
    "  trace on, trace off - say every system call that fails",
];
/// `help board`: what is about a board's own parts.
const HELP_BOARD: &[&str] = &[
    "the board's parts:",
    "  hdmi - the monitor's stages again; hdmi force [0|1] - without its plug signal",
    "  hdmi dump - the monitor's registers; hpd - its plug signal; disp - the display unit",
    "  monitor app, monitor panel - the monitor shows the app, or what the panel shows",
    "  panel on - light a panel whose touch side is silent",
    "  panel hold <n> - stop its picture for n seconds, then go on without setting it up again",
    "  touch - the touch controller and the last tap; led <0|1> - the board's LED",
    "  chime - HOM3's sound; snd - the launch sound; snd a, snd b - the same in two other ways",
    "  temp - temperatures, the fan and the limits",
    "  fan <0-100> - hold the fan at a speed; fan auto - it follows the temperature",
    "  cpu - the cores' clocks and voltages; cores - start each once and say how it went",
    "  gpio <bank> <pin> <0|1|in> - drive a pin, or read it",
    "  i2c <addr> <reg> - read on the touch controller's bus; i2cw <addr> <reg> <value> - write",
    "  emmc - the module's eMMC: its mode, size, wear and partitions",
    "  emmc check - what an install onto it would do",
    "  emmc copy - what is on it now, onto the stick HOM3; emmc restore - back from there",
    "  emmc install - HOM3 onto it from this card; emmc loader - its boot loader alone",
    "  update - HOM3OS from the stick HOM3; update check - what it would do",
    "  backup - your files onto the stick HOM3",
    "  boot - what starts next; boot hom3os - HOM3OS does",
    "  linux - HOM3 Linux takes the whole machine; linux monitor - without the panel",
    "  vm - HOM3 Linux inside HOM3OS, its console here (Ctrl-] back); vm window - its screen",
    "  vm show - its screen now; vm info - how it is; vm stop - end it",
    "  vm cpus <n> - how many cores it gets (1 to 4) at its next start",
    "  vm usb - whose each USB device is; vm usb give <n>, vm usb take <n> - hand one over",
    "  gic ack - take one interrupt; gic sgi - a test of them",
];

/// `help` (`parts`: `help board`). The lines about programs are there where
/// there are some.
pub fn show(parts: bool, programs: bool) {
    let say = |lines: &[&str]| {
        for l in lines {
            puts(l);
            puts("\n");
        }
    };
    if !parts {
        say(HELP);
        if programs {
            say(HELP_PROGRAMS);
        }
        if !board::VM {
            puts("  help board - the commands for this board's parts\n");
        }
    } else if board::VM {
        puts("this is a virtual machine: it has none of a board's parts\n");
    } else {
        say(HELP_BOARD);
    }
}
