//! Which screen is the engine's: the panel (DSI) or the monitor (HDMI).
//!
//! A board with a panel draws on it, and the monitor shows the page laid out for its width
//! at the monitor's own scale (a 4K monitor draws a CSS px at 2). A board with no
//! panel (the Forlinx OK3588-C) has only the monitor: the engine draws there, laid out for it,
//! with its own dot for the mouse. Either board can be told to use the monitor (Ctrl+M
//! switches, and the choice is kept in /etc/hom3os/screen). One engine for every board: all of
//! it is read from the board at start. Everything here is plain arithmetic and pixels, checked
//! on the PC (`hom3nfe screencheck`).

use crate::json::Value;

/// The person's choice, kept on the card.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    /// the panel when the board has one, else the monitor
    Auto,
    /// the monitor whenever one is plugged in (the panel when it is not)
    Monitor,
    /// the panel (on a board with none: the monitor)
    Panel,
}

/// Where the choice is kept: one word, `auto`, `monitor` or `panel`.
pub const CHOICE_FILE: &str = "/etc/hom3os/screen";

pub fn parse_choice(text: &str) -> Choice {
    match text.trim().to_ascii_lowercase().as_str() {
        "monitor" | "hdmi" => Choice::Monitor,
        "panel" | "dsi" => Choice::Panel,
        _ => Choice::Auto,
    }
}

pub fn choice_word(c: Choice) -> &'static str {
    match c {
        Choice::Auto => "auto",
        Choice::Monitor => "monitor",
        Choice::Panel => "panel",
    }
}

/// What the board's caps file (/etc/hom3/caps.json) says of a panel: one is wired when its
/// "panel" entry is there and is not `null`, `false` or `{"wired": false}`.
pub fn panel_wired(caps: Option<&Value>) -> bool {
    let caps = match caps {
        Some(c) => c,
        // no caps file: not a HOM3OS board (the engine does not start there); the panel stands
        None => return true,
    };
    match caps.get("panel") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(p) => !matches!(p.get("wired"), Some(Value::Bool(false))),
    }
}

/// The monitor is the screen: one is plugged in, and the person chose it or the board has no
/// panel.
pub fn monitor_is_screen(choice: Choice, wired: bool, monitor: bool) -> bool {
    monitor && (choice == Choice::Monitor || !wired)
}

/// What the engine draws on when a monitor comes or goes (`on_monitor`: the monitor was the
/// screen until now).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shows {
    Monitor,
    Panel,
    /// nothing for now: a board without a panel whose monitor was unplugged; the page stays laid
    /// out for that monitor, and a monitor of the same size shows it again as it was
    Nothing,
}

pub fn shows(choice: Choice, wired: bool, monitor: bool, on_monitor: bool) -> Shows {
    if monitor_is_screen(choice, wired, monitor) {
        Shows::Monitor
    } else if !wired && !monitor && on_monitor {
        Shows::Nothing
    } else {
        Shows::Panel
    }
}

/// A point HOM3OS reports on the panel (the mouse's place, a click, a touch) on the monitor:
/// each axis in proportion, so the whole monitor is reached and the dot is where the click is.
pub fn to_monitor(x: i32, y: i32, panel: (i32, i32), mon: (i32, i32)) -> (i32, i32) {
    // first pixel to first, last to last: x * (monitor - 1) / (panel - 1), rounded
    let (pw, ph) = ((panel.0.max(2) - 1) as i64, (panel.1.max(2) - 1) as i64);
    let (mw, mh) = ((mon.0.max(1) - 1) as i64, (mon.1.max(1) - 1) as i64);
    let mx = (x.clamp(0, pw as i32) as i64 * mw + pw / 2) / pw;
    let my = (y.clamp(0, ph as i32) as i64 * mh + ph / 2) / ph;
    (mx as i32, my as i32)
}

/// How large a monitor draws a CSS px, from its lines (HOM3OS does not report its inches): as
/// desktop systems pick for monitors, one px up to 1080 lines, then in quarters with the height
/// (1440 lines: 1.25, 1600: 1.5, 2160: 2), at most 3.
pub fn monitor_scale(h: i32) -> f64 {
    let q = ((h.max(1) as f64 / 1080.0) * 4.0).round() / 4.0;
    q.clamp(1.0, 3.0)
}

/// The engine's density for a monitor (tenths of a ppi), from its scale: the reference panel's
/// 189 ppi draws a CSS px at 1.3, so 145.4 ppi draws it at 1.
pub fn monitor_ppi10(h: i32) -> i32 {
    (monitor_scale(h) * crate::gfx::REF_PPI10 as f64 / 1.3).round() as i32
}

/// The mouse's dot on the monitor: a small green square with a dark ring (HOM3OS's cursor),
/// centred on the point.
pub const DOT: i32 = 9;
const DOT_INK: u32 = 0x0083_ECA0;
const DOT_RING: u32 = 0x000B_1118;

/// Draw the dot at (x, y) on a w x h frame, keeping what it covers in `under`; returns where
/// it went (for `dot_take`).
pub fn dot_put(px: &mut [u32], w: i32, h: i32, x: i32, y: i32, under: &mut Vec<u32>) -> (i32, i32) {
    let (x0, y0) = (x - DOT / 2, y - DOT / 2);
    under.clear();
    for j in 0..DOT {
        for i in 0..DOT {
            let (px_x, px_y) = (x0 + i, y0 + j);
            if px_x < 0 || px_y < 0 || px_x >= w || px_y >= h {
                under.push(0);
                continue;
            }
            let k = (px_y * w + px_x) as usize;
            if k >= px.len() {
                under.push(0);
                continue;
            }
            under.push(px[k]);
            let ring = i == 0 || j == 0 || i == DOT - 1 || j == DOT - 1;
            px[k] = if ring { DOT_RING } else { DOT_INK };
        }
    }
    (x0, y0)
}

/// Put back what the dot covered.
pub fn dot_take(px: &mut [u32], w: i32, h: i32, at: (i32, i32), under: &[u32]) {
    if under.len() != (DOT * DOT) as usize {
        return;
    }
    for j in 0..DOT {
        for i in 0..DOT {
            let (px_x, px_y) = (at.0 + i, at.1 + j);
            if px_x < 0 || px_y < 0 || px_x >= w || px_y >= h {
                continue;
            }
            let k = (px_y * w + px_x) as usize;
            if k < px.len() {
                px[k] = under[(j * DOT + i) as usize];
            }
        }
    }
}

/// What the panel shows while the monitor is the screen (drawn at the panel's size).
pub fn panel_notice(w: i32, h: i32, ppi10: i32) -> crate::gfx::Canvas {
    // at the panel's own density: while the monitor is the screen, its density is the engine's
    let _swap = crate::gfx::SizeSwap::to_at(w, h, ppi10);
    let mut cv = crate::gfx::Canvas::new(0x000B_1118);
    let lines = [("On the monitor", crate::text::Style::Title, 0x00E6_EDF3), ("Ctrl+M brings it back here", crate::text::Style::Ui, 0x009F_B4BA)];
    let mut y = h / 2 - crate::gfx::dp(48);
    for (s, st, c) in lines {
        let tw = crate::text::width(s, st);
        cv.text(s, (w - tw) / 2, y, st, c);
        y += crate::gfx::dp(64);
    }
    cv
}

/// The PC's check of all of the above: (checks, failures).
pub fn selfcheck() -> (u32, Vec<String>) {
    let mut n = 0u32;
    let mut bad = Vec::new();
    let mut ok = |cond: bool, what: &str| {
        n += 1;
        if !cond {
            bad.push(what.to_string());
        }
    };
    // the choice
    ok(parse_choice("monitor\n") == Choice::Monitor, "monitor");
    ok(parse_choice(" HDMI ") == Choice::Monitor, "hdmi");
    ok(parse_choice("panel") == Choice::Panel, "panel");
    ok(parse_choice("dsi") == Choice::Panel, "dsi");
    ok(parse_choice("") == Choice::Auto, "empty");
    ok(parse_choice("auto") == Choice::Auto, "auto");
    ok(parse_choice("something else") == Choice::Auto, "unknown word");
    for c in [Choice::Auto, Choice::Monitor, Choice::Panel] {
        ok(parse_choice(choice_word(c)) == c, "word round trip");
    }
    // the caps file
    let caps = |t: &str| crate::json::parse(t.as_bytes()).ok();
    ok(panel_wired(caps(r#"{"panel": {"mm": [107.64, 172.22]}}"#).as_ref()), "panel with mm");
    ok(panel_wired(caps(r#"{"panel": {}}"#).as_ref()), "panel entry without mm");
    ok(!panel_wired(caps(r#"{"panel": null}"#).as_ref()), "panel null");
    ok(!panel_wired(caps(r#"{"panel": false}"#).as_ref()), "panel false");
    ok(!panel_wired(caps(r#"{"panel": {"wired": false}}"#).as_ref()), "panel not wired");
    ok(panel_wired(caps(r#"{"panel": {"wired": true, "mm": [1, 2]}}"#).as_ref()), "panel wired");
    ok(!panel_wired(caps(r#"{"board": "ok3588c"}"#).as_ref()), "no panel entry");
    ok(panel_wired(None), "no caps file");
    // which screen
    ok(!monitor_is_screen(Choice::Auto, true, true), "auto, panel, monitor: the panel");
    ok(monitor_is_screen(Choice::Auto, false, true), "auto, no panel, monitor: the monitor");
    ok(!monitor_is_screen(Choice::Auto, false, false), "no monitor: the panel");
    ok(monitor_is_screen(Choice::Monitor, true, true), "chosen monitor");
    ok(!monitor_is_screen(Choice::Monitor, true, false), "chosen monitor, unplugged: the panel");
    ok(!monitor_is_screen(Choice::Panel, true, true), "chosen panel");
    ok(monitor_is_screen(Choice::Panel, false, true), "chosen panel, none wired: the monitor");
    // a monitor unplugged: a board without a panel draws nothing until one is back (it does not
    // lay the page out for a panel it does not have); a board with a panel goes to its panel
    ok(shows(Choice::Auto, false, false, true) == Shows::Nothing, "no panel, monitor unplugged: nothing drawn, the page kept");
    ok(shows(Choice::Panel, false, false, true) == Shows::Nothing, "no panel, chosen panel, monitor unplugged: nothing drawn");
    ok(shows(Choice::Auto, false, true, true) == Shows::Monitor, "no panel, monitor back: the monitor");
    ok(shows(Choice::Auto, false, false, false) == Shows::Panel, "no panel, no monitor at start: the panel's size");
    ok(shows(Choice::Monitor, true, false, true) == Shows::Panel, "a panel, chosen monitor unplugged: the panel");
    ok(shows(Choice::Auto, true, true, false) == Shows::Panel, "a panel, monitor plugged in: still the panel");
    // the panel's points on the monitor
    let (p, m) = ((600, 1024), (1360, 768));
    ok(to_monitor(0, 0, p, m) == (0, 0), "top left");
    ok(to_monitor(599, 1023, p, m) == (1359, 767), "bottom right");
    ok(to_monitor(300, 512, p, m) == (681, 384), "centre");
    ok(to_monitor(-5, 5000, p, m) == (0, 767), "outside the panel: clamped");
    let mut monotone = true;
    let mut last = -1;
    for x in 0..p.0 {
        let (mx, _) = to_monitor(x, 0, p, m);
        if mx < last {
            monotone = false;
        }
        last = mx;
    }
    ok(monotone && last == 1359, "every panel column in order, the last on the monitor's edge");
    ok(to_monitor(10, 10, p, (1920, 1080)) == (32, 11), "1080p");
    // each monitor's scale: one CSS px to one of its px up to 1080 lines, then with its height
    for (h, want) in [(768, 1.0), (1024, 1.0), (1080, 1.0), (1200, 1.0), (1440, 1.25), (1600, 1.5), (2160, 2.0), (4320, 3.0)] {
        let sc = 1.3 * (monitor_ppi10(h) as f64 / 10.0) / 189.0;
        ok((sc - want).abs() < 0.001, &format!("{} lines: a CSS px at {}", h, want));
    }
    // the dot: drawn, and taken away without a trace
    let (w, h) = (40, 30);
    let base: Vec<u32> = (0..(w * h) as u32).map(|i| i.wrapping_mul(2654435761)).collect();
    let mut px = base.clone();
    let mut under = Vec::new();
    let at = dot_put(&mut px, w, h, 20, 15, &mut under);
    ok(px[(15 * w + 20) as usize] == DOT_INK, "dot centre is green");
    ok(px[((15 - DOT / 2) * w + 20) as usize] == DOT_RING, "dot ring is dark");
    ok(px[(15 * w + 20 + DOT / 2 + 1) as usize] == base[(15 * w + 20 + DOT / 2 + 1) as usize], "nothing beside the dot");
    dot_take(&mut px, w, h, at, &under);
    ok(px == base, "dot taken back: the frame as it was");
    let at = dot_put(&mut px, w, h, 1, 1, &mut under);
    dot_take(&mut px, w, h, at, &under);
    ok(px == base, "dot at the corner (partly off the frame) taken back");
    let at = dot_put(&mut px, w, h, w + 50, h + 50, &mut under);
    dot_take(&mut px, w, h, at, &under);
    ok(px == base, "dot off the frame: nothing drawn");
    // text at the screen's density: the same words drawn for the panel, then for a monitor at
    // its own scale on the same thread, then for the panel again, each at its own size (the
    // glyph tables keep them by size; a switch of screens must not draw the old size)
    if crate::text::active() {
        let wp = crate::text::width("Monitor Hg", crate::text::Style::Ui);
        let wm = {
            let _swap = crate::gfx::SizeSwap::to_at(1920, 2160, monitor_ppi10(2160));
            crate::text::width("Monitor Hg", crate::text::Style::Ui)
        };
        let wp2 = crate::text::width("Monitor Hg", crate::text::Style::Ui);
        let want = wp as f64 * monitor_ppi10(2160) as f64 / crate::gfx::ppi10() as f64;
        ok((wm as f64 - want).abs() <= want * 0.08 + 2.0, "words for a 4K monitor at its size, after the panel's");
        ok(wp2 == wp, "the panel's words at the panel's size again");
    }
    let panel_ppi10 = crate::gfx::ppi10();
    let note = panel_notice(p.0, p.1, panel_ppi10);
    ok(note.px.len() == (p.0 * p.1) as usize, "the panel's notice at the panel's size");
    ok(note.px.iter().any(|p| *p != 0x000B_1118), "the notice has its words");
    // drawn while a 4K monitor is the screen (its density in force): the same notice
    let on_4k = {
        let _swap = crate::gfx::SizeSwap::to_at(1920, 2160, monitor_ppi10(2160));
        panel_notice(p.0, p.1, panel_ppi10)
    };
    ok(on_4k.px == note.px, "the panel's notice at the panel's density while a monitor is the screen");
    (n, bad)
}
