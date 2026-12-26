//! The HOM3OS native front end.
//! Built twice from the same source: as a C-ABI library the app's process loads
//! on the device (hom3nfe_start), and as a PC program for checks (main.rs).
//! No third-party crates: Rust's standard library only.

pub mod app;
pub mod emoji;
pub mod font;
pub mod gfx;
pub mod http;
pub mod images;
pub mod inflate;
pub mod jpegdec;
pub mod json;
pub mod pngdec;
pub mod screen;
pub mod text;
pub mod theme;
pub mod ttf;
pub mod view;

#[cfg(target_os = "linux")]
pub mod hom3os;
pub mod css;
pub mod html;
pub mod layout;
pub mod xform;
pub mod svg;
pub mod games;
// sound: Web Audio's nodes and timelines, sound files, the mixer and the device
pub mod audio;
pub mod audiofile;
pub mod audionode;
pub mod sound;
// game packs: the sandboxed interpreter, the pack file, a game running, the GAMES screen
pub mod wasm;
pub mod gamepack;
pub mod gamerun;
pub mod gamemenu;
pub mod gamecheck;
pub mod gl;
pub mod glsl;
pub mod glslc;
pub mod glslx;
pub mod sky;
// the web window: its own network client, TLS and certificate checks (standard library only)
pub mod aes;
pub mod bn;
pub mod browse;
pub mod cert;
pub mod chacha;
pub mod cryptocheck;
pub mod der;
pub mod ecc;
pub mod rsa;
pub mod sha2;
pub mod tls;
pub mod url;
pub mod web;
pub mod webguard;
pub mod x25519;
#[cfg(quickjs)]
pub mod js;
#[cfg(quickjs)]
pub mod pagejs;
#[cfg(quickjs)]
pub mod soundcheck;

use std::time::{Duration, Instant};

/// The panel's physical size from the board's caps file: "panel": {"mm": [w, h]} (optional).
fn caps_panel_mm(path: &str) -> Option<(f64, f64)> {
    let text = std::fs::read_to_string(path).ok()?;
    if text.len() > 64 * 1024 {
        return None;
    }
    let v = json::parse(text.as_bytes()).ok()?;
    let mm = v.get("panel")?.get("mm")?;
    match mm {
        json::Value::Arr(items) if items.len() == 2 => {
            let w = match &items[0] { json::Value::Int(i) => *i as f64, json::Value::Num(f) => *f, _ => return None };
            let h = match &items[1] { json::Value::Int(i) => *i as f64, json::Value::Num(f) => *f, _ => return None };
            Some((w, h))
        }
        _ => None,
    }
}

/// Backlight timing (ms without a touch).
pub const SCREEN_DIM_MS: u64 = 1_800_000; // the sky shows first (sky::SAVER_MS); dimmed after half an hour
pub const SCREEN_OFF_MS: u64 = 7_200_000; // off after two hours without a touch

/// The device loop: wait for the app server, take the panel, draw on change,
/// follow the finger, refresh on the page's own schedule.
/// `games`: the GAMES screen alone, in the app's place (no server is waited for or asked
/// anything); Ok when it is closed.
#[cfg(target_os = "linux")]
pub fn run_device(port: u16, games: bool) -> Result<(), String> {
    let t0 = Instant::now();
    let ms = |t: &Instant| t.elapsed().as_millis() as u64;
    while !games && !http::server_up(port) {
        if t0.elapsed() > Duration::from_secs(600) {
            return Err("the app server never answered".to_string());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let fonts = std::env::var("HOM3_FONTS").unwrap_or_else(|_| "/usr/share/fonts/hom3".to_string());
    match text::init(&fonts) {
        Ok(d) => eprintln!("engine: {}", d),
        Err(e) => eprintln!("engine: {}; using the built-in bitmap font", e),
    }
    let mut panel = hom3os::Panel::open()?;
    match caps_panel_mm("/etc/hom3/caps.json") {
        Some((wmm, hmm)) => {
            gfx::set_panel_mm(wmm, hmm);
            eprintln!("engine: panel {:.1} x {:.1} mm, {}", wmm, hmm, gfx::panel_header());
        }
        None => eprintln!("engine: no panel size in /etc/hom3/caps.json; reference density assumed ({})", gfx::panel_header()),
    }
    eprintln!("engine: panel {}x{}, refresh {} mHz, vsync source {}", panel.w, panel.h, panel.refresh_mhz, panel.vsync_kind);
    eprintln!("engine: build {}", option_env!("HOM3_BUILD_STAMP").unwrap_or("(not stamped)"));
    let mut client = app::Client::new(port);
    for p in ["/etc/hom3os/wallpaper.jpg", "/etc/hom3os/wallpaper.png"] {
        if let Ok(b) = std::fs::read(p) {
            if let Some((iw, ih, rgba)) = images::decode_any(&b) {
                client.st.wall = gfx::wall_from(&rgba, iw, ih, gfx::scr_w(), gfx::scr_h()).map(std::sync::Arc::new);
                client.wall_bytes = Some(b);
                eprintln!("engine: wallpaper {} ({}x{})", p, iw, ih);
                break;
            }
        }
    }
    // the monitor: the same page laid out for it; the kernel's mirror stops here
    let mut hdmi = match hom3os::Hdmi::open() {
        Ok(h) => {
            if h.w > 0 {
                eprintln!(
                    "engine: hdmi {}x{}: the page laid out for the monitor at its scale ({}) (HOM3OS also says: {})",
                    h.w,
                    h.h,
                    screen::monitor_scale(h.h),
                    h.words[2..].iter().map(|w| w.to_string()).collect::<Vec<_>>().join(" ")
                );
            } else {
                eprintln!("engine: hdmi: no monitor yet (drawn when one is plugged in)");
            }
            Some(h)
        }
        Err(e) => {
            eprintln!("engine: hdmi not available ({}); the kernel mirrors the panel", e);
            None
        }
    };
    let mut hdmi_wall = hdmi.as_ref().and_then(|h| if h.w > 0 { client.wall_for(h.w, h.h) } else { None });
    let mut hdmi_shown = String::new();
    let mut hdmi_content = 0i32;
    // which screen is the engine's (screen.rs): the panel; the monitor when the board has no
    // panel, or when the person chose it (Ctrl+M switches; the choice is kept on the card)
    let caps = std::fs::read_to_string("/etc/hom3/caps.json").ok().and_then(|t| json::parse(t.as_bytes()).ok());
    let wired = screen::panel_wired(caps.as_ref());
    // which board this is, as HOM3OS names it (one engine for every board: what differs is read
    // here, from the board)
    let named = caps.as_ref().and_then(|c| ["board", "model"].iter().find_map(|k| c.s(k).map(|v| v.to_string())));
    let keys = match caps.as_ref() {
        Some(json::Value::Obj(kv)) => kv.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", "),
        _ => "no caps file".to_string(),
    };
    match named {
        Some(b) => eprintln!("engine: board: {} (/etc/hom3/caps.json: {})", b, keys),
        None => eprintln!("engine: board: not named in /etc/hom3/caps.json ({})", keys),
    }
    // the web window's way out (docs/OS-ABI.md, The network): the network box's proxy when
    // caps.json names one ("net": {"proxy": "host:port"}), "internet": false when the device says it is off
    {
        let net = caps.as_ref().and_then(|c| c.get("net").cloned());
        let proxy = net.as_ref().and_then(|n| n.s("proxy").map(|p| p.to_string())).filter(|p| !p.is_empty());
        let off = caps.as_ref().map(|c| matches!(c.get("internet"), Some(json::Value::Bool(false)))).unwrap_or(false);
        let way = if off {
            "internet off (caps.json)".to_string()
        } else {
            match &proxy {
                Some(p) => format!("through the network box at {}", p),
                None => "the device's own sockets".to_string(),
            }
        };
        web_setup_from_caps(proxy, off);
        eprintln!("engine: web window: {}; roots: {}", way, cert::roots_source());
    }
    let mut choice = screen::parse_choice(&std::fs::read_to_string(screen::CHOICE_FILE).unwrap_or_default());
    let mut choice_checked = 0u64;
    let panel_ppi10 = gfx::ppi10();
    let mut on_monitor = false;
    // a board without a panel whose monitor was unplugged: nothing is drawn until one is back
    let mut mon_gone = false;
    let mut screen_check = true;
    // the monitor's frame as presented (the page and the mouse's dot), the dot's place and what
    // it covers; the dot shows once the mouse has moved
    let mut shown: Vec<u32> = Vec::new();
    let mut dot_at: Option<(i32, i32)> = None;
    let mut dot_under: Vec<u32> = Vec::new();
    let mut mouse_seen = false;
    // after two hours without a touch the monitor is left black (it has no backlight of ours)
    let mut mon_dark = false;
    eprintln!(
        "engine: screen: {}; monitor {}; chosen: {} ({})",
        if wired { format!("panel {}x{}", panel.w, panel.h) } else { "no panel on this board (/etc/hom3/caps.json)".to_string() },
        match hdmi.as_ref() {
            Some(h) if h.w > 0 => format!("{}x{}", h.w, h.h),
            Some(_) => "none plugged in".to_string(),
            None => "not available".to_string(),
        },
        screen::choice_word(choice),
        screen::CHOICE_FILE
    );
    let rga = hom3os::rga_start();
    eprintln!("engine: {}", rga);
    eprintln!("engine: {}", hom3os::sound_start());
    if rga.contains("proved") {
        client.row_copy = Some(hom3os::rga_copy_rows);
    }
    if games {
        client.st.hw_kb = hom3os::usb_keyboard();
        client.open_games(None, ms(&t0));
        if let Some(g) = client.games.as_mut() {
            g.alone = true;
            g.theme_from_app();
        }
    } else {
        client.navigate("/", false, ms(&t0));
    }
    let mut dirty = true;
    let mut can_sleep = true;
    let mut last_input = ms(&t0);
    let mut swallow = false; // the touch that wakes the screen does nothing else
    let mut faults = 0u32;
    let mut last_present = 0u64;
    let mut presents = 0u32;
    let mut rate_mark = 0u64;
    let mut backlight_refused = false;
    let mut usb_path = String::from("\u{0}");
    let mut usb_seen_key = false;
    let mut usb_checked = 0u64;
    let mut saver: Option<sky::Saver> = None; // the screensaver while it shows
    loop {
        let step = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), String> {
            let mut presented = false;
            // the screen: the monitor or the panel, at its size (a monitor plugged in or out, its
            // mode changed, the choice changed)
            if screen_check {
                screen_check = false;
                let mon = hdmi.as_ref().and_then(|h| if h.w > 0 { Some((h.w, h.h)) } else { None });
                let shows = screen::shows(choice, wired, mon.is_some(), on_monitor);
                let want = shows == screen::Shows::Monitor;
                let resized = want && mon.map(|m| m != (gfx::scr_w(), gfx::scr_h())).unwrap_or(false);
                let back = mon_gone && want && !resized;
                if shows == screen::Shows::Nothing {
                    if !mon_gone {
                        mon_gone = true;
                        eprintln!("engine: screen: the monitor is gone and this board has no panel: nothing is drawn until a monitor is back (the page stays laid out for {}x{})", gfx::scr_w(), gfx::scr_h());
                    }
                } else if back {
                    // the same monitor size again: the page as it was, drawn afresh
                    mon_gone = false;
                    shown.clear();
                    dot_at = None;
                    mon_dark = false;
                    dirty = true;
                    eprintln!("engine: screen: the monitor is back ({}x{}): the page as it was", gfx::scr_w(), gfx::scr_h());
                } else if want != on_monitor || resized {
                    mon_gone = false;
                    on_monitor = want;
                    sound::route(on_monitor);
                    use_screen(if want { mon } else { None }, &panel, panel_ppi10, &mut client);
                    shown.clear();
                    dot_at = None;
                    mon_dark = false;
                    hdmi_shown.clear();
                    panel.force_full();
                    dirty = true;
                    if on_monitor && wired {
                        // the panel says where the screen went
                        let note = screen::panel_notice(panel.w, panel.h, panel_ppi10);
                        let _ = panel.present(&note.px);
                    }
                    eprintln!(
                        "engine: screen: the {} is the screen ({}x{}){}",
                        if on_monitor { "monitor" } else { "panel" },
                        gfx::scr_w(),
                        gfx::scr_h(),
                        if on_monitor { ", laid out for it; the mouse's dot drawn by the engine" } else if mon.is_some() { "; the monitor shows the page laid out for it" } else { "" }
                    );
                }
            }
            // a game with a panel and a monitor: the monitor has the picture, the panel is the pad
            // (one of them presents each time round: each waits for its own screen)
            let tv = hdmi.as_ref().filter(|h| !on_monitor && h.w > 0).map(|h| (h.w, h.h));
            let mut on_tv = false;
            if let Some(g) = client.games.as_mut() {
                let want = if g.playing() { tv } else { None };
                if g.tv != want {
                    g.tv = want;
                    g.resized();
                    dirty = true;
                    client.hdmi_stale = true;
                    sound::route(on_monitor || want.is_some());
                    eprintln!("engine: games: {}", if want.is_some() { "the picture is on the monitor; the panel is the pad" } else { "the picture is on this screen" });
                }
                if let (Some((w, h)), true) = (want, saver.is_none()) {
                    if let Some(px) = g.tv_frame(w, h) {
                        if let Some(hd) = hdmi.as_mut() {
                            if let Err(e) = hd.present(&px) {
                                monitor_trouble(hd, e);
                                screen_check = true;
                            }
                        }
                        on_tv = true;
                        presented = true;
                        last_present = ms(&t0);
                    }
                }
            }
            if on_tv && !client.games.as_ref().map(|g| g.panel_wants()).unwrap_or(true) {
                dirty = false;
            }
            if dirty && saver.is_none() && !(on_monitor && (mon_dark || mon_gone)) {
                let cv = client.render();
                if on_monitor {
                    // the monitor is the screen: its frame, with the mouse's dot over it
                    shown.clear();
                    shown.extend_from_slice(&cv.px);
                    dot_at = None;
                    if mouse_seen && !client.games.as_ref().map(|g| g.hides_dot()).unwrap_or(false) {
                        let d = screen::to_monitor(panel.mouse.0, panel.mouse.1, (panel.w, panel.h), (gfx::scr_w(), gfx::scr_h()));
                        dot_at = Some(screen::dot_put(&mut shown, gfx::scr_w(), gfx::scr_h(), d.0, d.1, &mut dot_under));
                    }
                    if let Some(hd) = hdmi.as_mut() {
                        if let Err(e) = hd.present(&shown) {
                            monitor_trouble(hd, e);
                            screen_check = true;
                        }
                    }
                } else {
                    panel.present(&cv.px)?; // returns once the flip is on screen
                }
                last_present = ms(&t0);
                // a frame-rate watch: constant redrawing with nothing happening shows on the console
                presents += 1;
                if last_present.saturating_sub(rate_mark) >= 5000 {
                    if presents > 150 {
                        eprintln!("engine: {} frames presented in 5 s ({})", presents, if client.games.is_some() { "a game is drawing" } else if client.busy() { "scrolling" } else if client.game.is_some() { "a game is drawing" } else { "nothing was touched: something keeps redrawing" });
                    }
                    presents = 0;
                    rate_mark = last_present;
                }
                client.keep_frame(cv);
                dirty = false;
                presented = true;
            }
            let now = ms(&t0);
            // backlight: dim after half an hour without a touch, off after two hours
            let idle = now.saturating_sub(last_input);
            // the screensaver: the sky, after a while without a touch or key (HOM3OS leaves idle
            // to the program on screen): the app's sky, about 15 frames a second while the screen is lit
            if saver.is_none() && idle >= sky::SAVER_MS && !client.busy() && !games {
                let port = client.port;
                saver = Some(sky::Saver::start(port, client.app_jar(), now));
            }
            let lit = if on_monitor { !mon_dark && !mon_gone } else { panel.backlight_level() != 0 };
            if let Some(sv) = saver.as_mut() {
                if sv.due(now) && lit {
                    let (pw, ph) = (gfx::scr_w(), gfx::scr_h());
                    let port = client.port;
                    let cv = sv.frame(port, client.app_jar(), now, pw, ph);
                    if on_monitor {
                        if let Some(hd) = hdmi.as_mut() {
                            if let Err(e) = hd.present(&cv.px) {
                                monitor_trouble(hd, e);
                                screen_check = true;
                            }
                        }
                    } else {
                        panel.present(&cv.px)?;
                        if let Some(hd) = hdmi.as_mut() {
                            if hd.w > 0 {
                                let f = {
                                    let _swap = gfx::SizeSwap::to_at(hd.w, hd.h, screen::monitor_ppi10(hd.h));
                                    sv.frame(client.port, client.app_jar(), now, hd.w as i32, hd.h as i32)
                                };
                                let _ = hd.present(&f.px);
                            }
                        }
                    }
                    sv.drawn = now.max(1);
                    last_present = ms(&t0);
                }
            }
            let want = if idle >= SCREEN_OFF_MS { 0 } else if idle >= SCREEN_DIM_MS { (panel.backlight_full / 4).max(8) } else { panel.backlight_full };
            // a board with no panel: its backlight is HOM3OS's to leave alone
            if !backlight_refused && wired {
                let _ = panel.backlight(want);
            }
            // the monitor as the screen: black after two hours without a touch, like the panel
            if on_monitor && !mon_dark && !mon_gone && idle >= SCREEN_OFF_MS {
                mon_dark = true;
                saver = None;
                if let Some(hd) = hdmi.as_mut() {
                    let black = vec![0u32; (hd.w.max(0) * hd.h.max(0)) as usize];
                    if let Err(e) = hd.present(&black) {
                        monitor_trouble(hd, e);
                        screen_check = true;
                    }
                }
            }
            let lit = if on_monitor { !mon_dark && !mon_gone } else { panel.backlight_level() != 0 };
            if client.busy() || !can_sleep {
                if !presented {
                    panel.wait_frame()?;
                }
            } else {
                // nothing moving: sleep until a touch or the next region is due; with the
                // screen off nothing refreshes, so only a touch wakes it
                let mut wait = if !lit { 1000 } else { client.next_due_ms(now).min(1000) as i32 };
                if saver.is_some() && lit {
                    wait = wait.min(sky::FRAME_MS as i32); // the sky moves: the next frame is due soon
                }
                if client.st.hw_kb {
                    wait = wait.min(30); // keys are read promptly even if a key alone does not wake the wait
                }
                if wait > 0 && panel.wait_touch(wait).is_err() {
                    can_sleep = false;
                }
            }
            let now = ms(&t0);
            panel.pointer_check(now);
            // a native game takes fingers, keys and the mouse as they are
            panel.set_raw(client.games.as_ref().map(|g| g.raw()).unwrap_or(false));
            let mut events = Vec::new();
            if panel.raw() {
                // (the mouse's place first: a click is known by it)
                events.extend(panel.pointer_events());
                events.extend(panel.touches());
            } else {
                events.extend(panel.touches());
                events.extend(panel.pointer_events());
            }
            // the mouse moved: on the monitor its dot follows, and it counts as being there
            let mouse_moved = std::mem::take(&mut panel.mouse_moved);
            if mouse_moved {
                mouse_seen = true;
                if on_monitor {
                    last_input = now;
                    if saver.take().is_some() || mon_dark {
                        mon_dark = false;
                        dirty = true;
                    }
                }
            }
            // the choice on the card, looked at every 2 s (HOM3OS's own screens may change it)
            if now.saturating_sub(choice_checked) >= 2000 {
                choice_checked = now;
                let c = screen::parse_choice(&std::fs::read_to_string(screen::CHOICE_FILE).unwrap_or_default());
                if c != choice {
                    choice = c;
                    screen_check = true;
                }
            }
            // a keyboard: re-read /dev/hom3/usb when a page opens or on the first key
            if client.path != usb_path || (panel.saw_key && !usb_seen_key) || now.saturating_sub(usb_checked) >= 2000 {
                usb_checked = now;
                usb_path = client.path.clone();
                usb_seen_key = panel.saw_key;
                let hw = hom3os::usb_keyboard();
                if hw != client.st.hw_kb {
                    eprintln!("engine: usb keyboard {} (/dev/hom3/usb)", if hw { "attached: on-screen keyboard hidden" } else { "absent: on-screen keyboard shown" });
                    client.st.hw_kb = hw;
                    dirty = true;
                }
            }
            for mut t in events {
                // HOM3OS put its own screen over this one, or took it away again: a game waits
                // meanwhile, and the whole frame is sent when it is back
                if matches!(&t, app::Touch::Key(k) if k == "hidden" || k == "shown") {
                    if matches!(&t, app::Touch::Key(k) if k == "shown") {
                        panel.force_full();
                        client.hdmi_stale = true;
                    }
                    client.touch(t, now);
                    dirty = true;
                    continue;
                }
                // Ctrl+M: the monitor becomes the screen, or the panel again (kept on the card)
                if matches!(&t, app::Touch::Key(k) if k == "screen") {
                    let monitor = hdmi.as_ref().map(|h| h.w > 0).unwrap_or(false);
                    let next = if on_monitor { screen::Choice::Panel } else { screen::Choice::Monitor };
                    if on_monitor && !wired {
                        eprintln!("engine: screen: no panel on this board: the monitor stays the screen");
                    } else if !on_monitor && !monitor {
                        eprintln!("engine: screen: no monitor plugged in: the panel stays the screen");
                    } else {
                        choice = next;
                        match std::fs::write(screen::CHOICE_FILE, format!("{}\n", screen::choice_word(choice))) {
                            Ok(()) => eprintln!("engine: screen: chosen {} (kept in {})", screen::choice_word(choice), screen::CHOICE_FILE),
                            Err(e) => eprintln!("engine: screen: chosen {} (not kept: {})", screen::choice_word(choice), e),
                        }
                        screen_check = true;
                    }
                    continue;
                }
                // the monitor is the screen: HOM3OS's places (the mouse's clicks, a touch on a
                // panel) are on the panel, so they are taken to the monitor in proportion
                if on_monitor {
                    let to = |x: i32, y: i32| screen::to_monitor(x, y, (panel.w, panel.h), (gfx::scr_w(), gfx::scr_h()));
                    t = match t {
                        app::Touch::Down(x, y) => {
                            let (a, b) = to(x, y);
                            app::Touch::Down(a, b)
                        }
                        app::Touch::Move(x, y) => {
                            let (a, b) = to(x, y);
                            app::Touch::Move(a, b)
                        }
                        app::Touch::Up(x, y) => {
                            let (a, b) = to(x, y);
                            app::Touch::Up(a, b)
                        }
                        app::Touch::Fingers(v) => app::Touch::Fingers(
                            v.into_iter()
                                .map(|(id, x, y)| {
                                    let (a, b) = to(x, y);
                                    (id, a, b)
                                })
                                .collect(),
                        ),
                        app::Touch::Mouse(dx, dy, x, y) => {
                            let (a, b) = to(x, y);
                            app::Touch::Mouse(dx * gfx::scr_w() / panel.w.max(1), dy * gfx::scr_h() / panel.h.max(1), a, b)
                        }
                        app::Touch::Click(k, down, x, y) => {
                            let (a, b) = to(x, y);
                            app::Touch::Click(k, down, a, b)
                        }
                        other => other,
                    };
                    if mon_dark {
                        // the first touch or key wakes the monitor and does nothing else
                        mon_dark = false;
                        dirty = true;
                        last_input = now;
                        continue;
                    }
                }
                last_input = now;
                if saver.take().is_some() {
                    // any touch or key ends the sky and does nothing else: the page comes back
                    panel.force_full();
                    dirty = true;
                    client.hdmi_stale = true;
                    if panel.backlight_level() != panel.backlight_full {
                        let _ = panel.backlight(panel.backlight_full);
                    }
                    swallow = !matches!(t, app::Touch::Key(_) | app::Touch::KeyUp(_) | app::Touch::Wheel(_) | app::Touch::Button(_) | app::Touch::Up(_, _));
                    continue;
                }
                if matches!(t, app::Touch::Key(_) | app::Touch::KeyUp(_) | app::Touch::Wheel(_) | app::Touch::Button(_) | app::Touch::Fingers(_) | app::Touch::Code(..) | app::Touch::Mouse(..) | app::Touch::Click(..)) {
                    if panel.backlight_level() != panel.backlight_full {
                        let _ = panel.backlight(panel.backlight_full);
                    }
                    if client.touch(t, now) {
                        dirty = true;
                    }
                    continue;
                }
                // after a while without a frame (HOM3OS's screens, a quiet page) a touch brings a
                // whole frame back, so the panel never stays on something else
                if now.saturating_sub(last_present) > 2000 {
                    panel.force_full();
                    dirty = true;
                }
                if panel.backlight_level() != panel.backlight_full {
                    let was = panel.backlight_level();
                    if panel.backlight(panel.backlight_full).is_err() {
                        if !backlight_refused {
                            eprintln!("engine: backlight change refused (SCREEN_BACKLIGHT); touches are never held back for it");
                        }
                        backlight_refused = true;
                        panel.assume_backlight(panel.backlight_full);
                    }
                    swallow = was == 0; // only the touch that wakes a dark screen is held back
                }
                if swallow {
                    if let app::Touch::Up(_, _) = t {
                        swallow = false;
                    }
                    continue;
                }
                if client.touch(t, now) {
                    dirty = true;
                }
            }
            // with the screen off nothing refreshes; regions catch up on wake
            let lit = if on_monitor { !mon_dark && !mon_gone } else { panel.backlight_level() != 0 };
            if lit && client.tick(now) {
                dirty = true;
            }
            // only the dot moved: it is moved on the monitor's last frame
            let dotted = !client.games.as_ref().map(|g| g.hides_dot()).unwrap_or(false);
            if on_monitor && dotted && mouse_moved && !dirty && saver.is_none() && !mon_dark && !mon_gone && shown.len() == (gfx::scr_w() * gfx::scr_h()) as usize {
                if let Some(at) = dot_at.take() {
                    screen::dot_take(&mut shown, gfx::scr_w(), gfx::scr_h(), at, &dot_under);
                }
                let d = screen::to_monitor(panel.mouse.0, panel.mouse.1, (panel.w, panel.h), (gfx::scr_w(), gfx::scr_h()));
                dot_at = Some(screen::dot_put(&mut shown, gfx::scr_w(), gfx::scr_h(), d.0, d.1, &mut dot_under));
                if let Some(hd) = hdmi.as_mut() {
                    if let Err(e) = hd.present(&shown) {
                        monitor_trouble(hd, e);
                        screen_check = true;
                    }
                }
            }
            // the monitor: after the panel's frame, only when its picture would change and the
            // panel is not mid-gesture (its present waits for the monitor's own frame)
            if let Some(hd) = hdmi.as_mut() {
                if hd.changed() {
                    hd.info();
                    hdmi_wall = if hd.w > 0 { client.wall_for(hd.w, hd.h) } else { None };
                    hdmi_shown.clear();
                    client.hdmi_stale = true;
                    screen_check = true;
                    eprintln!("engine: hdmi now {}x{}", hd.w, hd.h);
                }
            }
            if let Some(hd) = hdmi.as_mut() {
                // (while a game has the monitor it is drawn above; the GAMES screen's own pages
                // leave the monitor as it was)
                if !on_monitor && hd.w > 0 && !dirty && !client.busy() && saver.is_none() && client.games.is_none() {
                    if client.hdmi_stale {
                        client.fetch_hdmi(hd.w, hd.h);
                        hdmi_shown.clear();
                    }
                    // the panel's scroll, in proportion to the monitor's page
                    let pv = (gfx::scr_h() - 140).max(1);
                    let span = (client.content_h - pv).max(1);
                    let hspan = (hdmi_content - (hd.h - 140).max(1)).max(0);
                    let hscroll = (client.st.scroll.max(0) as i64 * hspan as i64 / span as i64) as i32;
                    let key = format!("{}|{}|{}", client.hdmi_key(), hscroll, hd.w * 10000 + hd.h);
                    if key != hdmi_shown {
                        let (tree, st) = client.hdmi_view(hdmi_wall.clone(), hscroll);
                        let frame = {
                            let _swap = gfx::SizeSwap::to_at(hd.w, hd.h, screen::monitor_ppi10(hd.h));
                            view::render(&tree, &st)
                        };
                        hdmi_content = frame.2;
                        match hd.present(&frame.0.px) {
                            Ok(()) => hdmi_shown = key,
                            Err(hom3os::ESTALE) => {
                                hd.info();
                                hdmi_wall = if hd.w > 0 { client.wall_for(hd.w, hd.h) } else { None };
                                client.hdmi_stale = true;
                                screen_check = true;
                            }
                            Err(_) => {
                                hd.w = 0; // no monitor: wait for the fd to say one is back
                                hd.h = 0;
                                screen_check = true;
                            }
                        }
                    }
                }
            }
            Ok(())
        }));
        if games && client.games.as_ref().map(|g| g.closed).unwrap_or(true) {
            eprintln!("engine: games: closed");
            return Ok(());
        }
        match step {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                // the panic hook has logged where; the page is kept, the frame redrawn
                faults += 1;
                client.recover(faults);
                dirty = true;
                if faults >= 20 {
                    return Err("too many faults in one session".to_string());
                }
            }
        }
    }
}

/// Make the monitor (its size given) or the panel the engine's screen: everything is laid out
/// for it, at its density (a monitor: its own scale, screen::monitor_scale).
#[cfg(target_os = "linux")]
fn use_screen(monitor: Option<(i32, i32)>, panel: &hom3os::Panel, panel_ppi10: i32, client: &mut app::Client) {
    match monitor {
        Some((w, h)) => {
            gfx::set_panel(w, h);
            gfx::set_panel_ppi10(screen::monitor_ppi10(h));
        }
        None => {
            gfx::set_panel(panel.w, panel.h);
            gfx::set_panel_ppi10(panel_ppi10);
        }
    }
    client.screen_resized();
}

/// The monitor refused a frame: its mode changed (read again), or it is gone.
#[cfg(target_os = "linux")]
fn monitor_trouble(hd: &mut hom3os::Hdmi, e: i32) {
    if e == hom3os::ESTALE {
        hd.info();
    } else {
        hd.w = 0;
        hd.h = 0;
    }
    eprintln!("engine: hdmi now {}x{}", hd.w, hd.h);
}

/// One line per panic on the console: what and where.
#[cfg(target_os = "linux")]
fn log_panics() {
    std::panic::set_hook(Box::new(|info| {
        let msg = match info.payload().downcast_ref::<&str>() {
            Some(s) => s.to_string(),
            None => info.payload().downcast_ref::<String>().cloned().unwrap_or_else(|| "panic".to_string()),
        };
        let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        eprintln!("engine: PANIC {} at {}", msg, at);
    }));
}

/// Supervisor: a panic inside the client drops the panel (the shell takes it
/// back), then the client starts again with an empty cookie jar (a new login).
#[cfg(target_os = "linux")]
fn supervise(port: u16) {
    log_panics();
    let mut failures = 0u32;
    loop {
        let r = std::panic::catch_unwind(|| run_device(port, false));
        failures += 1;
        match r {
            Ok(Ok(())) => return,
            Ok(Err(e)) => eprintln!("engine: stopped: {}", e),
            Err(_) => eprintln!("engine: recovered from a crash; the shell has the panel"),
        }
        if failures >= 5 {
            eprintln!("engine: stopped after 5 failures; the shell keeps the panel");
            return;
        }
        std::thread::sleep(Duration::from_secs(3 * failures as u64));
    }
}

/// Called once by the app's process (hom3os_screens.py, through ctypes).
#[cfg(target_os = "linux")]
#[no_mangle]
pub extern "C" fn hom3nfe_start(port: u16) -> i32 {
    // HOM3OS has no guard pages: give the client a generous stack
    match std::thread::Builder::new().name("hom3-engine".to_string()).stack_size(8 * 1024 * 1024).spawn(move || supervise(port)) {
        Ok(_) => 0,
        Err(_) => -1,
    }
}

/// The GAMES screen in the app's place (hom3os_screens.py games): returns when it is closed.
/// 0: closed; 1: it could not run (the reason is on the console).
#[cfg(target_os = "linux")]
#[no_mangle]
pub extern "C" fn hom3nfe_games() -> i32 {
    let run = || {
        log_panics();
        match std::panic::catch_unwind(|| run_device(0, true)) {
            Ok(Ok(())) => 0,
            Ok(Err(e)) => {
                let busy = if e.contains("os error 16") { " (another program has the screen: end it first, or open GAMES over the app with Ctrl+G)" } else { "" };
                eprintln!("engine: games: stopped: {}{}", e, busy);
                1
            }
            Err(_) => 1,
        }
    };
    match std::thread::Builder::new().name("hom3-games".to_string()).stack_size(8 * 1024 * 1024).spawn(run) {
        Ok(t) => t.join().unwrap_or(1),
        Err(_) => 1,
    }
}

/// The web window's settings from the board (lib.rs reads caps.json once at start).
fn web_setup_from_caps(proxy: Option<String>, internet_off: bool) {
    web::set_setup(web::Setup { proxy, internet_off, ..Default::default() });
}
