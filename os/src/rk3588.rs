//! RK3588 SoC plumbing for the display path: CRU clocks and resets, PLL
//! readout, the PMU power domain, BUS_IOC pinmux, GPIO v2 and PWM v2.
//! Offsets and bits are the chip's; where they were looked up (Linux, U-Boot,
//! the board's own device tree) stands beside them.

use crate::mmio::{hiword, poll_us, rd, wr};

// ---- bases (live DT) -----------------------------------------------------------
pub const CRU: usize = 0xFD7C_0000; // clock-controller@fd7c0000
pub const PMU: usize = 0xFD8D_8000; // power-management@fd8d8000
pub const IOC: usize = 0xFD5F_0000; // syscon@fd5f0000 "rockchip,rk3588-ioc"
pub const BUS_IOC: usize = IOC + 0x8000; // pinctrl-rockchip: RK3588 banks 1..4
pub const PMU1_IOC: usize = 0xFD5F_0000;
pub const PMU2_IOC: usize = 0xFD5F_4000;
pub const VCCIO1_4_IOC: usize = 0xFD5F_9000;
pub const VCCIO3_5_IOC: usize = 0xFD5F_A000;
pub const VCCIO2_IOC: usize = 0xFD5F_B000;
pub const VCCIO6_IOC: usize = 0xFD5F_C000;
pub const EMMC_IOC: usize = 0xFD5F_D000;

// ---- CRU layout (drivers/clk/rockchip/clk.h) ---------------------------------------
pub const fn clksel(n: usize) -> usize {
    CRU + 0x300 + 4 * n
}
pub const fn clkgate(n: usize) -> usize {
    CRU + 0x800 + 4 * n
}
pub const fn pmu_clksel(n: usize) -> usize {
    CRU + 0x3_0300 + 4 * n
}
pub const fn pmu_clkgate(n: usize) -> usize {
    CRU + 0x3_0800 + 4 * n
}

/// Soft-reset ids exactly as the live vendor DT encodes them:
/// id = reg_index * 16 + bit, reg_index counted from SOFTRST_CON(0) = 0xA00.
/// PMU1CRU ids carry the +0x30000 block offset (0xC0000 = 0x30000/4*16).
pub const fn rst_reg(id: u32) -> usize {
    CRU + 0xA00 + ((id >> 4) as usize) * 4
}
pub const fn rst_bit(id: u32) -> u32 {
    id & 0xF
}
pub fn rst_assert(id: u32) {
    let b = 1u32 << rst_bit(id);
    hiword(rst_reg(id), b, b);
}
pub fn rst_deassert(id: u32) {
    let b = 1u32 << rst_bit(id);
    hiword(rst_reg(id), b, 0);
}
pub fn rst_is_asserted(id: u32) -> bool {
    (rd(rst_reg(id)) >> rst_bit(id)) & 1 != 0
}

/// CRU GLB_RST_ST (drivers/clk/rockchip/clk.h: RK3588_GLB_RST_ST 0xc04): the
/// reset the chip last came out of. 0 after power-on; a bit stands after a
/// reset the power stayed on through (U-Boot's names for them, arch-rockchip/
/// cru.h: bits 0 and 1 the first and second global software reset, 2 and 3
/// the temperature sensor's, 4 and 5 the watchdog's). U-Boot reads it and
/// leaves it standing ("rockchip: Don't clear the reset status reg", 2020).
pub const GLB_RST_ST: usize = CRU + 0xC04;
pub const GLB_RST_ST_MASK: u32 = 0x3F;

/// The chip's reset status, its six cause bits: anything but 0 = this start
/// follows a restart with the power on throughout; 0 = power-on, or a restart
/// that came through a boot chain which leaves no mark here.
pub fn reset_status() -> u32 {
    rd(GLB_RST_ST) & GLB_RST_ST_MASK
}

/// In words: which reset the status names. A clear record is not proof of a
/// power-on: on the Forlinx a restart asked for from HOM3 Linux (`sudo reboot`)
/// comes back with it clear, whether that board's own first stage or its power
/// chip took the mark away.
pub const fn reset_cause(st: u32) -> &'static str {
    if st & GLB_RST_ST_MASK == 0 {
        "power-on, or a restart that left no mark in the chip's reset record"
    } else if st & 0x30 != 0 {
        "a restart by the chip's watchdog"
    } else if st & 0x0C != 0 {
        "a restart by the chip's temperature sensor"
    } else {
        "a restart asked for by software"
    }
}

// Reset ids as the board's device tree has them (vop@fdd90000, dsi@fde30000, phy@fedb0000).
pub const RST_A_VOP: u32 = 0x349;
pub const RST_H_VOP: u32 = 0x348;
pub const RST_D_VOP3: u32 = 0x352;
// the other three video ports' pixel-clock resets (the same node's dclk_vp0,
// dclk_vp1, dclk_vp2): pulsed only where a boot loader left the display running
pub const RST_D_VOP0: u32 = 0x34D;
/// The chip's five GPIO controllers, bank 0 to bank 4.
pub const GPIO_BANKS: [usize; 5] = [0xFD8A_0000, 0xFEC2_0000, 0xFEC3_0000, 0xFEC4_0000, 0xFEC5_0000];
pub const RST_D_VOP1: u32 = 0x350;
pub const RST_D_VOP2: u32 = 0x351;
pub const RST_P_DSIHOST1: u32 = 0x355;
pub const RST_M_DCPHY1: u32 = 0xC0045;
pub const RST_P_DCPHY1: u32 = 0x43;
// the other link's (dsi@fde20000: apb; phy@feda0000: m_phy, apb)
pub const RST_P_DSIHOST0: u32 = 0x354;
pub const RST_M_DCPHY0: u32 = 0xC0043;
pub const RST_P_DCPHY0: u32 = 0x3E;
#[allow(dead_code)] // reset ids kept with the facts
pub const RST_GRF_DCPHY1: u32 = 0x44;
#[allow(dead_code)] // reset ids kept with the facts
pub const RST_S_DCPHY1: u32 = 0xC0046;

/// The chip's four USB 2 PHYs, each in its own GRF block: (the GRF's
/// address, the PHY's own reset, its GRF's bus reset), in the encoding
/// above. The chip's facts, the same on every board, so a PHY is reset by
/// its address and never by a number a device tree carries: Rockchip's
/// trees carry these very numbers (the Orange Pi's:
/// usb2-phy@0, @4000, @8000, @c000), mainline's trees an index into a table
/// of mainline's own, which this encoding would read as another block's
/// reset (HOM3's chain hands HOM3OS mainline's tree on the Forlinx).
pub const USB2PHY_RESETS: [(usize, u32, u32); 4] = [
    (0xFD5D_0000, 0xC0047, 0x488), // u2phy0: the first USB 3 controller's (Type-C)
    (0xFD5D_4000, 0xC0048, 0x489), // u2phy1: the second USB 3 controller's (the USB 3.0 host port)
    (0xFD5D_8000, 0xC0049, 0x48A), // u2phy2: USB 2 host 0
    (0xFD5D_C000, 0xC004A, 0x48B), // u2phy3: USB 2 host 1
];

/// The resets of the USB 2 PHY whose GRF is at `grf`: (phy, apb).
pub fn usb2phy_resets(grf: usize) -> Option<(u32, u32)> {
    USB2PHY_RESETS.iter().find(|r| r.0 == grf).map(|r| (r.1, r.2))
}

/// One of the four USB 2 PHYs up as a host's port. `grf`: its words in the
/// general register files (the upper half of each says which bits change).
/// `otg`: it belongs to a USB 3 controller, whose port could be a device's too.
pub fn usb2phy_up(grf: usize, otg: bool) {
    let set = |at: usize, bits: u32, to: u32| hiword(grf + at, bits, to);
    let resets = usb2phy_resets(grf);
    if let Some((_, bus)) = resets {
        rst_deassert(bus);
    }
    set(0x08, 1 << 13, 0); // its analog part has power
    if let Some((all, _)) = resets {
        rst_assert(all);
        crate::time::delay_us(10);
        rst_deassert(all);
        crate::time::delay_us(200);
    }
    // while suspended: the full-speed receiver and resistors stay; a host's own
    // port goes on working, a USB 3 controller's lets go of the lines
    set(0x0C, 0x1F, if otg { 0x15 } else { 0x14 });
    set(0x04, 0xF << 8, 0x9 << 8); // high speed: the level up by 5.89 %
    set(0x08, 0x3 << 3, 0x2 << 3); // and twice the pre-emphasis
    if otg {
        set(0x10, 0x3, 0x3); // the ID pin pulled up
    }
    set(0x00, 1, 0); // its 480 MHz clock goes out
    // awake. (The other kind's bit set by mistake keeps a hub on that port
    // from ever being seen: HOM3OS's blue ports until October 2026.)
    if otg {
        set(0x0C, 1 << 11, 0);
    } else {
        set(0x08, 1 << 2, 0);
    }
    crate::time::delay_ms(2);
}

/// One of the chip's two MIPI display links: a DSI host and the DC-PHY behind
/// it. They are twins: the same registers at other places, the same power
/// domain (PD_VOP), the same 24 MHz reference. A panel hangs on one of them
/// (board::Panel's `mipi`).
pub struct Mipi {
    /// 0 or 1: which one, in the display controller's interface registers too
    pub n: u32,
    /// the DSI host (dsi@fde20000, dsi@fde30000)
    pub dsi: usize,
    /// its PHY (phy@feda0000, phy@fedb0000)
    pub phy: usize,
    /// its fields in the VOP GRF (dw-mipi-dsi2-rockchip.c, rk3588_dsi0_ and
    /// _dsi1_grf_reg_fields: 0x0000 and 0x0004, IPI_COLOR_DEPTH[7:4])
    pub grf: usize,
    /// clk_dsihostN's mux [8:7] and divider [6:0]
    pub clksel: usize,
    /// pclk_dsihostN and clk_dsihostN in CLKGATE_CON53
    pub gate53: u32,
    /// pclk_mipi_dcphyN: not the same register for the two
    pub gate_phy: (usize, u32, &'static str),
    /// resets: the host's bus; the PHY's bus and its analog half
    pub rst_dsi: u32,
    pub rst_phy_p: u32,
    pub rst_phy_m: u32,
}

/// Bases and resets from the chip's nodes in the Orange Pi's own tree (both
/// links are listed there, whichever a board uses); the clocks from Rockchip's
/// clk-rk3588.c (PCLK_DSIHOST0/1 at CLKGATE_CON53 b4/b5, CLK_DSIHOST0/1 at b6/b7
/// with CLKSEL_CON114/115, PCLK_MIPI_DCPHY0 at CLKGATE_CON3 b14,
/// PCLK_MIPI_DCPHY1 at CLKGATE_CON4 b3).
pub static MIPI: [Mipi; 2] = [
    Mipi {
        n: 0,
        dsi: 0xFDE2_0000,
        phy: 0xFEDA_0000,
        grf: 0xFD5A_4000,
        clksel: clksel(114),
        gate53: (1 << 4) | (1 << 6),
        gate_phy: (clkgate(3), 1 << 14, "pclk_mipi_dcphy0"),
        rst_dsi: RST_P_DSIHOST0,
        rst_phy_p: RST_P_DCPHY0,
        rst_phy_m: RST_M_DCPHY0,
    },
    Mipi {
        n: 1,
        dsi: 0xFDE3_0000,
        phy: 0xFEDB_0000,
        grf: 0xFD5A_4000 + 0x0004,
        clksel: clksel(115),
        gate53: (1 << 5) | (1 << 7),
        gate_phy: (clkgate(4), 1 << 3, "pclk_mipi_dcphy1"),
        rst_dsi: RST_P_DSIHOST1,
        rst_phy_p: RST_P_DCPHY1,
        rst_phy_m: RST_M_DCPHY1,
    },
];

/// Clock gates to open for the display path (gate bit 1 = clock stopped),
/// with the link it goes out on. clk-rk3588.c GATE()/COMPOSITE() entries;
/// every bit is named.
pub fn display_gates(l: &Mipi) -> [(usize, u32, &'static str); 7] {
    [
        // 52: aclk_vop_root b0, aclk_vop_low_root b1, hclk_vop_root b2,
        //     pclk_vop_root b3, hclk_vop b8, aclk_vop b9
        (clkgate(52), (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 8) | (1 << 9), "vop roots, hclk_vop, aclk_vop"),
        // 53: dclk_vop3 b2, the link's host, clk_vop_pmu b8, aclk_vop_doby b10
        (clkgate(53), (1 << 2) | l.gate53 | (1 << 8) | (1 << 10), "dclk_vop3, dsihost, vop_pmu, doby"),
        l.gate_phy,
        // 16: pclk_gpio1 b14, dbclk_gpio1 b15
        (clkgate(16), (1 << 14) | (1 << 15), "gpio1"),
        // 17: pclk_gpio2 b0, dbclk_gpio2 b1, pclk_gpio4 b4, dbclk_gpio4 b5
        (clkgate(17), (1 << 0) | (1 << 1) | (1 << 4) | (1 << 5), "gpio2, gpio4"),
        // PMU 1: pclk_pmu1_ioc b5, pclk_pmu1pwm b12, clk_pmu1pwm b13
        (pmu_clkgate(1), (1 << 5) | (1 << 12) | (1 << 13), "pmu1 ioc, pmu1pwm"),
        // PMU 4: clk_usbdpphy_mipidcpphy_ref b3 (both DC-PHYs' reference)
        (pmu_clkgate(4), 1 << 3, "dcphy ref"),
    ]
}

pub fn ungate(reg: usize, bits: u32) {
    hiword(reg, bits, 0);
}

// ---- PLL readout (clk-pll.c pll_rk3588; rates cross-checked vs rk3588_pll_rates) ---
pub struct Pll {
    #[allow(dead_code)] // the domain name, for logs
    pub name: &'static str,
    pub con0: usize,
    pub mode_shift: u32,
    pub nominal: u64, // U-Boot's setting, used only if the readout is implausible
}
pub const MODE_CON0: usize = CRU + 0x280;
pub const GPLL: Pll = Pll { name: "gpll", con0: CRU + 0x1C0, mode_shift: 2, nominal: 1_188_000_000 };
pub const CPLL: Pll = Pll { name: "cpll", con0: CRU + 0x1A0, mode_shift: 8, nominal: 1_500_000_000 };

/// (rate Hz, plausible). CON0 m[9:0]; CON1 p[5:0] s[8:6]; CON2 k[15:0].
pub fn pll_hz(p: &Pll) -> (u64, bool) {
    let c0 = rd(p.con0);
    let c1 = rd(p.con0 + 4);
    let c2 = rd(p.con0 + 8);
    let m = (c0 & 0x3FF) as u64;
    let pd = (c1 & 0x3F) as u64;
    let s = ((c1 >> 6) & 0x7) as u64;
    let k = (c2 & 0xFFFF) as u64;
    let mode = (rd(MODE_CON0) >> p.mode_shift) & 0x3;
    if pd == 0 || mode != 1 {
        return (p.nominal, false);
    }
    let fin: u64 = 24_000_000;
    let mut r = fin * m / pd;
    if k != 0 {
        r += fin * k / (pd * 65535);
    }
    r >>= s;
    if r < 500_000_000 || r > 2_600_000_000 {
        return (p.nominal, false);
    }
    (r, true)
}

// ---- power domains (the PMU at 0xfd8d8000) ---------------------------------------
// The chip's parts are switched on and off in groups. Each group has a bit in
// four kinds of words: its switch, its memories' state, its repair state (on =
// the group runs) and its bus's parking (asked for, answered, parked).
const PMU_PWR: usize = 0x14C;
const PMU_REQ: usize = 0x10C;
const PMU_IDLE: usize = 0x120;
const PMU_ACK: usize = 0x118;
const PMU_MEM_PWR: usize = 0x1A0;
const PMU_CHAIN: usize = 0x1F0;
const PMU_MEM_STATUS: usize = 0x1F8;
const PMU_REPAIR: usize = 0x290;

pub struct Pd {
    #[allow(dead_code)] // the name, for logs
    pub name: &'static str,
    pub p_off: usize,
    pub pwr: u32,
    pub m_off: usize,
    pub m_status: u32,
    pub r_status: u32,
    pub req_off: usize,
    pub req: u32,
    pub idle: u32,
}

/// The display controller.
pub const PD_VOP: Pd = Pd {
    name: "vop",
    p_off: 0x4,
    pwr: 1 << 1,
    m_off: 0x0,
    m_status: 1 << 25,
    r_status: 1 << 16,
    req_off: 0x0,
    req: (1 << 13) | (1 << 14),
    idle: (1 << 13) | (1 << 14),
};

/// The video decoders, JPEG, IEP and the RGA2 2D block (0xfdb5xxxx-0xfdbbxxxx).
pub const PD_VDPU: Pd = Pd {
    name: "vdpu",
    p_off: 0x0,
    pwr: 1 << 10,
    m_off: 0x0,
    m_status: 1 << 18,
    r_status: 1 << 9,
    req_off: 0x0,
    req: 1 << 8,
    idle: 1 << 8,
};

/// HDMI, eDP and their neighbours.
pub const PD_VO1: Pd = Pd {
    name: "vo1",
    p_off: 0x4,
    pwr: 1 << 3,
    m_off: 0x0,
    m_status: 1 << 27,
    r_status: 1 << 18,
    req_off: 0x4,
    req: 1 << 0,
    idle: 1 << 16,
};

/// Sound.
pub const PD_AUDIO: Pd = Pd {
    name: "audio",
    p_off: 0x4,
    pwr: 1 << 4,
    m_off: 0x0,
    m_status: 1 << 28,
    r_status: 1 << 19,
    req_off: 0x4,
    req: 1 << 1,
    idle: 1 << 17,
};

/// The eMMC's controller and the flash controller. It has no bus-idle
/// request of its own. On a board that starts from its eMMC the boot ROM
/// found it on and nothing since turns it off (emmc.rs reads its state and
/// never changes it).
pub const PD_NVM0: Pd = Pd {
    name: "nvm0",
    p_off: 0x4,
    pwr: 1 << 9,
    m_off: 0x4,
    m_status: 1 << 1,
    r_status: 1 << 23,
    req_off: 0x0,
    req: 0,
    idle: 0,
};

// ---- sound's and HDMI's resets (reg*16+bit, PMU1CRU ids 0xC0000+) -----------
pub const RST_M_I2S0_TX: u32 = 0x77;
pub const RST_M_I2S0_RX: u32 = 0x7A;
pub const RST_HDMITX0_REF: u32 = 0x3D0;
pub const RST_HDMIHDP0: u32 = 0x49C;
pub const RST_P_HDPTX0: u32 = 0x485;
pub const RST_HDPTX0_INIT: u32 = 0xC003B;
pub const RST_HDPTX0_CMN: u32 = 0xC003C;
pub const RST_HDPTX0_LANE: u32 = 0xC003D;

pub fn pd_is_on(pd: &Pd) -> bool {
    rd(PMU + PMU_REPAIR) & pd.r_status != 0
}
pub fn pd_is_idle(pd: &Pd) -> bool {
    rd(PMU + PMU_IDLE) & pd.idle == pd.idle
}
fn pd_mem_is_on(pd: &Pd) -> bool {
    rd(PMU + PMU_MEM_STATUS + pd.m_off) & pd.m_status == 0
}

pub fn pd_dump(pd: &Pd) {
    crate::mmio::show("PMU PWR_GATE", PMU + PMU_PWR + pd.p_off);
    crate::mmio::show("PMU REPAIR_STATUS", PMU + PMU_REPAIR);
    crate::mmio::show("PMU MEM_STATUS", PMU + PMU_MEM_STATUS + pd.m_off);
    crate::mmio::show("PMU BUS_IDLE_REQ", PMU + PMU_REQ + pd.req_off);
    crate::mmio::show("PMU BUS_IDLE_ACK", PMU + PMU_ACK);
    crate::mmio::show("PMU BUS_IDLE_ST", PMU + PMU_IDLE);
}

/// A power domain switched on, its clocks already running (the caller's
/// work): the logic, its memories, then its bus let go of. A domain that is on
/// already may still have its bus parked; that is undone too. Ok says what had
/// to be done, Err what did not happen within 10 ms.
pub fn pd_power_on(pd: &Pd) -> Result<&'static str, &'static str> {
    const LIMIT_US: u64 = 10_000;
    let was_off = !pd_is_on(pd);
    if was_off {
        // its memories have a switch of their own. Found on while the logic was
        // off, they are taken through off and on again once the logic is up.
        let memories = pd_mem_is_on(pd);
        switch(PMU_PWR + pd.p_off, pd.pwr, 0);
        if memories {
            if !poll_us(LIMIT_US, || rd(PMU + PMU_CHAIN + pd.m_off) & pd.m_status != 0) {
                return Err("chain status never came on");
            }
            crate::time::delay_us(20);
            for (gate, want, late) in [(pd.pwr, false, "memory never powered down"), (0, true, "memory never powered up")] {
                switch(PMU_MEM_PWR + pd.p_off, pd.pwr, gate);
                if !poll_us(LIMIT_US, || pd_mem_is_on(pd) == want) {
                    return Err(late);
                }
            }
        }
        if !poll_us(LIMIT_US, || pd_is_on(pd)) {
            return Err("repair status never reported on");
        }
    }
    let parked = pd_is_idle(pd) || rd(PMU + PMU_REQ + pd.req_off) & pd.req != 0;
    if parked {
        switch(PMU_REQ + pd.req_off, pd.req, 0);
        if !poll_us(LIMIT_US, || rd(PMU + PMU_ACK) & pd.idle == 0) {
            return Err("bus idle ack never cleared");
        }
        if !poll_us(LIMIT_US, || !pd_is_idle(pd)) {
            return Err("bus stayed idle");
        }
    }
    Ok(match (was_off, parked) {
        (false, false) => "already on",
        (false, true) => "bus released from idle",
        (true, false) => "powered on",
        (true, true) => "powered on, bus released",
    })
}

/// Bits of one of the power unit's switch words (the upper half of the word
/// says which bits change; a 1 switches off, or asks for the bus to be parked).
fn switch(at: usize, bits: u32, to: u32) {
    wr(PMU + at, bits << 16 | to);
}

// ---- pins nothing here may drive ---------------------------------------------------
// board::HELD names them: another part on the board drives such a pin, or its
// level switches something a person has switched off. iomux, gpio_set,
// gpio_output and pull, the only ways HOM3OS has to a pin, refuse here, so no
// code above, no device tree and no typed command can do it; `wr` at the
// prompt goes to a register itself and asks `raw_breaks` first.
use crate::board::Held;

/// How often something asked for a held pin and was refused (said once after
/// the boot; the prompt's own commands say it themselves).
static REFUSED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

pub fn refused() -> u32 {
    REFUSED.load(core::sync::atomic::Ordering::Relaxed)
}

/// The rule for a pin, when it has one.
pub fn held(bank: u32, pin: u32) -> Option<&'static Held> {
    crate::board::HELD.iter().find(|h| h.bank == bank && h.pin == pin)
}

fn refuse() {
    REFUSED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// The bank of a GPIO controller by its base.
fn bank_of(base: usize) -> Option<u32> {
    GPIO_BANKS.iter().position(|&b| b == base).map(|b| b as u32)
}

/// Held as an input: a controller's base and pin.
fn held_at(base: usize, pin: u32) -> bool {
    bank_of(base).map_or(false, |b| held(b, pin).is_some())
}

/// Would this raw register write make a held pin an output, give it another
/// function or pull it up? The pin's reason when it would (`wr` at the prompt,
/// which goes to the register itself).
pub fn raw_breaks(a: usize, v: u32) -> Option<&'static str> {
    for h in crate::board::HELD.iter() {
        let base = gpio_base(h.bank);
        let half = if h.pin >= 16 { 4 } else { 0 };
        let b = 1u32 << (h.pin % 16);
        if a == base + GPIO_DDR + half && v & (b << 16) != 0 && v & b != 0 {
            return Some(h.why);
        }
        let sh = (h.pin % 4) * 4;
        for reg in mux_regs(h.bank, h.pin).iter().flatten() {
            let f = (v >> sh) & 0xF;
            // (bank 0's functions from 8 on: PMU2_IOC holds an 8, BUS_IOC the number)
            let ok = f == 0 || (h.func != 0 && (f == h.func || f == 8));
            if a == *reg && v & (0xF << (sh + 16)) != 0 && !ok {
                return Some(h.why);
            }
        }
        if let (false, Some((reg, sh))) = (h.up, pull_reg(h.bank, h.pin)) {
            if a == reg && v & (0x3 << (sh + 16)) != 0 && (v >> sh) & 0x3 == Pull::Up as u32 {
                return Some(h.why);
            }
        }
    }
    None
}

/// The registers a pin's function lies in (iomux below): one, or for bank 0
/// from B4 on two.
fn mux_regs(bank: u32, pin: u32) -> [Option<usize>; 2] {
    if bank != 0 {
        return [Some(BUS_IOC + (bank as usize) * 0x20 + ((pin / 4) as usize) * 4), None];
    }
    if pin < 12 {
        return [Some(PMU1_IOC + ((pin / 4) as usize) * 4), None];
    }
    let idx = ((pin - 12) / 4) as usize * 4;
    [Some(PMU2_IOC + idx), Some(BUS_IOC + 0x0C + idx)]
}

// ---- pinmux (pinctrl-rockchip.c, RK3588: bank n iomux at BUS_IOC + 0x20*n) -----------
/// 4-bit function field per pin, write-masked. Banks 1..4 only (bank 0 is PMU IOC).
pub fn iomux(bank: u32, pin: u32, func: u32) -> Option<usize> {
    if bank > 4 || pin > 31 {
        return None;
    }
    if let Some(h) = held(bank, pin) {
        if func != 0 && func != h.func {
            refuse();
            return None;
        }
    }
    let sh = (pin % 4) * 4;
    if bank == 0 {
        // GPIO0 lives in the power domain (pinctrl-rockchip rk3588_set_mux):
        // A0-B3 in PMU1_IOC; B4-D7 in PMU2_IOC for functions 0-7, and for
        // functions 8 and up PMU2_IOC takes 8 while BUS_IOC holds the function.
        if pin < 12 {
            let reg = PMU1_IOC + ((pin / 4) as usize) * 4;
            hiword(reg, 0xF << sh, (func & 0xF) << sh);
            return Some(reg);
        }
        let idx = ((pin - 12) / 4) as usize * 4;
        let pmu2 = PMU2_IOC + idx;
        if func < 8 {
            hiword(pmu2, 0xF << sh, func << sh);
            return Some(pmu2);
        }
        hiword(pmu2, 0xF << sh, 8 << sh);
        let bus = BUS_IOC + 0x0C + idx;
        hiword(bus, 0xF << sh, (func & 0xF) << sh);
        return Some(bus);
    }
    let reg = BUS_IOC + (bank as usize) * 0x20 + ((pin / 4) as usize) * 4;
    hiword(reg, 0xF << sh, (func & 0xF) << sh);
    Some(reg)
}

/// A pin's pull. Every bank of the RK3588 is of the 1.8 V-only kind
/// (pinctrl-rockchip.c, rk3588_pin_banks: PULL_TYPE_IO_1V8_ONLY), whose two
/// bits read 0 none, 1 pull-down, 2 none, 3 pull-up (rockchip_pull_list's row
/// for that kind; NetBSD's rk3588_iomux.c has the same).
#[derive(Clone, Copy, PartialEq)]
pub enum Pull {
    None = 0,
    Down = 1,
    Up = 3,
}

/// Where each pin's pull is (pinctrl-rockchip.c, rk3588_p_regs, as merged in
/// Linux's commit fdc33eba11c5 "pinctrl/rockchip: add rk3588 support"): the
/// first pin a register serves (bank * 32 + pin) and the register. A pin
/// takes the last row at or below it; its two bits are at (pin % 8) * 2.
/// The blocks follow the pins' supply, not their bank: GPIO2_A0-A5 and D0-D7
/// are the eMMC's, GPIO4_A0-C1 VCCIO6's, GPIO4_C2-C7 VCCIO3_5's, GPIO4_D
/// VCCIO2's.
const P_REGS: [(u32, usize); 23] = [
    (0, PMU1_IOC + 0x20),      // GPIO0_A0
    (8, PMU1_IOC + 0x24),      // GPIO0_B0
    (13, PMU2_IOC + 0x28),     // GPIO0_B5
    (16, PMU2_IOC + 0x2C),     // GPIO0_C0
    (24, PMU2_IOC + 0x30),     // GPIO0_D0
    (32, VCCIO1_4_IOC + 0x110), // GPIO1_A0
    (40, VCCIO1_4_IOC + 0x114), // GPIO1_B0
    (48, VCCIO1_4_IOC + 0x118), // GPIO1_C0
    (56, VCCIO1_4_IOC + 0x11C), // GPIO1_D0
    (64, EMMC_IOC + 0x120),    // GPIO2_A0
    (70, VCCIO3_5_IOC + 0x120), // GPIO2_A6
    (72, VCCIO3_5_IOC + 0x124), // GPIO2_B0
    (80, VCCIO3_5_IOC + 0x128), // GPIO2_C0
    (88, EMMC_IOC + 0x12C),    // GPIO2_D0
    (96, VCCIO3_5_IOC + 0x130), // GPIO3_A0
    (104, VCCIO3_5_IOC + 0x134), // GPIO3_B0
    (112, VCCIO3_5_IOC + 0x138), // GPIO3_C0
    (120, VCCIO3_5_IOC + 0x13C), // GPIO3_D0
    (128, VCCIO6_IOC + 0x140), // GPIO4_A0
    (136, VCCIO6_IOC + 0x144), // GPIO4_B0
    (144, VCCIO6_IOC + 0x148), // GPIO4_C0
    (146, VCCIO3_5_IOC + 0x148), // GPIO4_C2
    (152, VCCIO2_IOC + 0x14C), // GPIO4_D0
];

/// Where each pin's drive strength is (rk3588_ds_regs, the same commit): four
/// bits a pin at (pin % 4) * 4, holding the level itself (rockchip_set_drive
/// _perpin writes the strength as given on this chip).
const DS_REGS: [(u32, usize); 41] = [
    (0, PMU1_IOC + 0x10),      // GPIO0_A0
    (4, PMU1_IOC + 0x14),      // GPIO0_A4
    (8, PMU1_IOC + 0x18),      // GPIO0_B0
    (12, PMU2_IOC + 0x14),     // GPIO0_B4
    (16, PMU2_IOC + 0x18),     // GPIO0_C0
    (20, PMU2_IOC + 0x1C),     // GPIO0_C4
    (24, PMU2_IOC + 0x20),     // GPIO0_D0
    (28, PMU2_IOC + 0x24),     // GPIO0_D4
    (32, VCCIO1_4_IOC + 0x20), // GPIO1_A0
    (36, VCCIO1_4_IOC + 0x24), // GPIO1_A4
    (40, VCCIO1_4_IOC + 0x28), // GPIO1_B0
    (44, VCCIO1_4_IOC + 0x2C), // GPIO1_B4
    (48, VCCIO1_4_IOC + 0x30), // GPIO1_C0
    (52, VCCIO1_4_IOC + 0x34), // GPIO1_C4
    (56, VCCIO1_4_IOC + 0x38), // GPIO1_D0
    (60, VCCIO1_4_IOC + 0x3C), // GPIO1_D4
    (64, EMMC_IOC + 0x40),     // GPIO2_A0
    (68, VCCIO3_5_IOC + 0x44), // GPIO2_A4
    (72, VCCIO3_5_IOC + 0x48), // GPIO2_B0
    (76, VCCIO3_5_IOC + 0x4C), // GPIO2_B4
    (80, VCCIO3_5_IOC + 0x50), // GPIO2_C0
    (84, VCCIO3_5_IOC + 0x54), // GPIO2_C4
    (88, EMMC_IOC + 0x58),     // GPIO2_D0
    (92, EMMC_IOC + 0x5C),     // GPIO2_D4
    (96, VCCIO3_5_IOC + 0x60), // GPIO3_A0
    (100, VCCIO3_5_IOC + 0x64), // GPIO3_A4
    (104, VCCIO3_5_IOC + 0x68), // GPIO3_B0
    (108, VCCIO3_5_IOC + 0x6C), // GPIO3_B4
    (112, VCCIO3_5_IOC + 0x70), // GPIO3_C0
    (116, VCCIO3_5_IOC + 0x74), // GPIO3_C4
    (120, VCCIO3_5_IOC + 0x78), // GPIO3_D0
    (124, VCCIO3_5_IOC + 0x7C), // GPIO3_D4
    (128, VCCIO6_IOC + 0x80),  // GPIO4_A0
    (132, VCCIO6_IOC + 0x84),  // GPIO4_A4
    (136, VCCIO6_IOC + 0x88),  // GPIO4_B0
    (140, VCCIO6_IOC + 0x8C),  // GPIO4_B4
    (144, VCCIO6_IOC + 0x90),  // GPIO4_C0
    (146, VCCIO3_5_IOC + 0x90), // GPIO4_C2
    (148, VCCIO3_5_IOC + 0x94), // GPIO4_C4
    (152, VCCIO2_IOC + 0x98),  // GPIO4_D0
    (156, VCCIO2_IOC + 0x9C),  // GPIO4_D4
];

/// The register of a table's last row at or below the pin (pinctrl-rockchip's
/// rk3588_calc_pull_reg_and_bit and _drv_: from the last row down).
const fn row(t: &[(u32, usize)], bank: u32, pin: u32) -> Option<usize> {
    if bank > 4 || pin > 31 {
        return None;
    }
    let p = bank * 32 + pin;
    let mut i = t.len();
    while i > 0 {
        i -= 1;
        if p >= t[i].0 {
            return Some(t[i].1);
        }
    }
    None
}

/// One pin's pull: its register and the lowest of its two bits.
pub const fn pull_reg(bank: u32, pin: u32) -> Option<(usize, u32)> {
    match row(&P_REGS, bank, pin) {
        Some(r) => Some((r, (pin % 8) * 2)),
        None => None,
    }
}

/// One pin's drive strength: its register and the lowest of its four bits.
pub const fn drive_reg(bank: u32, pin: u32) -> Option<(usize, u32)> {
    match row(&DS_REGS, bank, pin) {
        Some(r) => Some((r, (pin % 4) * 4)),
        None => None,
    }
}

/// Pull of one pin, any bank: its two bits written, the rest of the
/// register held by the write mask. The register written.
pub fn pull(bank: u32, pin: u32, p: Pull) -> Option<usize> {
    let (reg, sh) = match pull_reg(bank, pin) {
        Some(x) => x,
        None => return None,
    };
    if p == Pull::Up && held(bank, pin).map_or(false, |h| !h.up) {
        refuse();
        return None;
    }
    hiword(reg, 0x3 << sh, (p as u32) << sh);
    Some(reg)
}

/// Drive strength of one pin, any bank: the level (0-15) in its four bits.
pub fn drive(bank: u32, pin: u32, level: u32) -> Option<usize> {
    let (reg, sh) = match drive_reg(bank, pin) {
        Some(x) => x,
        None => return None,
    };
    hiword(reg, 0xF << sh, (level & 0xF) << sh);
    Some(reg)
}

/// The function a pin is muxed to, as the IOC reports it (bank 0 A0-B3 from
/// PMU1_IOC, B4-D7 from PMU2_IOC, or BUS_IOC when PMU2_IOC says 8).
pub fn iomux_get(bank: u32, pin: u32) -> u32 {
    if bank > 4 || pin > 31 {
        return 0xFF;
    }
    let sh = (pin % 4) * 4;
    if bank == 0 {
        if pin < 12 {
            return (rd(PMU1_IOC + ((pin / 4) as usize) * 4) >> sh) & 0xF;
        }
        let idx = ((pin - 12) / 4) as usize * 4;
        let f = (rd(PMU2_IOC + idx) >> sh) & 0xF;
        if f < 8 {
            return f;
        }
        return (rd(BUS_IOC + 0x0C + idx) >> sh) & 0xF;
    }
    let reg = BUS_IOC + (bank as usize) * 0x20 + ((pin / 4) as usize) * 4;
    (rd(reg) >> sh) & 0xF
}

// ---- GPIO v2 (gpio-rockchip.c gpio_regs_v2) ------------------------------------------
const GPIO_DR: usize = 0x00;
const GPIO_DDR: usize = 0x08;
const GPIO_EXT: usize = 0x70;
pub const GPIO_VER: usize = 0x78;

/// The registers and bits that hold one pin of banks 1-4 as an output at a
/// level: (data register, direction register, mux register, bit in the data
/// and direction registers, mask in the mux register). What gpio_set,
/// gpio_output and iomux write for that pin, as addresses.
pub const fn pin_bits(bank: u32, pin: u32) -> (usize, usize, usize, u32, u32) {
    let base = gpio_base(bank);
    let off = if pin >= 16 { 4 } else { 0 };
    let b = 1u32 << (pin % 16);
    let mux = BUS_IOC + (bank as usize) * 0x20 + ((pin / 4) as usize) * 4;
    (base + GPIO_DR + off, base + GPIO_DDR + off, mux, b, 0xF << ((pin % 4) * 4))
}

pub fn gpio_set(base: usize, pin: u32, high: bool) {
    if held_at(base, pin) {
        refuse();
        return;
    }
    let off = if pin >= 16 { 4 } else { 0 };
    let b = 1u32 << (pin % 16);
    hiword(base + GPIO_DR + off, b, if high { b } else { 0 });
}

/// GPIO controller base by bank number (0 = PMU GPIO0, 1..4 = GPIO1..4).
pub const fn gpio_base(bank: u32) -> usize {
    match bank {
        0 => 0xFD8A_0000,
        1 => 0xFEC2_0000,
        2 => 0xFEC3_0000,
        3 => 0xFEC4_0000,
        _ => 0xFEC5_0000,
    }
}

/// The clocks of the five GPIO controllers and of bank 0's pin settings:
/// pclk_gpio1 and dbclk_gpio1 (CLKGATE_CON16 b14, b15), GPIO2 to GPIO4's
/// (CLKGATE_CON17 b0 to b5), GPIO0's (PMU CLKGATE_CON5 b5, b6) and
/// pclk_pmu1_ioc (PMU CLKGATE_CON1 b5). Open from reset on; asked for before
/// the first look at a pin all the same: a block with its clock stopped
/// stalls the bus.
pub fn gpio_clocks() {
    ungate(clkgate(16), (1 << 14) | (1 << 15));
    ungate(clkgate(17), 0x3F);
    ungate(pmu_clkgate(5), (1 << 5) | (1 << 6));
    ungate(pmu_clkgate(1), 1 << 5);
}

/// The input clock of the PWM block a channel is in, at 24 MHz from the
/// crystal: PWM4 to PWM7 (PWM1's block, 0xFEBD_00x0) by CLKSEL_CON59 [13:12]
/// (100 MHz, 50 MHz, 24 MHz), its gates pclk_pwm1 and clk_pwm1 in
/// CLKGATE_CON15 b3 and b4 (clk-rk3588.c). The channels in the power domain
/// (0xFD8B_00x0) have theirs from the display's first stage.
pub fn pwm_clock(channel: usize) {
    if channel & !0xFFF == 0xFEBD_0000 {
        hiword(clksel(59), 0x3 << 12, 2 << 12);
        ungate(clkgate(15), (1 << 3) | (1 << 4));
    }
}

pub fn gpio_output(base: usize, pin: u32) {
    if held_at(base, pin) {
        refuse();
        return;
    }
    let off = if pin >= 16 { 4 } else { 0 };
    let b = 1u32 << (pin % 16);
    hiword(base + GPIO_DDR + off, b, b);
}

const GPIO_INT_EN: usize = 0x10;
const GPIO_INT_MASK: usize = 0x18;
const GPIO_INT_TYPE: usize = 0x20;
const GPIO_INT_BOTHEDGE: usize = 0x30;
const GPIO_DEBOUNCE: usize = 0x38;
const GPIO_INT_STATUS: usize = 0x50;
const GPIO_PORT_EOI: usize = 0x60;

/// Interrupt on both edges of one pin (gpio-rockchip v2: the _L/_H halves
/// carry a write-enable mask in their upper 16 bits).
pub fn gpio_irq_enable(base: usize, pin: u32) {
    let off = if pin >= 16 { 4 } else { 0 };
    let bit = 1u32 << (pin % 16);
    hiword(base + GPIO_DEBOUNCE + off, bit, 0);
    hiword(base + GPIO_INT_TYPE + off, bit, bit); // 1 = edge
    hiword(base + GPIO_INT_BOTHEDGE + off, bit, bit);
    hiword(base + GPIO_INT_MASK + off, bit, 0); // 0 = not masked
    hiword(base + GPIO_PORT_EOI + off, bit, bit);
    hiword(base + GPIO_INT_EN + off, bit, bit);
}

pub fn gpio_irq_disable(base: usize, pin: u32) {
    let off = if pin >= 16 { 4 } else { 0 };
    let bit = 1u32 << (pin % 16);
    hiword(base + GPIO_INT_EN + off, bit, 0);
    hiword(base + GPIO_INT_MASK + off, bit, bit);
}

/// Pending interrupt bits of a bank (all 32 pins), and clear them.
pub fn gpio_irq_take(base: usize) -> u32 {
    let st = rd(base + GPIO_INT_STATUS);
    if st & 0xFFFF != 0 {
        hiword(base + GPIO_PORT_EOI, st & 0xFFFF, st & 0xFFFF);
    }
    if st >> 16 != 0 {
        hiword(base + GPIO_PORT_EOI + 4, st >> 16, st >> 16);
    }
    st
}

pub fn gpio_input(base: usize, pin: u32) {
    let off = if pin >= 16 { 4 } else { 0 };
    let b = 1u32 << (pin % 16);
    hiword(base + GPIO_DDR + off, b, 0);
}

pub fn gpio_level(base: usize, pin: u32) -> u32 {
    (rd(base + GPIO_EXT) >> (pin & 31)) & 1
}

// ---- PWM v2 (pwm-rockchip.c pwm_data_v2: cntr 0x0, period 0x4, duty 0x8, ctrl 0xc) ---
const PWM_PERIOD: usize = 0x04;
const PWM_DUTY: usize = 0x08;
const PWM_CTRL: usize = 0x0C;
// PWM_ENABLE b0 | PWM_CONTINUOUS b1 | PWM_DUTY_POSITIVE b3 (INACTIVE_NEGATIVE, OUTPUT_LEFT = 0)
pub const PWM_CTRL_ON: u32 = (1 << 0) | (1 << 1) | (1 << 3);

/// Program and enable one channel. Returns (period, duty) in input-clock ticks.
pub fn pwm_on(base: usize, clk_hz: u64, period_ns: u32, duty_num: u32, duty_den: u32) -> (u32, u32) {
    let period = drc_u64((period_ns as u64) * clk_hz, 1_000_000_000) as u32;
    let den = if duty_den == 0 { 1 } else { duty_den };
    let duty = ((period as u64) * (duty_num as u64) / (den as u64)) as u32;
    wr(base + PWM_CTRL, 0);
    wr(base + PWM_PERIOD, period);
    wr(base + PWM_DUTY, duty);
    wr(base + PWM_CTRL, PWM_CTRL_ON);
    (period, duty)
}

/// Stop one channel (its output goes to its idle level: the backlight off).
pub fn pwm_off(base: usize) {
    wr(base + PWM_CTRL, 0);
}

pub fn pwm_dump(base: usize) {
    crate::mmio::show("PWM PERIOD", base + PWM_PERIOD);
    crate::mmio::show("PWM DUTY", base + PWM_DUTY);
    crate::mmio::show("PWM CTRL", base + PWM_CTRL);
}

fn drc_u64(a: u64, b: u64) -> u64 {
    crate::calc::drc(a, b)
}

/// The chip's own interrupt for its debug UART: UART2 (0xFEB5_0000) is GIC SPI
/// 333, interrupt id 365 (rk3588-base.dtsi; the Orange Pi 5 Plus's tree passes
/// the same). A loader whose tree names no console (Forlinx's: its console is
/// the FIQ debugger) still gets an interrupt-driven console. None for any other
/// base: only the tree's word there.
pub fn uart_intid(base: usize) -> Option<u32> {
    if base == 0xFEB5_0000 {
        Some(32 + 333)
    } else {
        None
    }
}
