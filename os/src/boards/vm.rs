//! No board: a virtual machine, QEMU's "virt" for 64-bit ARM (virt.rs says
//! what stands in for a board's parts there). The image built from this file
//! is `hom3os-vm.bin`; it starts nowhere else.

use super::{Fan, Grade, Held, Led, Panel, Sound, Touch};

/// The machine's name in words: HOM3, everywhere (SYS's first card).
pub const NAME: &str = "HOM3";
/// This image's short name, and the family of boards it belongs to.
pub const ID: &str = "vm";
pub const FAMILY: &str = "vm";
/// This image's file.
pub const IMAGE: &str = "hom3os-vm.bin";
/// (no RK3588 here: nothing asks)
pub const GRADE: Grade = Grade::Rk3588;

/// This image is the virtual machine's.
pub const VM: bool = true;
/// Where a core's number stands in its MPIDR: QEMU counts in the lowest field.
pub const CORE_SHIFT: u32 = 0;

/// No panel, no touch controller, no sound, no fan, no light: the monitor is
/// QEMU's window, and the mouse and the keyboard are the ones in front of it.
pub const PANEL_ASKED: bool = false;
pub const PANEL: Option<Panel> = None;
pub const TOUCH: Option<Touch> = None;
pub const SOUND: Option<Sound> = None;
pub const FAN: Option<Fan> = None;
pub const LED: Option<Led> = None;
pub const HDMI_PORTS: usize = 0;
pub const LOADER_LIT: bool = false;
pub const EMMC: bool = false;
pub const HELD: &[Held] = &[];

/// HOM3 Linux has nothing to take over here.
pub const WHOLE_LINUX: bool = false;
pub const LINUX_TREE: (&str, &str) = ("hom3li", "hom3li.dtb");
