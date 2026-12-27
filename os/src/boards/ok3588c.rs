//! Forlinx OK3588-C: Forlinx's carrier board with the FET3588-C module
//! (RK3588).
//!
//! What the module shares with the Orange Pi 5 Plus is used as it is there
//! (the console on UART2, HDMI 0 on the same pins, the card slot, the PMIC and
//! the CPU regulators through the device tree); what is this carrier's own is
//! driven only where a public source states its wiring, and left alone
//! everywhere else.
//!
//! Sources: the mainline Linux device trees rk3588-fet3588-c.dtsi and
//! rk3588-ok3588-c.dts (the module's light on GPIO0_A0; the fan as a pwm-fan
//! on PWM2 through pwm2m0, 50 us period, cooling levels 0 95 145 195 255),
//! rk3588-base-pinctrl.dtsi (pwm2m0 = GPIO0_C4 function 3), and Forlinx's
//! FET3588-C hardware manual (HDMI TX0: hot-plug GPIO1_A5, DDC GPIO4_B7 and
//! GPIO4_C0, enable GPIO4_B1: the Orange Pi's port 0 pins, one for one).
//!
//! How it starts: the module's first stage on its eMMC (Rockchip's DDR init
//! and SPL, which look at the card first) starts HOM3's own U-Boot from the
//! card (mainline U-Boot, Rockchip's BL31), which shows
//! HOM3OS's menu for this board (/extlinux/ok3588c.conf) and hands HOM3OS
//! HOM3's tree for this board (/ok3588c/hom3.dtb, the one HOM3 Linux gets on
//! the whole machine: LINUX_TREE below); a recovery entry hands it mainline
//! Linux's (/ok3588c/rk3588-ok3588-c.dtb) instead. Nothing of Forlinx's runs
//! after the first stage. Rockchip's trees and mainline's number some things
//! apart (a reset's id): what HOM3OS drives by number is the chip's own
//! (rk3588.rs), so either tree serves.
//!
//! No HOM3 panel, touch or codec is wired to this carrier: its LCD
//! connectors' lines (GPIO3_B2, GPIO3_B7, GPIO3_C0, GPIO3_C6, GPIO3_D2,
//! GPIO3_D3) and its NAU8822 codec are never touched. HOM3OS's screen is the
//! HDMI monitor, its input a USB keyboard and mouse.
//! The image built from this file is `hom3os-ok3588c.bin`.

use super::{Fan, Grade, Held, Led, Panel, Sound, Touch};

/// The machine's name in words: HOM3, on every board (SYS's first card).
/// The boot log names the board by ID, its image's short name.
pub const NAME: &str = "HOM3";
/// This image's short name, and the family of boards it belongs to (the
/// module's).
pub const ID: &str = "ok3588c";
pub const FAMILY: &str = "fet3588c";
/// This image's file.
pub const IMAGE: &str = "hom3os-ok3588c.bin";
/// (the virtual machine's image is boards/vm.rs)
pub const VM: bool = false;
/// Where a core's number stands in its MPIDR: the RK3588 counts in the second field.
pub const CORE_SHIFT: u32 = 8;
/// The FET3588-C carries the commercial RK3588 (the FET3588J-C is the
/// RK3588J's module). The module's own BL31 reads the chip's specification
/// fuse at every start and prints `spec: 0x1`; Rockchip's
/// kernel takes 0xa there as the RK3588J and 0xd as the RK3588M.
pub const GRADE: Grade = Grade::Rk3588;

/// No HOM3 panel on this carrier.
pub const PANEL: Option<Panel> = None;
/// (nor one to ask for)
pub const PANEL_ASKED: bool = false;
/// No touch controller of HOM3's on this carrier.
pub const TOUCH: Option<Touch> = None;
/// The carrier's codec is a NAU8822, which HOM3OS has no driver for.
pub const SOUND: Option<Sound> = None;

/// The carrier's fan header: pwm-fan on PWM2 (pwm2m0 = GPIO0_C4, mux
/// function 3), 50 us period (20 kHz). Its lowest running level in the
/// board's own tree is 95 of 255 (37.3 %): the fan is never asked for less
/// than 38 % when it runs.
pub const FAN: Option<Fan> = Some(Fan {
    pwm: 0xFD8B_0020,
    pin: (0, 20, 3),
    gpio: 0xFD8A_0000,
    period_ticks: 1200,
    floor: 38,
});

/// The module's own light: GPIO0_A0, active high (Linux's heartbeat).
pub const LED: Option<Led> = Some(Led { line: (0xFD8A_0000, 0), bank: 0, name: "the module's blue LED" });

/// HDMI connectors HOM3OS drives: the carrier's HDMI TX0 alone. The second
/// HDMI/eDP output's pins carry other things here and are never touched.
pub const HDMI_PORTS: usize = 1;

/// A boot loader may have left the display controller running: Forlinx's
/// shows its own picture (VP2 -> MIPI0 and VP3 ->
/// MIPI1 at 1024x600, its logo from 0xEDE00000; HDMI not lit). HOM3's own
/// U-Boot starts no display, so the controller is as a cold start leaves it;
/// HOM3OS puts it back to its power-on state either way before setting it up
/// (a port found stopped is stopped again, harmless), so a start through
/// Forlinx's own prompt still works.
pub const LOADER_LIT: bool = true;

/// The module's eMMC (64 GB on the 8 GB module, 128 GB on the 16 GB one).
/// HOM3OS brings it up itself from the device's idle state (emmc.rs). It is
/// either beside the card (read; written by the install alone, install.rs) or
/// the disk HOM3OS runs from (hom3os.disk=emmc on the start's command line,
/// which the eMMC's own startup menu carries). The card's U-Boot carries no
/// eMMC driver; the one the install puts on the eMMC reads HOM3's boot
/// partition there and writes nothing.
pub const EMMC: bool = true;

/// The pins that stay inputs whatever asks (rk3588.rs refuses the rest).
pub const HELD: &[Held] = &[
];

/// HOM3 Linux takes the whole machine here as on the Orange Pi: its own
/// kernel (Armbian's vendor 6.1) with HOM3's tree for this board, built against
/// that kernel's own chip files and checked fact by fact against mainline
/// Linux's tree for the board. The same tree is HOM3OS's own boot tree on this board's card. The module's
/// eMMC is off in it: HOM3 Linux on the card never sees Forlinx's system.
/// HOM3OS switches it on in the tree it hands over when HOM3 runs from the
/// eMMC (linux.rs).
pub const WHOLE_LINUX: bool = true;

/// That tree on the card's boot partition (folder, file; 8.3 names, which
/// HOM3OS's FAT reader matches), beside mainline's in the board's folder.
pub const LINUX_TREE: (&str, &str) = ("ok3588c", "hom3.dtb");
