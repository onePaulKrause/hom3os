//! The native display: VOP2 VP3 -> DSI -> DC-PHY -> panel, no Linux.
//! Which of the chip's two MIPI links the panel hangs on (the Orange Pi's on
//! DSI1) and which lines power, reset and light it is the board's fact
//! (board::panel). A board with no panel runs the six
//! stages that are the chip's own (clocks, power domain, resets, VOP core,
//! VP3 timing, the UI window): the 800x1280 UI then lives in the framebuffer
//! at the panel's timing and HDMI shows it, and no panel line, DSI lane or
//! backlight pin is touched.
//!
//! Eleven stages, each printing PASS / WARN / FAIL with register readback.
//! Only a failure that makes further MMIO unsafe (the power domain) stops the
//! run; everything else continues, so one boot tests as much of the path as it
//! can and the UART log alone says where it broke. Ordering follows the Linux
//! DRM commit: CRTC (VOP) first, then DSI pre-enable (host + PHY, command
//! mode), panel prepare (init table), encoder enable (GRF), DSI enable (video),
//! panel enable (display on), backlight, and the plane (UI window) last.
//! Before the window exists the VOP paints its background dark: dark
//! glass = VOP->DSI->panel works; UI on screen = the framebuffer path works.

use crate::board;
use crate::calc;
use crate::draw;
use crate::dsi;
use crate::mmio::{hiword, note, note_dec, rd, show};
use crate::panel;
use crate::rk3588 as soc;
use crate::time;
use crate::vop2::{self, Vop};
use crate::{put_dec, put_hex32, put_u64, puts};

/// The MIPI link the panel hangs on. With no panel the video port's timing
/// goes to the second one's interface inside the chip, as ever; its host and
/// its PHY stay as they are.
fn link() -> &'static soc::Mipi {
    &soc::MIPI[board::panel().map_or(1, |p| p.mipi)]
}
/// iommu@fdd97e00 (live DT, two banks); RK_MMU_STATUS = +0x04, b0 paging.
const IOMMU0: usize = 0xFDD9_7E00;
const IOMMU1: usize = 0xFDD9_7F00;

#[derive(Clone, Copy, PartialEq)]
enum V {
    Pass,
    Warn,
    Fail,
}

struct Tally {
    n: u32,
    total: u32,
    pass: u32,
    warn: u32,
    fail: u32,
}

impl Tally {
    fn begin(&mut self, name: &str) {
        self.n += 1;
        puts("\n[display ");
        put_dec(self.n);
        puts("/");
        put_dec(self.total);
        puts("] ");
        puts(name);
        puts("\n");
    }
    fn end(&mut self, v: V, why: &str) {
        puts("  => ");
        match v {
            V::Pass => {
                self.pass += 1;
                puts("PASS");
            }
            V::Warn => {
                self.warn += 1;
                puts("WARN");
            }
            V::Fail => {
                self.fail += 1;
                puts("FAIL");
            }
        }
        if !why.is_empty() {
            puts(" (");
            puts(why);
            puts(")");
        }
        puts("\n");
    }
}

fn summary(t: &Tally, t0: u64) {
    crate::mmio::journal::keep_phase(false);
    puts("\n== display: ");
    put_dec(t.pass);
    puts(" PASS, ");
    put_dec(t.warn);
    puts(" WARN, ");
    put_dec(t.fail);
    puts(" FAIL of ");
    put_dec(t.total);
    puts(" stages, ");
    put_u64(time::us_since(t0) / 1000);
    puts(" ms\n");
}

fn hz_line(name: &str, hz: u64, tag: &str) {
    puts("    ");
    puts(name);
    puts(" = ");
    put_u64(hz);
    puts(" Hz");
    if !tag.is_empty() {
        puts(" (");
        puts(tag);
        puts(")");
    }
    puts("\n");
}

/// GPIO controller base -> bank number (live DT gpio@fec20000.. = GPIO1..4).
fn gpio_bank(base: usize) -> Option<u32> {
    match base {
        0xFEC2_0000 => Some(1),
        0xFEC3_0000 => Some(2),
        0xFEC4_0000 => Some(3),
        0xFEC5_0000 => Some(4),
        _ => None,
    }
}

/// Bring the panel up. `fb_base`/`fb_len` is the Normal-NC carve-out from the
/// linker script. Returns the canvas to draw into (Some even if the VOP could
/// not be driven, so the caller's render loop stays uniform).
pub fn bring_up(fb_base: usize, fb_len: usize) -> Option<draw::Canvas> {
    bring_up_with(fb_base, fb_len, false)
}

/// What the panel last said of itself (its power mode byte), or none.
static PANEL_ANSWER: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(NO_ANSWER);
const NO_ANSWER: u32 = 0xFFFF_FFFF;

/// The panel's power mode byte (DCS 0x0A) as words: (sleep out, display on).
pub const fn power_bits(v: u8) -> (bool, bool) {
    (v & (1 << 4) != 0, v & (1 << 2) != 0)
}

/// Ask the panel for its power mode over the link (the host must be in
/// command mode), say the answer after `lead`, and remember it. The panel
/// answering at all proves the link both ways; "sleep out" proves it still
/// holds the settings it was sent (a panel that was reset or lost power
/// answers "asleep").
pub fn ask_panel(lead: &str) -> Option<u8> {
    let r = dsi::ask(link(), 0x0A);
    puts(lead);
    match r {
        Ok(v) => {
            let (awake, on) = power_bits(v);
            puts("power mode ");
            put_hex32(v as u32);
            puts(if awake { ": sleep out (it holds its settings)" } else { ": ASLEEP (its settings are gone)" });
            puts(if on { ", display on\n" } else { ", display off\n" });
            PANEL_ANSWER.store(v as u32, core::sync::atomic::Ordering::Relaxed);
            Some(v)
        }
        Err(e) => {
            puts("nothing usable (");
            puts(e);
            puts(")\n");
            PANEL_ANSWER.store(NO_ANSWER, core::sync::atomic::Ordering::Relaxed);
            None
        }
    }
}

/// `panel hold N` (the terminal): the panel's link held in its stop state
/// for N seconds the way the handoff to HOM3 Linux holds it (video stopped at
/// the DSI host, the video port in standby, the host and its PHY left
/// powered), then the whole display brought up again as Linux brings it up:
/// the host reset and set up afresh, video started, and the panel itself
/// left alone (no power cycle, no reset, no settings, no display-on). The
/// panel is asked for its power mode before, after the wait, and after the
/// host's fresh start: "sleep out" each time means it kept its settings, and
/// needs nobody watching the glass. The backlight stays on meanwhile.
pub fn hold_test(fb_base: usize, fb_len: usize, seconds: u32) {
    if board::panel().is_none() {
        puts("panel hold: there is no panel here\n");
        return;
    }
    puts("\npanel hold: the panel's link rests in its stop state for ");
    put_dec(seconds);
    puts(" s (its power and reset lines are not touched; the backlight stays on), then video again with nothing sent to the panel\n");
    let cmd_ok = dsi::rest(link());
    let v = crate::vop2::Vop { base: 0xFDD9_0000, vp: 3 };
    v.vp_standby();
    v.cfg_done();
    time::delay_ms(40);
    if !cmd_ok {
        puts("panel hold: the DSI host did not report command mode\n");
    }
    let before = ask_panel("panel hold: before the wait the panel answers: ");
    for _ in 0..seconds {
        time::delay_ms(1000);
        puts(".");
    }
    puts("\n");
    let after = ask_panel("panel hold: after the wait the panel answers: ");
    let _ = bring_up_with(fb_base, fb_len, true);
    let fresh = PANEL_ANSWER.load(core::sync::atomic::Ordering::Relaxed);
    let awake = |x: Option<u8>| x.map(|b| power_bits(b).0);
    puts("panel hold: ");
    match (awake(before), awake(after), if fresh == NO_ANSWER { None } else { Some(power_bits(fresh as u8).0) }) {
        (Some(true), Some(true), Some(true)) => puts("the panel kept its settings through the wait and through the host's fresh start: what `linux` relies on holds\n"),
        (_, Some(false), _) | (_, _, Some(false)) => puts("the panel LOST its settings: `linux` cannot show HOM3 Linux on it this way; `linux monitor` meanwhile\n"),
        _ => puts("the panel did not answer every time, so the glass decides: the screen back = it kept its settings\n"),
    }
}

/// The panel's link in its stop state, video stopped at its DSI host (the
/// handoff to HOM3 Linux that leaves the panel lit). False: the host did not
/// confirm it in time.
pub fn link_rests() -> bool {
    dsi::rest(link())
}

/// `kept`: the panel is already powered and set up and stays exactly so:
/// stage 6 leaves its two lines alone, stage 8 sends nothing, stage 9 starts
/// video without the display-on command.
pub fn bring_up_with(fb_base: usize, fb_len: usize, kept: bool) -> Option<draw::Canvas> {
    // every register first written from here to the summary is the panel's
    // (mmio::journal keep): a handoff that leaves the panel on skips them
    crate::mmio::journal::keep_phase(true);
    let wired = board::panel();
    let l = link();
    let mut t = Tally { n: 0, total: if wired.is_some() { 11 } else { 6 }, pass: 0, warn: 0, fail: 0 };
    let t0 = time::cntpct();
    puts("\n== display: VOP2 VP");
    put_dec(panel::VOP2_VP);
    if wired.is_some() {
        puts(" -> DSI");
        put_dec(l.n);
        puts(" -> DC-PHY");
        put_dec(l.n);
        puts(" -> ");
        puts(dsi::name());
    } else {
        puts(if board::takes_panel() { ", the UI's timing and framebuffer; no panel is plugged in (" } else { ", the UI's timing and framebuffer; no panel is wired on this board (" });
        puts(board::ID);
        puts("): its screen is the HDMI monitor, and the panel's lines, the DSI link and the backlight are left alone");
    }
    puts("\n   mode ");
    put_dec(panel::HACTIVE);
    puts("x");
    put_dec(panel::VACTIVE);
    puts(", pclk ");
    put_dec(dsi::pclk_khz());
    puts(" kHz nominal, ");
    put_dec(dsi::lanes());
    puts(" lanes, ");
    puts("fb ");
    put_hex32(fb_base as u32);
    puts("\n");

    // ------------------------------------------------------------------ 1 clocks
    t.begin("clocks: PLL readout, gates, VOP / DSI / PHY / PWM clock tree");
    let (gpll, gok) = soc::pll_hz(&soc::GPLL);
    let (cpll, cok) = soc::pll_hz(&soc::CPLL);
    hz_line("gpll", gpll, if gok { "readout" } else { "nominal: readout implausible" });
    hz_line("cpll", cpll, if cok { "readout" } else { "nominal: readout implausible" });
    let gates = soc::display_gates(l);
    for g in gates.iter() {
        soc::ungate(g.0, g.1);
    }
    // CLKSEL110: aclk_vop_root = gpll/2 (mux[7:5]=0 div[4:0]=1), aclk_vop_low_root
    // 400M, hclk_vop_root 200M, pclk_vop_root 100M (mux fields 0).
    hiword(soc::clksel(110), 0x3FFF, 0x0001);
    // CLKSEL115 b9: aclk_vop_sub_src = aclk_vop_root
    hiword(soc::clksel(115), 1 << 9, 0);
    // dclk_vop3 (CLKSEL113 mux[8:7] {gpll,cpll,v0pll,aupll} div[6:0])
    let target = (dsi::pclk_khz() as u64) * 1000;
    let parents = [(0u32, gpll), (1u32, cpll)];
    let mut clk_ok = true;
    let pixel_hz = match calc::pick_div(target, &parents, 128) {
        Some(p) => {
            hiword(soc::clksel(113), 0x1FF, (p.mux << 7) | p.field);
            puts(if p.mux == 0 { "    dclk_vop3 = gpll / " } else { "    dclk_vop3 = cpll / " });
            put_dec(p.field + 1);
            puts(" = ");
            put_u64(p.hz);
            puts(" Hz\n");
            p.hz
        }
        None => {
            clk_ok = false;
            target
        }
    };
    // DSI sys_clk (DSI0 CLKSEL114, DSI1 CLKSEL115, mux[8:7] {gpll,cpll,v0pll,spll}
    // div[6:0]): keep the boot setting when it is a sane rate from a known PLL,
    // else gpll/4.
    let vsys = rd(l.clksel);
    let smux = (vsys >> 7) & 0x3;
    let sdiv = ((vsys & 0x7F) as u64) + 1;
    let sparent: u64 = match smux {
        0 => gpll,
        1 => cpll,
        _ => 0,
    };
    let mut sys_hz = if sparent != 0 { sparent / sdiv } else { 0 };
    if sys_hz < 100_000_000 || sys_hz > 400_000_000 {
        hiword(l.clksel, 0x1FF, 3); // gpll / 4
        sys_hz = gpll / 4;
        hz_line("dsi sys_clk", sys_hz, "set to gpll/4");
    } else {
        hz_line("dsi sys_clk", sys_hz, "boot setting kept");
    }
    // DC-PHY reference must be 24 MHz (PMU CLKSEL14 mux[8:7]=xin24m, div 0).
    let r14 = rd(soc::pmu_clksel(14));
    if ((r14 >> 7) & 0x3) != 0 || (r14 & 0x7F) != 0 {
        hiword(soc::pmu_clksel(14), 0x1FF, 0);
        puts("    dcphy ref forced to xin24m\n");
    }
    // PWM input clock = xin24m (PMU CLKSEL2 mux[10:9] = 2) so periods are exact.
    hiword(soc::pmu_clksel(2), 0x3 << 9, 2 << 9);
    let mut gates_ok = true;
    for g in gates.iter() {
        if rd(g.0) & g.1 != 0 {
            gates_ok = false;
            puts("    still gated: ");
            puts(g.2);
            puts("\n");
        }
    }
    show("CRU CLKSEL110", soc::clksel(110));
    show("CRU CLKSEL113", soc::clksel(113));
    show(if l.n == 0 { "CRU CLKSEL114" } else { "CRU CLKSEL115" }, l.clksel);
    show("CRU GATE52", soc::clkgate(52));
    show("CRU GATE53", soc::clkgate(53));
    show("PMU CLKSEL14", soc::pmu_clksel(14));
    if !clk_ok || !gates_ok {
        t.end(V::Fail, if clk_ok { "gate did not open" } else { "no dclk divider" });
    } else if !gok || !cok {
        t.end(V::Warn, "PLL readout implausible, nominal rates assumed");
    } else {
        t.end(V::Pass, "");
    }

    // ------------------------------------------------------------ 2 power domain
    t.begin(if l.n == 0 { "power domain PD_VOP (VOP2 + DSI0)" } else { "power domain PD_VOP (VOP2 + DSI1)" });
    let pd = soc::pd_power_on(&soc::PD_VOP);
    soc::pd_dump(&soc::PD_VOP);
    match pd {
        Ok(what) => t.end(V::Pass, what),
        Err(e) => {
            t.end(V::Fail, e);
            puts("   PD_VOP unusable: stopping (touching VOP/DSI now would stall the bus)\n");
            summary(&t, t0);
            return None;
        }
    }

    // -------------------------------------------------------------------- 3 resets
    t.begin(if l.n == 0 { "resets: VOP released, DSI0 APB pulse, DC-PHY state" } else { "resets: VOP released, DSI1 APB pulse, DC-PHY state" });
    let vop_rsts = [soc::RST_A_VOP, soc::RST_H_VOP, soc::RST_D_VOP3];
    if board::LOADER_LIT && !kept {
        // This board's boot loader shows its own picture and leaves the
        // display controller running it. Everything after this line was
        // proven from the state a cold start leaves (the Orange Pi's loader
        // starts no display), so the controller goes back to exactly that.
        // The order is the one the handoff to HOM3 Linux uses on the Orange
        // Pi: every video port into standby and latched, frames allowed to
        // end so no read from memory is under way, then the resets: the bus,
        // the registers and the four pixel clocks asserted together and
        // released (mainline vop2 resets a port's pixel clock for the same
        // reason: a port reprogrammed while it runs can give a lost or wrong
        // HDMI signal). The HDMI transmitter and its PHY get their own
        // resets in the HDMI stages.
        puts("    the boot loader's picture: touching VOP2 @");
        put_hex32(panel::VOP2_BASE as u32);
        puts(" to stop it (log stops here = bus stall)\n");
        // its registers are read only when its bus and register resets are
        // released: a block held in reset can stall the bus when touched
        let held = soc::rst_is_asserted(soc::RST_A_VOP) || soc::rst_is_asserted(soc::RST_H_VOP);
        let answers = !held && Vop { base: panel::VOP2_BASE, vp: 0 }.version() == vop2::VERSION_RK3588;
        if answers {
            for vp in 0..4 {
                let v = Vop { base: panel::VOP2_BASE, vp };
                v.vp_standby();
                v.cfg_done();
            }
            time::delay_ms(100);
        }
        let all = [soc::RST_A_VOP, soc::RST_H_VOP, soc::RST_D_VOP0, soc::RST_D_VOP1, soc::RST_D_VOP2, soc::RST_D_VOP3];
        for &id in all.iter() {
            soc::rst_assert(id);
        }
        time::delay_us(20);
        for &id in all.iter() {
            soc::rst_deassert(id);
        }
        time::delay_us(20);
        puts(if answers {
            "    the display controller is back in its power-on state (its ports stopped, then its bus, registers and four pixel clocks reset)\n"
        } else {
            "    the display controller was held in reset or did not answer as an RK3588's: its resets pulsed all the same\n"
        });
    }
    let mut released = 0u32;
    for &id in vop_rsts.iter() {
        if soc::rst_is_asserted(id) {
            soc::rst_deassert(id);
            released += 1;
        }
    }
    // dw-mipi-dsi2.c probe: pclk on, assert apb reset, 10-20 us, deassert
    soc::rst_assert(l.rst_dsi);
    time::delay_us(20);
    soc::rst_deassert(l.rst_dsi);
    show("CRU SOFTRST_CON52", soc::rst_reg(soc::RST_A_VOP));
    show("CRU SOFTRST_CON53", soc::rst_reg(soc::RST_D_VOP3));
    show(if l.n == 0 { "CRU SOFTRST_CON03" } else { "CRU SOFTRST_CON04" }, soc::rst_reg(l.rst_phy_p));
    show("PMU1CRU SOFTRST_CON04", soc::rst_reg(l.rst_phy_m));
    let stuck = vop_rsts.iter().any(|&id| soc::rst_is_asserted(id)) || soc::rst_is_asserted(l.rst_dsi);
    if stuck {
        t.end(V::Fail, "a reset stayed asserted");
    } else if released > 0 {
        t.end(V::Pass, "VOP resets were asserted, released");
    } else {
        t.end(V::Pass, "");
    }

    // ----------------------------------------------------------------- 4 VOP core
    t.begin("VOP2 core: identity, internal power, auto-gating off");
    puts("    touching VOP2 @");
    put_hex32(panel::VOP2_BASE as u32);
    puts(" (log stops here = bus stall)\n");
    let vop = Vop { base: panel::VOP2_BASE, vp: panel::VOP2_VP as usize };
    let ver = vop.version();
    note("VOP2 VERSION_INFO", ver);
    let vop_ok = ver == vop2::VERSION_RK3588;
    let (old_layer, old_port) = if vop_ok {
        show("IOMMU0 STATUS", IOMMU0 + 4);
        show("IOMMU1 STATUS", IOMMU1 + 4);
        let (l, p, pdc) = vop.enable();
        note("OVL_LAYER_SEL at boot", l);
        note("OVL_PORT_SEL at boot", p);
        note("SYS_PD_CTRL after enable", pdc);
        let iommu_on = (rd(IOMMU0 + 4) & 1) != 0 || (rd(IOMMU1 + 4) & 1) != 0;
        if iommu_on {
            t.end(V::Warn, "VOP IOMMU paging is on: scanout addresses would be IOVAs");
        } else {
            t.end(V::Pass, "IOMMU bypass");
        }
        (l, p)
    } else {
        t.end(V::Fail, "not an RK3588 VOP2: skipping VOP stages, still testing DSI + panel");
        (0, 0)
    };

    // ------------------------------------------------------------ 5 VP3 + mux
    let mode = calc::Mode::from_panel((pixel_hz / 1000) as u32);
    t.begin(if l.n == 0 { "VOP2 VP3 timing -> MIPI0 interface" } else { "VOP2 VP3 timing -> MIPI1 interface" });
    if vop_ok {
        let vpr = calc::vp_regs(&mode, vop2::VP3_BG_DLY);
        let (clkc, die, dic, dip) = vop.intf_mux_mipi(l.n, (mode.clock_khz as u64) * 1000);
        note("VP_CLK_CTRL", clkc);
        note("DSP_IF_EN", die);
        note("DSP_IF_CTRL", dic);
        note("DSP_IF_POL", dip);
        vop.vp_enable(&vpr, vop2::bg10(draw::BG)); // dark first light; the logo window follows
        let applied = vop.wait_cfg_done(100_000);
        let frames = vop.frames_running(100_000);
        vop.dump_vp();
        if frames && applied {
            t.end(V::Pass, "timing generator running");
        } else if frames {
            t.end(V::Warn, "frames running, cfg_done not acknowledged");
        } else {
            t.end(V::Fail, "no frame start in 100 ms (dclk / standby?)");
        }
    } else {
        t.end(V::Fail, "skipped: VOP not identified");
    }

    // Stages 6 to 9 and 11 are the panel's: its two lines, the DSI link, its
    // settings, video to it, its backlight. With no panel wired none of them
    // runs, and none of their pins or lanes is touched.
    if let Some(pw) = wired {
        // ------------------------------------------------------------ 6 panel GPIOs
        t.begin("panel GPIOs: enable + reset as outputs, panel held off");
        let (en_base, en_pin) = pw.enable;
        let (rst_base, rst_pin) = pw.reset;
        let en_bank = gpio_bank(en_base);
        let rst_bank = gpio_bank(rst_base);
        if !kept {
            if let Some(b) = en_bank {
                soc::iomux(b, en_pin, 0);
            }
            if let Some(b) = rst_bank {
                soc::iomux(b, rst_pin, 0);
            }
            // reset is active-low: LOW = asserted. Power off first for a clean cycle
            // (the driver's own unprepare order: reset asserted, then enable low).
            soc::gpio_set(rst_base, rst_pin, false);
            soc::gpio_output(rst_base, rst_pin);
            {
                soc::gpio_set(en_base, en_pin, false);
                soc::gpio_output(en_base, en_pin);
                time::delay_ms(20);
            }
        }
        show("GPIO(enable) VER_ID", en_base + soc::GPIO_VER);
        let el = soc::gpio_level(en_base, en_pin);
        let rl = soc::gpio_level(rst_base, rst_pin);
        note("enable pin level", el);
        note("reset pin level", rl);
        if en_bank.is_none() || rst_bank.is_none() {
            t.end(V::Fail, "GPIO base is not a bank 1..4 controller");
        } else if kept {
            if el == 1 && rl == 1 {
                t.end(V::Pass, "left as they are: power on, reset released");
            } else {
                t.end(V::Fail, "the panel has lost power or is held in reset: its settings are gone");
            }
        } else if el != 0 || rl != 0 { t.end(V::Warn, "pin readback not low");
        } else {
            t.end(V::Pass, "");
        }

        // ------------------------------------------------------- 7 DSI host + DC-PHY
        t.begin(if l.n == 0 { "DSI0 host + DC-PHY0: PLL, lanes, command mode" } else { "DSI1 host + DC-PHY1: PLL, lanes, command mode" });
        match dsi::up(l, &mode, sys_hz) {
            Ok(()) => t.end(V::Pass, "PLL locked, command mode"),
            Err(e) => t.end(V::Fail, e),
        }

        // ---------------------------------------------------------- 8 panel init
        t.begin("panel power sequence + DCS init table (low-power mode)");
        if !kept {
            soc::gpio_set(en_base, en_pin, true);
            time::delay_ms(panel::T_ENABLE_MS as u64);
            soc::gpio_set(rst_base, rst_pin, false);
            time::delay_ms(panel::T_RESET_ASSERT_MS as u64);
            soc::gpio_set(rst_base, rst_pin, true);
            time::delay_ms(panel::T_RESET_RELEASE_MS as u64);
        }
        note("enable pin level", soc::gpio_level(en_base, en_pin));
        note("reset pin level", soc::gpio_level(rst_base, rst_pin));
        let mut sent = 0u32;
        let mut failed = 0u32;
        let mut first_err: &str = "";
        // the panel left alone: nothing sent
        if !kept {
            dsi::settings(|kind, bytes, wait_ms| {
                match dsi::send(l, kind, bytes) {
                    Ok(()) => sent += 1,
                    Err(e) => {
                        failed += 1;
                        if first_err.is_empty() {
                            first_err = e;
                        }
                    }
                }
                if wait_ms > 0 {
                    time::delay_ms(wait_ms as u64);
                }
            });
        }
        note_dec("commands sent", sent as u64);
        note_dec("commands failed", failed as u64);
        dsi::dump(l, false);
        // the panel's own word, read back over the link (said, not judged: a
        // panel that does not answer reads still lights up as before)
        let said = ask_panel("    the panel answers: ");
        if kept {
            match said.map(power_bits) {
                Some((true, _)) => t.end(V::Pass, "left alone, and it still holds its settings"),
                Some((false, _)) => t.end(V::Fail, "left alone, and it has lost its settings"),
                None => t.end(V::Warn, "left alone; it did not answer"),
            }
        } else if failed == 0 {
            t.end(V::Pass, "");
        } else {
            t.end(V::Fail, first_err);
        }

        // ----------------------------------------------------------- 9 video on
        t.begin("video: IPI colour depth, burst video mode, display on");
        hiword(l.grf, 0xF << 4, 5 << 4); // IPI_COLOR_DEPTH = IPI_DEPTH_8_BITS
        show(if l.n == 0 { "VOP_GRF DSI0 IPI" } else { "VOP_GRF DSI1 IPI" }, l.grf);
        let (st, vid_ok) = dsi::video(l);
        note("DSI MODE_STATUS", st);
        time::delay_ms(panel::T_PRE_ON_MS as u64);
        // mipi_dsi_dcs_set_display_on; not sent to a panel left alone
        let on = if kept { Ok(()) } else { dsi::send(l, 0x05, &[0x29]) };
        time::delay_ms(panel::T_POST_ON_MS as u64);
        dsi::dump(l, false);
        if vid_ok && on.is_ok() && (st & 0x7) == 3 {
            t.end(V::Pass, "video mode, display on sent");
        } else if vid_ok && on.is_ok() {
            t.end(V::Warn, "MODE_STATUS is not exactly VIDEO (3)");
        } else if vid_ok {
            t.end(V::Warn, "display-on command did not drain");
        } else {
            t.end(V::Fail, "video mode not reported");
        }
    }

    // ---------------------------------------------------------- 10 the mark, then light
    // the HOM3 mark is drawn and scanned out before the backlight comes on:
    // the panel's first light is the mark itself, never a dark or stale frame
    t.begin("UI window: Esmart3 scanning the framebuffer");
    let w = panel::HACTIVE as usize;
    let h = panel::VACTIVE as usize;
    let mut canvas: Option<draw::Canvas> = None;
    if fb_len < w * h * 4 {
        t.end(V::Fail, "framebuffer carve-out too small for the panel");
    } else {
        let cv = draw::Canvas { fb: fb_base as *mut u32, w, h, stride: w };
        draw::boot_screen(&cv); // the mark at first light; the UI replaces it once the stages are done
        if vop_ok {
            let (ls, ps, latched, valid) = vop.setup_overlay(&vop2::ESMART3, old_layer, old_port);
            note("OVL_LAYER_SEL", ls);
            note("OVL_PORT_SEL", ps);
            vop.window_update(&vop2::ESMART3, fb_base as u32, w as u32, h as u32, (w * 4) as u32);
            vop.set_bg(vop2::bg10(draw::BG));
            vop.cfg_done();
            let applied = vop.wait_cfg_done(100_000);
            time::delay_ms(40); // two frames: let an underflow show up if there is one
            let underflow = vop.underflow_seen();
            vop.dump_win(&vop2::ESMART3);
            vop.dump_sys();
            if !valid {
                puts("    boot OVL_LAYER_SEL was not a permutation: rebuilt\n");
            }
            if applied && latched && !underflow {
                t.end(V::Pass, "UI is being scanned out");
            } else if applied {
                t.end(V::Warn, if underflow { "POST_BUF_EMPTY: VOP starved" } else { "port mux latch timed out" });
            } else {
                t.end(V::Fail, "window config not latched");
            }
        } else {
            t.end(V::Fail, "skipped: VOP not identified");
        }
        canvas = Some(cv);
    }

    if let Some(pw) = wired {
        // ---------------------------------------------------------- 11 backlight (first light)
        t.begin("backlight: the panel's PWM channel, 40 kHz");
        let (pbank, ppin, pfunc) = pw.pwm_pin;
        soc::pwm_clock(pw.pwm); // (its own block's, where stage 1 has not set it)
        let muxed = soc::iomux(pbank, ppin, pfunc).is_some();
        let (per, duty) = soc::pwm_on(pw.pwm, 24_000_000, pw.pwm_period_ns, pw.level, 255);
        note_dec("period ticks", per as u64);
        note_dec("duty ticks", duty as u64);
        soc::pwm_dump(pw.pwm);
        let pin_ok = muxed && soc::iomux_get(pbank, ppin) == pfunc;
        let run_ok = (rd(pw.pwm + 0x0C) & soc::PWM_CTRL_ON) == soc::PWM_CTRL_ON;
        if pin_ok && run_ok {
            t.end(V::Pass, "");
        } else {
            t.end(V::Fail, if pin_ok { "PWM not running" } else { "the pin is not on the PWM's function" });
        }
    }

    // ---------------------------------------------------------- 11 UI window
    summary(&t, t0);
    canvas
}

/// `disp` terminal command: live register snapshot of the display path.
pub fn status() {
    puts("display path status:\n");
    soc::pd_dump(&soc::PD_VOP);
    if !soc::pd_is_on(&soc::PD_VOP) {
        puts("  PD_VOP is off: VOP / DSI registers are not readable\n");
        return;
    }
    let vop = Vop { base: panel::VOP2_BASE, vp: panel::VOP2_VP as usize };
    if vop.version() != vop2::VERSION_RK3588 {
        puts("  VOP2 not responding with the RK3588 version\n");
    } else {
        vop.dump_sys();
        vop.dump_vp();
        vop.dump_win(&vop2::ESMART3);
    }
    match board::panel() {
        Some(pw) => {
            dsi::dump(link(), true);
            let (en_base, en_pin) = pw.enable;
            let (rst_base, rst_pin) = pw.reset;
            note("enable pin level", soc::gpio_level(en_base, en_pin));
            note("reset pin level", soc::gpio_level(rst_base, rst_pin));
            soc::pwm_dump(pw.pwm);
        }
        None => puts("  there is no panel here: the DSI link, the panel's lines and the backlight are not set up, and not read\n"),
    }
}
