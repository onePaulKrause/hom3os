//! Orange Pi 5 Plus (Xunlong), 16 GB: the board HOM3OS grew up on.
//!
//! The wiring comes from the board's own device tree, as its maker's Linux runs
//! on it, and from the panel overlay beside it; each part of it has run on the
//! board since. The image built from this file is `hom3os.bin`.

use super::{Bus, Codec, Fan, Grade, Held, Led, Out, Panel, Sound, Touch};

/// The machine's name in words: HOM3, on every board (SYS's first card).
/// The boot log names the board by ID, its image's short name.
pub const NAME: &str = "HOM3";
/// This image's short name, and the family of boards it belongs to.
pub const ID: &str = "opi5plus";
pub const FAMILY: &str = "opi5plus";
/// This image's file.
pub const IMAGE: &str = "hom3os.bin";
/// (the virtual machine's image is boards/vm.rs)
pub const VM: bool = false;
/// Where a core's number stands in its MPIDR: the RK3588 counts in the second field.
pub const CORE_SHIFT: u32 = 8;
/// The commercial RK3588: its cores have run at HOM3OS's own top points (1800
/// and 2400 MHz) on this board since cpufreq came in.
pub const GRADE: Grade = Grade::Rk3588;

/// I2C7 on GPIO1_D0 (clock) and GPIO1_D1 (data), i2c7m0, function 9: the
/// touch controller and the codec share it.
const I2C7: Bus = Bus { n: 7, scl: (1, 24, 9), sda: (1, 25, 9) };

/// The published image is for a board that may have a panel or none: it asks
/// at every start (glass.rs).
pub const PANEL_ASKED: bool = true;

/// The Surenoo 8-inch panel on the board's DSI1 connector.
pub const PANEL: Option<Panel> = Some(Panel {
    mipi: 1,
    enable: (0xFEC2_0000, 26),      // GPIO1_D2, active high
    reset: (0xFEC3_0000, 17),       // GPIO2_C1, active low, mux function 0
    pwm: 0xFD8B_0020,               // PWM2
    pwm_period_ns: 25_000,          // 40 kHz
    level: 200,                     // default-brightness-level of 255 (overlay)
    pwm_pin: (4, 18, 0x0b),         // GPIO4_C2, mux function 0x0b (pwm2m2)
    te_pin: Some((3, 19, 0x02)),    // GPIO3_C3 mipi-te1 (not used in video mode)
});

/// The panel's GT9271 (overlay touchscreen@14): reset GPIO2_B5, interrupt GPIO2_B2.
pub const TOUCH: Option<Touch> = Some(Touch {
    bus: I2C7,
    rst: (0xFEC3_0000, 13),
    int: (0xFEC3_0000, 10),
    bank: 2,
});

/// The ES8388: I2S0 (mclk GPIO1_C2, sclk C3, lrck C5, sdo0 C7, sdi0 D4), the
/// speaker amplifier on GPIO3_C0 and the headphone amplifier on GPIO3_A7
/// (both active high), headphone detect on GPIO1_D3.
pub const SOUND: Option<Sound> = Some(Sound {
    i2s_pins: &[(1, 18, 1), (1, 19, 1), (1, 21, 1), (1, 23, 1), (1, 28, 2)],
    out: Out::Codec(Codec {
        bus: I2C7,
        spk: (0xFEC4_0000, 16),
        spk_bank: 3,
        hp: (0xFEC4_0000, 7),
        hp_bank: 3,
        hp_det: (0xFEC2_0000, 27),
        hp_det_bank: 1,
    }),
});

/// The fan header: pwm-fan on PWM3 (pwm3m1 = GPIO3_B2, mux function 11),
/// 50 us period (20 kHz) per the board's device tree.
pub const FAN: Option<Fan> = Some(Fan {
    pwm: 0xFD8B_0030,
    pin: (3, 10, 11),
    gpio: 0xFEC4_0000,
    period_ticks: 1200,
    floor: 0,
});

/// The green light: GPIO3_B1, active high (Linux's heartbeat).
pub const LED: Option<Led> = Some(Led { line: (0xFEC4_0000, 9), bank: 3, name: "green LED" });

/// HDMI connectors HOM3OS drives: both (hdmi0 on video port 0, hdmi1 on 1).
pub const HDMI_PORTS: usize = 2;

/// The card's boot loader (mainline U-Boot) starts no display: HOM3OS finds
/// the display controller as power-on left it.
pub const LOADER_LIT: bool = false;

/// The board's eMMC socket is not HOM3OS's: its boot loader starts from the
/// card, and an eMMC there is left alone.
pub const EMMC: bool = false;

/// No pin of this board is another part's to drive alone (GPIO3_C5 is the
/// second HDMI output's DDC data here).
pub const HELD: &[Held] = &[];

/// HOM3 Linux can take the whole machine from HOM3OS on this board: its
/// kernel and its device tree for this board are on the card.
pub const WHOLE_LINUX: bool = true;

/// HOM3 Linux's tree for this board on the card's boot partition (folder,
/// file; 8.3 names, which HOM3OS's FAT reader matches), beside its kernel.
pub const LINUX_TREE: (&str, &str) = ("hom3li", "hom3li.dtb");
