//! Touch, sound, HDMI. Runs after the panel's bring-up, so the panel UI is
//! already on screen; every stage prints PASS / WARN / FAIL with readback and
//! nothing here can stop the boot. Order: the touch controller's bus -> touch
//! -> audio power/clocks -> codec or amplifiers -> silent clock check -> HDMI
//! detect/EDID -> HDMI link -> HDMI UI. Which bus, which lines and what takes
//! the sound is the board's fact (board::touch, board::sound): on the Orange
//! Pi I2C7 carries the touch controller and the ES8388 codec.

use crate::audio;
use crate::board;
use crate::calc;
use crate::draw::Canvas;
use crate::exc;
use crate::hdmi;
use crate::hdptx;
use crate::i2c::{self, I2c};
use crate::mmio::{note, note_dec, show};
use crate::rk3588 as soc;
use crate::time;
use crate::touch;
use crate::vop2::{self, Vop};
use crate::{put_dec, put_u64, puts};

pub struct Opts {
    pub touch: bool,
    pub audio: bool,
    pub hdmi: bool,
    /// `hom3os.hdmi=0` / `=1`: drive that port without waiting for hot-plug
    pub hdmi_port: Option<u8>,
    /// the touch controller's GPIO bank interrupt (from the device tree)
    pub touch_irq: Option<u32>,
}

pub struct Stages {
    pub bus: Option<I2c>,
    pub touch: Option<touch::Touch>,
    pub audio: bool,
    pub hdmi: Option<Canvas>,
    /// HDMI port brought up for the monitor now plugged in (0xFF: none)
    pub hdmi_port: u8,
    pub codec_seen: bool,
    tally: Tally,
    t0: u64,
}

#[derive(Clone, Copy)]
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
        puts("\n[io ");
        put_dec(self.n);
        puts("/");
        put_dec(self.total);
        puts("] ");
        puts(name);
        puts("\n");
    }
    fn end(&mut self, v: V, why: &str) {
        // a bus fault during the stage overrides the verdict
        let fault = exc::take();
        let v = if fault.is_some() { V::Fail } else { v };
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
        if let Some(f) = fault {
            puts("     ");
            exc::report(&f);
        }
    }
}

fn skip(t: &mut Tally, name: &str, why: &str) {
    t.begin(name);
    t.end(V::Warn, why);
}

/// Stages run in two halves so the lock/home screen can hit the glass between
/// them: begin() -> stage_input() (bus, touch) -> [UI on glass] -> stage_rest()
/// (audio, HDMI) -> finish(). Bus faults become FAIL lines throughout.
pub fn begin() -> Stages {
    puts("\n== touch, sound, HDMI\n");
    exc::arm(); // bus faults become FAIL lines, not halts
    Stages {
        bus: None,
        touch: None,
        audio: false,
        hdmi: None,
        hdmi_port: 0xFF,
        codec_seen: false,
        tally: Tally { n: 0, total: 8, pass: 0, warn: 0, fail: 0 },
        t0: time::cntpct(),
    }
}

/// Stages 1-2: the touch controller's bus (the codec's too where the board has
/// one) and the touch controller.
pub fn stage_input(o: &Opts, m: &mut Stages) {
    let t = &mut m.tally;

    // The bus carries the board's touch controller and its codec. A board
    // with neither (board.rs) has nothing of HOM3OS's on it: the bus is not
    // set up, and whatever else the board has there is left alone.
    let touch_w = board::touch();
    let codec = match board::sound().map(|s| s.out) {
        Some(board::Out::Codec(c)) => Some(c),
        _ => None,
    };
    let wire = match (touch_w.map(|w| w.bus), codec.map(|c| c.bus)) {
        (Some(b), _) | (None, Some(b)) => b,
        (None, None) => {
            skip(t, "touch bus", if board::takes_panel() { "no panel with a touch controller is plugged in" } else { "this board has no touch controller and no codec of HOM3OS's" });
            skip(t, "touch", "none here: a USB mouse and keyboard are the input");
            return;
        }
    };

    t.begin(if codec.is_some() { "I2C7 bus: clocks, resets, pins, 100 kHz timing, codec probe" } else { "I2C2 bus: clocks, resets, pins, 100 kHz timing" });
    let bus = i2c::up(&wire);
    note_dec("i2c clock Hz", crate::rtc::i2c_clk(wire.n));
    note("CLKDIV", bus.clkdiv());
    let codec_seen = codec.is_some() && bus.present(audio::CODEC, &[0x00]);
    if codec.is_none() {
        t.end(V::Pass, "the touch controller is alone on it");
    } else if codec_seen {
        t.end(V::Pass, "ES8388 answers at 0x11");
    } else {
        t.end(V::Warn, "no ACK from 0x11 (codec); touch still tried");
    }

    let wired = match touch_w {
        Some(w) => w,
        None => {
            skip(t, "touch", "none wired on this board: a USB mouse and keyboard are its input");
            m.codec_seen = codec_seen;
            m.bus = Some(bus);
            return;
        }
    };
    if o.touch {
        t.begin("touch: GT9271 reset + address select, ID, config");
        soc::iomux(wired.bank, wired.rst.1, 0);
        soc::iomux(wired.bank, wired.int.1, 0);
        touch::reset(wired.rst, wired.int);
        match touch::probe(&bus) {
            Ok(tc) => {
                puts("    product id: ");
                for &c in tc.id.iter() {
                    crate::putb(if (0x20..0x7F).contains(&c) { c } else { b'?' });
                }
                puts("  fw ");
                put_dec(tc.version as u32);
                puts("  raw ");
                put_dec(tc.x_max as u32);
                puts("x");
                put_dec(tc.y_max as u32);
                puts("  touches ");
                put_dec(tc.max_touch as u32);
                puts("\n");
                let is9271 = tc.id == *b"9271";
                m.touch = Some(tc);
                match o.touch_irq {
                    Some(id) => {
                        touch::irq_setup(wired.int.0, wired.int.1, id);
                        puts("    touch interrupt: GPIO");
                        put_dec(wired.bank);
                        puts(" line on interrupt ");
                        put_dec(id);
                        puts(" (reads happen as soon as the controller signals; polling stays as the fallback)\n");
                    }
                    None => puts("    touch interrupt: not set up (none for its GPIO bank in the device tree, or hom3os.touchirq=off); polling every 20 ms\n"),
                }
                if is9271 {
                    t.end(V::Pass, "touch ready");
                } else {
                    t.end(V::Warn, "answers, but the ID is not 9271");
                }
            }
            Err(e) => t.end(V::Fail, e.as_str()),
        }
    } else {
        skip(t, "touch", "hom3os.touch=off");
    }
    m.codec_seen = codec_seen;
    m.bus = Some(bus);
}

/// Stages 3-8: audio and HDMI, run after the UI is on the glass.
pub fn stage_rest(o: &Opts, m: &mut Stages, dsi_ok: bool, fb2: usize, fb2_len: usize) {
    let (gpll, _) = soc::pll_hz(&soc::GPLL);
    let (cpll, _) = soc::pll_hz(&soc::CPLL);
    let codec_seen = m.codec_seen;
    let sound = board::sound();
    if sound.is_none() {
        skip(&mut m.tally, "audio", "no codec of HOM3OS's is wired on this board");
        skip(&mut m.tally, "codec", "none wired on this board");
        skip(&mut m.tally, "sound", "none wired on this board");
    } else if let (true, Some(sw)) = (o.audio, sound) {
        let codec = match sw.out {
            board::Out::Codec(c) => Some(c),
            board::Out::Amps { .. } => None,
        };
        let t = &mut m.tally;
        t.begin("audio: PD_AUDIO, I2S0 clocks (12.288 MHz), pins, amplifiers");
        let pd = soc::pd_power_on(&soc::PD_AUDIO);
        soc::pd_dump(&soc::PD_AUDIO);
        let mut audio_ok = false;
        match pd {
            Err(e) => t.end(V::Fail, e),
            Ok(_) => {
                soc::rst_deassert(soc::RST_M_I2S0_TX);
                soc::rst_deassert(soc::RST_M_I2S0_RX);
                match audio::clocks(gpll) {
                    Err(e) => t.end(V::Fail, e),
                    Ok(p) => {
                        note_dec("i2s0 tx src Hz", p.src_hz);
                        note_dec("frac num", p.num as u64);
                        note_dec("frac den", p.den as u64);
                        audio::pins_and_amps(&sw);
                        let (txcr, ckr, cd) = audio::i2s_setup();
                        note("I2S0 TXCR", txcr);
                        note("I2S0 CKR", ckr);
                        note("I2S0 CLKDIV", cd);
                        if let Some(c) = codec {
                            note("headphone detect level", soc::gpio_level(c.hp_det.0, c.hp_det.1));
                        }
                        audio_ok = true;
                        t.end(V::Pass, "");
                    }
                }
            }
        }

        t.begin(if codec.is_some() { "codec: ES8388 init (slave, I2S, 16-bit 48 kHz), outputs on" } else { "amplifiers: two MAX98357A take the I2S as it comes" });
        if codec.is_none() {
            // nothing to set up: they are switched on once their clock runs
            // and off before it stops (audio.rs)
            if audio_ok {
                t.end(V::Pass, "no codec; on while a sound plays");
            } else {
                t.end(V::Fail, "skipped: no audio power/clock");
            }
        } else if audio_ok && codec_seen {
            if let Some(bus) = m.bus.as_ref() {
                match audio::codec_init(bus) {
                    Ok(()) => t.end(V::Pass, ""),
                    Err(e) => {
                        audio_ok = false;
                        t.end(V::Fail, e.as_str());
                    }
                }
                if crate::mmio::verbose() {
                    audio::dump(bus); // bring-up diagnostics: hom3os.verbose=on
                }
            }
        } else {
            audio_ok = false;
            t.end(V::Fail, "skipped: no audio power/clock or no codec");
        }

        t.begin("sound: output clock check (silent)");
        if audio_ok {
            let started = audio::start();
            // 100 ms of silence through the whole path: its duration proves the
            // bit clock rate without making a sound
            let r = audio::tone_fmt(1000, 100, 0, true);
            audio::stop();
            match r {
                Ok(us) => {
                    note_dec("100 ms of samples took us", us);
                    m.audio = true;
                    if started && us >= 85_000 && us <= 160_000 {
                        t.end(V::Pass, "output clock runs at the right rate");
                    } else {
                        t.end(V::Warn, "output clock rate is off");
                    }
                }
                Err(e) => t.end(V::Fail, e),
            }
        } else {
            t.end(V::Fail, "skipped");
        }
    } else {
        skip(&mut m.tally, "audio", "hom3os.audio=off");
        skip(&mut m.tally, "codec", "hom3os.audio=off");
        skip(&mut m.tally, "sound", "hom3os.audio=off");
    }

    if o.hdmi && dsi_ok && !hdmi::ports().is_empty() {
        hdmi_stages(m, gpll, cpll, fb2, fb2_len, o.hdmi_port);
    } else {
        let why = if !o.hdmi {
            "hom3os.hdmi=off"
        } else if hdmi::ports().is_empty() {
            "this board brings no HDMI output of HOM3OS's to a connector"
        } else {
            "needs the display controller (the display stages)"
        };
        skip(&mut m.tally, "HDMI detect", why);
        skip(&mut m.tally, "HDMI link", why);
        skip(&mut m.tally, "HDMI UI", why);
    }
}

pub fn finish(m: &Stages) {
    exc::disarm();
    puts("\n== touch, sound, HDMI: ");
    put_dec(m.tally.pass);
    puts(" PASS, ");
    put_dec(m.tally.warn);
    puts(" WARN, ");
    put_dec(m.tally.fail);
    puts(" FAIL of 8 stages, ");
    put_u64(time::us_since(m.t0) / 1000);
    puts(" ms\n");
}

fn hdmi_stages(m: &mut Stages, gpll: u64, cpll: u64, _fb2: usize, fb2_len: usize, force: Option<u8>) {
    let t = &mut m.tally;
    t.begin("HDMI: power, clocks, both outputs, hot-plug, EDID");
    let pd = soc::pd_power_on(&soc::PD_VO1);
    if let Err(e) = pd {
        t.end(V::Fail, e);
        skip(t, "HDMI link", "no VO1 power");
        skip(t, "HDMI UI", "no VO1 power");
        return;
    }
    hdmi::clocks();
    let rf = hdmi::ref_hz(gpll, cpll);
    note_dec("hdmitx ref Hz", rf);
    // the hot-plug lines read as plain GPIO inputs: is a sink pulling either one up?
    let mut pin_level = [0u32; 2];
    for (i, p) in hdmi::ports().iter().enumerate() {
        pin_level[i] = hdmi::hpd_pin_level(p);
    }
    puts("    hot-plug pins as GPIO: hdmi0 (GPIO1_A5) = ");
    put_dec(pin_level[0]);
    if hdmi::ports().len() > 1 {
        puts("  hdmi1 (GPIO1_A6) = ");
        put_dec(pin_level[1]);
    }
    puts("  (1 = a sink is pulling the line up)\n");
    for p in hdmi::ports().iter() {
        hdmi::resets_pins(p);
        hdptx::probe_resets(p.phy);
        hdmi::io_init(p);
        hdmi::init_hw(p, rf);
    }
    let mut chosen: Option<&'static hdmi::Port> = None;
    if let Some(f) = force {
        // the output asked for, or this board's last when it has no such output
        chosen = Some(&hdmi::ports()[(f as usize).min(hdmi::ports().len() - 1)]);
        puts("    forced: link brought up without hot-plug\n");
    } else {
        for p in hdmi::ports().iter() {
            if hdmi::hpd_wait(p, 300) {
                chosen = Some(p);
                break;
            }
        }
    }
    note("SYS_GRF SOC_STATUS1 (hpd0 b16, hpd1 b24)", hdmi::hpd_raw());
    let p = match chosen {
        Some(p) => p,
        None => {
            hdmi::dump(&hdmi::ports()[0]);
            t.end(V::Pass, "no monitor connected (HDMI comes up when one is plugged in)");
            skip(t, "HDMI link", "no monitor");
            skip(t, "HDMI UI", "no monitor");
            return;
        }
    };
    m.hdmi_port = p.id;
    puts("    using hdmi");
    put_dec(p.id as u32);
    puts(" -> VP");
    put_dec(p.vp as u32);
    puts("\n");
    let mut edid = [0u8; 128];
    // a sink's DDC can answer late after hot-plug: up to 4 reads, 100 ms apart
    let mut e = hdmi::read_edid(p, &mut edid);
    let mut tries = 1;
    while e.is_err() && tries < 4 {
        crate::time::delay_ms(100);
        e = hdmi::read_edid(p, &mut edid);
        tries += 1;
    }
    let (tm, why) = hdmi::pick(if e.is_ok() { Some(&edid) } else { None }, gpll, cpll, fb2_len);
    if e.is_ok() {
        let m = ((edid[8] as u32) << 8) | edid[9] as u32;
        puts("    monitor: ");
        for &c in [((m >> 10) & 0x1F) as u8, ((m >> 5) & 0x1F) as u8, (m & 0x1F) as u8].iter() {
            crate::putb(b'@' + c);
        }
        puts("\n");
        if let Some(pt) = hdmi::edid_preferred(&edid) {
            if pt.mode.hdisplay != tm.mode.hdisplay || pt.mode.vdisplay != tm.mode.vdisplay || pt.mode.clock_khz != tm.mode.clock_khz {
                puts("    monitor prefers: ");
                put_dec(pt.mode.hdisplay);
                puts("x");
                put_dec(pt.mode.vdisplay);
                puts(" @ ");
                put_dec(pt.mode.clock_khz);
                puts(" kHz\n");
            }
        }
    }
    puts("    mode: ");
    put_dec(tm.mode.hdisplay);
    puts("x");
    put_dec(tm.mode.vdisplay);
    puts(" @ ");
    put_dec(tm.mode.clock_khz);
    puts(" kHz (");
    puts(why);
    puts(")\n");
    // An HDMI monitor is spoken to as one on every start (hdmi.rs): what ran
    // before may have left it muted, and the chip's reset record does not
    // tell every restart from a power-on. A monitor whose EDID does not name
    // it an HDMI one gets DVI signalling; so do hom3os.hdmi=dvi and the start menu's recovery entries.
    let mut sink: Option<hdmi::Sink> = None;
    if e.is_ok() && hdmi::dvi_kept() {
        puts("    link: DVI signalling (hom3os.hdmi=dvi, or a recovery entry of the start menu, keeps DVI on every start)\n");
    }
    if e.is_ok() && !hdmi::dvi_kept() {
        let mut ext = [0u8; 128];
        if hdmi::read_edid_ext(p, &edid, &mut ext) {
            let s = hdmi::cea_sink(&ext);
            if s.hdmi {
                sink = Some(s);
            }
        }
        if sink.is_some() {
            puts("    link: HDMI signalling (the monitor's EDID names it an HDMI one): the picture's format is said (AVI: RGB) and a mute left by whatever ran before is lifted (general control packet)\n");
        } else {
            puts("    link: DVI signalling (the monitor's EDID does not name it an HDMI one: nothing can be said to it)\n");
        }
    }
    match e {
        Ok(()) => t.end(V::Pass, "monitor detected, EDID read"),
        Err(msg) => t.end(V::Warn, msg),
    }

    t.begin(if sink.is_some() { "HDMI: VP timing, HDPTX PHY (TMDS), controller (HDMI)" } else { "HDMI: VP timing, HDPTX PHY (TMDS), controller (DVI)" });
    let md = tm.mode;
    let phy = match hdptx::lookup(md.clock_khz * 10) {
        Some(pl) => pl,
        None => {
            t.end(V::Fail, "no HDMI PHY rate for this mode");
            skip(t, "HDMI UI", "link not up");
            return;
        }
    };
    let vop_h = Vop { base: crate::panel::VOP2_BASE, vp: p.vp as usize };
    // Mainline order (vop2_crtc_atomic_enable with the HDMI PHY PLL as the
    // dclk source, then encoder and bridge enable): the PHY's PLL first, from
    // a powered-down PHY; the video port's pixel clock on that PLL before the
    // port starts; then the port, the encoder, the TMDS lanes, the controller.
    hdptx::power_off(p.phy);
    if !hdptx::pll_on(p.phy, phy) {
        hdptx::dump(p.phy);
        t.end(V::Fail, "HDMI PHY PLL did not lock");
        skip(t, "HDMI UI", "link not up");
        return;
    }
    hdmi::set_dclk_out(p.vp, Some(p.id));
    let (cc, die, dic, dip) = vop_h.intf_mux_hdmi(p.id, tm.nhsync, tm.nvsync);
    note("VP CLK_CTRL", cc);
    note("DSP_IF_EN", die);
    note("DSP_IF_CTRL", dic);
    note("DSP_IF_POL", dip);
    let vpr = calc::vp_regs(&md, vop2::VP0_BG_DLY);
    // RGB 8 bpc over AAAA: no pre-dither (vop2_dither_setup)
    vop_h.vp_enable_out(&vpr, vop2::bg10(0), vop2::OUT_MODE_AAAA);
    let frames = vop_h.frames_running(100_000);
    hdmi::enc_init(p);
    let lane_ok = hdptx::lanes_on(p.phy, phy);
    hdptx::dump(p.phy);
    hdmi::dump(p);
    let video_was_off = hdmi::video_swdisabled(p);
    if lane_ok {
        // link registers answer only with the PHY up
        match sink {
            Some(sk) => hdmi::bridge_enable_hdmi(p, &hdmi::avi_rgb(&md, sk.range_selectable)),
            None => hdmi::bridge_enable(p),
        }
        hdmi::dump_link(p);
    }
    if video_was_off {
        puts("    the controller's video datapath was switched off; switched it on\n");
    }
    vop_h.dump_vp();
    // The video port's real frame rate, in mHz like the expectation:
    // kHz * 1000 = Hz; * 1000 = mHz; / pixels per frame
    let expect = (md.clock_khz as u64 * 1_000_000 / (md.htotal as u64 * md.vtotal as u64).max(1)) as u32;
    let rate_ok = |r: u32| r > 0 && (r as i64 - expect as i64).abs() * 50 <= expect as i64;
    let mut rate = vop_h.frame_rate_mhz(200);
    let mut clock_src = "HDMI PHY PLL";
    if !rate_ok(rate) {
        if let Some(c) = hdmi::exact_clock(md.clock_khz, gpll, cpll) {
            put_rate("    HDMI PHY PLL as the pixel clock: ", rate, expect);
            puts("; trying the system PLLs\n");
            hdmi::set_dclk(p.vp, c.0, c.1);
            crate::time::delay_ms(20);
            rate = vop_h.frame_rate_mhz(200);
            clock_src = "system PLLs";
        }
    }
    put_rate("    pixel clock: ", rate, expect);
    puts(" from the ");
    puts(clock_src);
    puts("\n");
    let (cmu, cmu_ok) = hdmi::display_clk(p);
    puts("    HDMI controller clocks: pixel input ");
    puts(if hdmi::clock_on(cmu, 0) { "on" } else { "off" });
    puts(", video ");
    puts(if hdmi::clock_on(cmu, 1) { "on" } else { "off" });
    puts(", link ");
    puts(if hdmi::clock_on(cmu, 2) { "on" } else { "off" });
    let (f_ipi, f_vid, f_link) = hdmi::clock_freqs(p);
    puts(" (measured ");
    put_dec(f_ipi);
    puts(", ");
    put_dec(f_vid);
    puts(", ");
    put_dec(f_link);
    puts("; CMU ");
    put_dec(cmu & 0x3FF);
    puts(")\n");
    if vop_h.underflow_seen() {
        puts("    the video port reported a buffer underflow (memory bandwidth)\n");
    }
    if frames && lane_ok && rate_ok(rate) && cmu_ok {
        t.end(V::Pass, "video port at the mode's rate, PHY locked, TMDS lanes up, controller clocks running");
    } else if !frames {
        t.end(V::Fail, "video port not running");
    } else if !lane_ok {
        t.end(V::Fail, "TMDS lanes not ready");
    } else if !rate_ok(rate) {
        t.end(V::Fail, "the video port's frame rate is wrong");
    } else {
        t.end(V::Fail, "an HDMI controller clock is not running");
    }

    t.begin("HDMI: the panel mirrored on the monitor (Esmart0)");
    let (pfb, pw, ph, pstride) = crate::screen::panel_info();
    if pfb == 0 || pw == 0 || ph == 0 {
        t.end(V::Fail, "no panel to mirror");
        return;
    }
    // the panel's portrait image scaled to fit the monitor, centred
    let (mw, mh) = (md.hdisplay as u64, md.vdisplay as u64);
    let (sw, sh) = (pw as u64, ph as u64);
    let (dw, dh) = if sw * mh <= mw * sh { (sw * mh / sh, mh) } else { (mw, sh * mw / sw) };
    let dw = (dw as u32) & !1; // even width when scaling down (vop2_setup_scale)
    let dh = dh as u32;
    let dx = (md.hdisplay - dw) / 2;
    let dy = (md.vdisplay - dh) / 2;
    let vop3 = Vop { base: crate::panel::VOP2_BASE, vp: crate::panel::VOP2_VP as usize };
    let (ls, ps) = vop_h.setup_overlay_dual(&vop2::ESMART0, p.vp as u32, &vop2::ESMART3, vop_h.port_sel());
    note("OVL_LAYER_SEL", ls);
    note("OVL_PORT_SEL", ps);
    vop_h.window_scaled(&vop2::ESMART0, crate::screen::front_addr() as u32, pw as u32, ph as u32, (pstride * 4) as u32, dx, dy, dw, dh);
    vop_h.set_bg(vop2::bg10(0));
    crate::screen::set_mirror(Some(p.vp as usize));
    // the monitor as a program's second surface (/dev/hom3/hdmi), in its
    // own region; a program holding it across a re-plug gets it back here
    crate::hdmiout::configure(p.vp as usize, &md, pw as u32, ph as u32, (pstride * 4) as u32, dx, dy, dw, dh);
    vop_h.cfg_done();
    vop3.cfg_done();
    let applied = vop_h.wait_cfg_done(100_000);
    time::delay_ms(40);
    let under = vop_h.underflow_seen();
    vop_h.dump_win(&vop2::ESMART0);
    show("VOP OVL_PORT_SEL", crate::panel::VOP2_BASE + 0x608);
    puts("    mirror: the panel at ");
    put_dec(dw);
    puts("x");
    put_dec(dh);
    puts(" from (");
    put_dec(dx);
    puts(", ");
    put_dec(dy);
    puts(")\n");
    if applied && !under {
        t.end(V::Pass, "the panel is mirrored on the monitor");
    } else if applied {
        t.end(V::Warn, "POST_BUF_EMPTY on the HDMI VP (bandwidth?)");
    } else {
        t.end(V::Fail, "HDMI VP window config not latched");
    }
}

/// Monitor unplugged (vop2 plane and crtc disable, bridge disable -> PHY
/// power off): the window off, the video port in standby, the PHY down, so
/// the next monitor gets a clean bring-up.
pub fn hdmi_off(m: &mut Stages) {
    crate::hdmiout::monitor_gone();
    m.hdmi = None;
    crate::screen::set_mirror(None);
    let port = m.hdmi_port as usize;
    m.hdmi_port = 0xFF;
    if port < hdmi::ports().len() {
        let p = &hdmi::ports()[port];
        let vop_h = Vop { base: crate::panel::VOP2_BASE, vp: p.vp as usize };
        vop_h.window_disable(&vop2::ESMART0);
        vop_h.vp_standby();
        vop_h.cfg_done();
        hdptx::power_off(p.phy);
        // the controller back to its reset defaults (video, link and HPD
        // logic idle), released again: what a fresh boot's HDMI driver finds
        soc::rst_assert(p.rst_ref);
        soc::rst_assert(p.rst_hdp);
        crate::time::delay_us(20);
        soc::rst_deassert(p.rst_ref);
        soc::rst_deassert(p.rst_hdp);
    }
}

/// `hdmi` at the prompt: run the three HDMI stages again (after `gpio`,
/// a cable move, or a `wr`), without reflashing. `force` skips hot-plug.
pub fn hdmi_again(out: &mut Stages, fb2: usize, fb2_len: usize, force: Option<u8>) {
    out.tally = Tally { n: 0, total: 3, pass: 0, warn: 0, fail: 0 };
    let (gpll, _) = soc::pll_hz(&soc::GPLL);
    let (cpll, _) = soc::pll_hz(&soc::CPLL);
    exc::arm();
    hdmi_stages(out, gpll, cpll, fb2, fb2_len, force);
    exc::disarm();
    puts("== hdmi: ");
    put_dec(out.tally.pass);
    puts(" PASS, ");
    put_dec(out.tally.warn);
    puts(" WARN, ");
    put_dec(out.tally.fail);
    puts(" FAIL\n");
}

/// Hot-plug matrix: this board's connectors' hot-plug lines as plain inputs,
/// with the TMDS enable line LOW and then HIGH, so one command shows every reading.
pub fn hpd_matrix() {
    for p in hdmi::ports().iter() {
        puts("  hdmi");
        put_dec(p.id as u32);
        for &(lvl, label) in [(false, " enable LOW: hpd pin "), (true, "  enable HIGH: hpd pin ")].iter() {
            soc::gpio_set(p.enable.0, p.enable.1, lvl);
            soc::gpio_output(p.enable.0, p.enable.1);
            time::delay_ms(50);
            puts(label);
            put_dec(hdmi::hpd_pin_level(p));
        }
        puts("\n");
    }
    // leave both enables HIGH (TMDS)
}

/// "NN.NN Hz (expect NN.NN Hz)" for two rates in mHz.
fn put_rate(label: &str, mhz: u32, expect: u32) {
    puts(label);
    put_dec(mhz / 1000);
    puts(".");
    let f = (mhz % 1000) / 10;
    if f < 10 {
        puts("0");
    }
    put_dec(f);
    puts(" Hz (expect ");
    put_dec(expect / 1000);
    puts(".");
    let g = (expect % 1000) / 10;
    if g < 10 {
        puts("0");
    }
    put_dec(g);
    puts(" Hz)");
}
