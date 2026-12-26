//! hom3nfe on the PC: the checks for the native front end (tools/build.sh runs them).
//!   hom3nfe render TREE.json OUT.png [STATE.json]   draw one view (compare with the model)
//!   hom3nfe script PORT SCRIPT.txt OUTDIR           drive the client against a server
//! The device build is the same code as a library (lib.rs, hom3nfe_start).

use hom3nfe::app::{Client, Touch};
use hom3nfe::json::{self, Value};
use hom3nfe::view::{self, State};
use std::time::Instant;

fn main() {
    let fonts = std::env::var("HOM3_FONTS").unwrap_or_else(|_| "fonts".to_string());
    if let Err(e) = hom3nfe::text::init(&fonts) {
        eprintln!("note: {}; using the built-in bitmap font", e);
    }
    // render/script checks at any panel size: HOM3_PANEL="WxH"
    if let Ok(p) = std::env::var("HOM3_PANEL") {
        let wh: Vec<i32> = p.split(';').next().unwrap_or("").split('x').filter_map(|v| v.trim().parse().ok()).collect();
        if wh.len() == 2 {
            hom3nfe::gfx::set_panel(wh[0], wh[1]);
        }
        if let Some(ppi) = p.split(';').nth(1).and_then(|v| v.trim().parse::<f64>().ok()) {
            hom3nfe::gfx::set_panel_ppi10((ppi * 10.0).round() as i32);
        }
    }
    // PC checks: a monitor as the screen, at its size and the scale the engine gives it on a
    // board (screen::monitor_scale): HOM3_MONITOR="WxH"
    if let Ok(p) = std::env::var("HOM3_MONITOR") {
        let wh: Vec<i32> = p.split('x').filter_map(|v| v.trim().parse().ok()).collect();
        if wh.len() == 2 && hom3nfe::gfx::set_panel(wh[0], wh[1]) {
            hom3nfe::gfx::set_panel_ppi10(hom3nfe::screen::monitor_ppi10(wh[1]));
        }
    }
    // the web window's checks: test sites on this PC under their names (HOM3_WEB_HOSTS
    // "site.test=127.0.0.1:PORT,..."), the test roots (HOM3_WEB_ROOTS), a fixed time (HOM3_WEB_NOW)
    {
        let mut ws = hom3nfe::web::Setup::default();
        if let Ok(h) = std::env::var("HOM3_WEB_HOSTS") {
            for pair in h.split(',') {
                if let Some((name, addr)) = pair.split_once('=') {
                    if let Ok(a) = addr.trim().parse::<std::net::SocketAddr>() {
                        ws.test_hosts.push((name.trim().to_string(), a));
                    }
                }
            }
        }
        ws.test_now = std::env::var("HOM3_WEB_NOW").ok().and_then(|v| v.parse().ok());
        hom3nfe::web::set_setup(ws);
        if let Ok(r) = std::env::var("HOM3_WEB_ROOTS") {
            hom3nfe::cert::set_roots_file(&r);
        }
    }
    // render/script checks: the app's images come from a folder, by file name
    if let Ok(dir) = std::env::var("HOM3_IMAGES") {
        hom3nfe::images::set_folder(&dir);
    }
    let args: Vec<String> = std::env::args().collect();
    let code = match args.get(1).map(|s| s.as_str()) {
        Some("render") if args.len() >= 4 => render_cmd(&args[2], &args[3], args.get(4)),
        Some("script") if args.len() >= 5 => script_cmd(&args[2], &args[3], &args[4]),
        Some("blitcheck") if args.len() >= 6 => blitcheck_cmd(&args[2], &args[3], &args[4], &args[5]),
        Some("htmlcheck") if args.len() >= 3 => htmlcheck_cmd(&args[2]),
        Some("csscheck") if args.len() >= 3 => csscheck_cmd(&args[2], args.get(3)),
        Some("layout") if args.len() >= 4 => layout_cmd(&args[2], &args[3], args.get(4)),
        Some("gl") if args.len() >= 4 => gl_cmd(&args[2], &args[3]),
        Some("glmath") => glmath_cmd(),
        Some("screencheck") => {
            // the screen choice: the monitor as the screen, the mouse's dot (screen.rs)
            let (n, bad) = hom3nfe::screen::selfcheck();
            for b in bad.iter() {
                println!("   FAIL screen: {}", b);
            }
            if bad.is_empty() {
                println!("SCREEN PASS ({} checks)", n);
                0
            } else {
                println!("SCREEN FAIL ({} of {} checks)", bad.len(), n);
                1
            }
        }
        Some("glcheck") if args.len() >= 3 => glcheck_cmd(&args[2]),
        Some("audiocheck") if args.len() >= 3 => audiocheck_cmd(&args[2]),
        Some("gamescheck") if args.len() >= 3 => gamescheck_cmd(&args[2]),
        Some("gamesshot") if args.len() >= 5 => match hom3nfe::gamecheck::shot(&args[2], &args[3], &args[4], &args[5..]) {
            Ok(()) => 0,
            Err(e) => {
                println!("GAMES SHOT FAIL: {}", e);
                1
            }
        },
        Some("textcheck") if args.len() >= 3 => {
            // a page's text set as a browser sets it: widths against Chromium's (text.rs check)
            let (n, bad, most) = hom3nfe::text::check(&args[2]);
            for b in bad.iter().take(8) {
                println!("   FAIL text: {}", b);
            }
            if bad.is_empty() && n > 0 {
                println!("TEXT WIDTHS MATCH ({} texts as Chromium 153 sets them; the furthest {:.2} px off)", n, most);
                0
            } else {
                println!("TEXT WIDTHS DIFFER ({} of {} texts)", bad.len(), n);
                1
            }
        }
        // the web window on a real site (tools/webreal.sh): hom3nfe webshot URL OUT.png
        Some("webshot") if args.len() >= 4 => webshot_cmd(&args[2], &args[3]),
        // one TLS connection, for tools/tlscheck.py: hom3nfe tls ADDR NAME [SUITES] [NOW]
        Some("tls") if args.len() >= 4 => tls_cmd(&args[2], &args[3], args.get(4), args.get(5)),
        Some("webguards") => {
            // what a page from the web cannot do to the engine (webguard.rs)
            let t0 = Instant::now();
            let (n, bad, pairs) = hom3nfe::webguard::run();
            for b in bad.iter() {
                println!("   FAIL guard: {}", b);
            }
            if bad.is_empty() {
                println!("WEB GUARDS PASS ({} checks in {} ms; the selector matcher as plain backtracking on {} random cases)", n, t0.elapsed().as_millis(), pairs);
                0
            } else {
                println!("WEB GUARDS FAIL ({} of {} checks)", bad.len(), n);
                1
            }
        }
        Some("cryptocheck") if args.len() >= 3 => {
            // the web window's cryptography and certificate rules (cryptocheck.rs)
            let t0 = Instant::now();
            let (n, bad) = hom3nfe::cryptocheck::run(&args[2]);
            for b in bad.iter() {
                println!("   FAIL crypto: {}", b);
            }
            if bad.is_empty() {
                let ms = t0.elapsed().as_millis();
                let (c, a) = hom3nfe::cryptocheck::speeds();
                println!("CRYPTO PASS ({} checks in {} ms; on this PC ChaCha20-Poly1305 {} MB/s, AES-GCM {} MB/s)", n, ms, c, a);
                0
            } else {
                println!("CRYPTO FAIL ({} of {} checks)", bad.len(), n);
                1
            }
        }
        _ => {
            eprintln!("usage: hom3nfe render TREE.json OUT.png [STATE.json]\n       hom3nfe script PORT SCRIPT.txt OUTDIR");
            2
        }
    };
    std::process::exit(code);
}

fn load(path: &str) -> Result<Value, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {}", path, e))?;
    json::parse(&b).map_err(|e| format!("{}: {}", path, e))
}

fn state_from(v: &Value) -> State {
    let mut st = State::default();
    st.theme = v.int("theme").unwrap_or(0).max(0) as usize;
    st.scroll = v.int("scroll").unwrap_or(0) as i32;
    st.focus = v.sd("focus").to_string();
    st.hw_kb = v.truthy("hw_kb");
    if let Some(p) = v.s("wallpaper") {
        if let Some((iw, ih, rgba)) = std::fs::read(p).ok().and_then(|b| hom3nfe::images::decode_any(&b)) {
            st.wall = hom3nfe::gfx::wall_from(&rgba, iw, ih, hom3nfe::gfx::scr_w(), hom3nfe::gfx::scr_h()).map(std::sync::Arc::new);
        }
    }
    if let Some(Value::Obj(o)) = v.get("files") {
        for (k, x) in o.iter() {
            if let Value::Str(p) = x {
                st.set_file(k, p);
            }
        }
    }
    st.kb_pin = v.truthy("kb_pin");
    st.shift = v.truthy("shift");
    st.toast = v.sd("toast").to_string();
    st.back = v.truthy("back");
    if let Some(Value::Obj(o)) = v.get("fields") {
        for (k, x) in o.iter() {
            if let Value::Str(s) = x {
                st.set_field(k, s.clone());
            }
        }
    }
    if let Some(Value::Obj(o)) = v.get("toggles") {
        for (k, x) in o.iter() {
            if let Value::Bool(b) = x {
                st.set_toggle(k, *b);
            }
        }
    }
    if let Some(Value::Obj(o)) = v.get("selects") {
        for (k, x) in o.iter() {
            if let Value::Str(s) = x {
                st.set_select(k, s.clone());
            }
        }
    }
    st
}

/// The engine's own declared CSS values per element, for tools/csscheck.py: PAGE [STATIC_DIR].
fn csscheck_cmd(path: &str, static_dir: Option<&String>) -> i32 {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).to_string(),
        Err(e) => {
            eprintln!("ERROR: {}: {}", path, e);
            return 1;
        }
    };
    let doc = hom3nfe::html::parse(&text);
    let dom = hom3nfe::css::index(&doc.root);
    let panel = hom3nfe::css::Panel { w: hom3nfe::gfx::scr_w() as f64, h: hom3nfe::gfx::scr_h() as f64 };
    let dirs: Vec<(String, String)> = static_dir.map(|d| vec![("/static".to_string(), d.clone())]).unwrap_or_default();
    let read = |h: &str| hom3nfe::css::read_static(h, &dirs);
    let sheets = hom3nfe::css::page_sheets(&dom, &doc.root, &panel, &read);
    let styler = hom3nfe::css::Styler::new(&sheets, &panel);
    let declared = hom3nfe::css::dump(&dom, &styler);
    let computed = hom3nfe::css::dump_computed(&dom, &styler, &panel);
    let mut out = hom3nfe::json::Value::Obj(vec![("declared".to_string(), declared), ("computed".to_string(), computed)]).to_json();
    out.push('\n');
    print!("{}", out);
    0
}

/// A page laid out by the layout engine, as a PNG as tall as the page, for tools/layoutcheck.py.
fn layout_cmd(path: &str, out: &str, static_dir: Option<&String>) -> i32 {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).to_string(),
        Err(e) => {
            eprintln!("ERROR: {}: {}", path, e);
            return 1;
        }
    };
    let dirs: Vec<(String, String)> = static_dir.map(|d| vec![("/static".to_string(), d.clone())]).unwrap_or_default();
    hom3nfe::layout::boxes_start();
    let (png, total) = hom3nfe::layout::render_png(&text, &dirs);
    let boxes = hom3nfe::layout::boxes_take();
    if let Err(e) = std::fs::write(out, png) {
        eprintln!("ERROR: {}: {}", out, e);
        return 1;
    }
    // the boxes beside the picture: tools/layoutcheck.py compares them with the reference's
    let _ = std::fs::write(format!("{}.boxes", out), boxes.join("\n"));
    println!("laid out {} -> {} ({} px tall)", path, out, total);
    0
}

/// A 3D canvas's recorded calls played, and its picture written: CALLS.txt OUT.png
fn gl_cmd(path: &str, out: &str) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("ERROR: {}: {}", path, e);
            return 1;
        }
    };
    let mut gl = hom3nfe::gl::Gl::new();
    let t0 = Instant::now();
    gl.exec(&text);
    let ms = t0.elapsed().as_secs_f64() * 1e3;
    for n in gl.take_notes() {
        println!("engine: page 3d: {}", n);
    }
    let (bw, bh) = gl.buf_size();
    if let Err(e) = std::fs::write(out, hom3nfe::gfx::png_rgba(bw, bh, gl.pixels())) {
        eprintln!("ERROR: {}: {}", out, e);
        return 1;
    }
    println!("gl {}: {}x{}, {} frames, {:.1} ms in all, the last frame {:.1} ms ({} draws)", path, gl.w, gl.h, gl.frames, ms, gl.last_ms, gl.draws);
    0
}

/// The engine's own HTML tree for a page, as JSON, for tools/htmlcheck.py.
fn htmlcheck_cmd(path: &str) -> i32 {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).to_string(),
        Err(e) => {
            eprintln!("ERROR: {}: {}", path, e);
            return 1;
        }
    };
    let doc = hom3nfe::html::parse(&text);
    let mut out = hom3nfe::html::dump(&doc.root).to_json();
    out.push('\n');
    print!("{}", out);
    0
}

/// The scroll blit against a full render: TREE STATE FROM TO (scroll positions).
fn blitcheck_cmd(tree_path: &str, state_path: &str, from: &str, to: &str) -> i32 {
    let (tree, mut st) = match (load(tree_path), load(state_path)) {
        (Ok(t), Ok(s)) => (t, state_from(&s)),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("ERROR: {}", e);
            return 1;
        }
    };
    let (a, b): (i32, i32) = (from.parse().unwrap_or(0), to.parse().unwrap_or(0));
    st.scroll = a;
    let (prev, _h, _c) = view::render(&tree, &st);
    st.scroll = b;
    let (full, _h2, _c2) = view::render(&tree, &st);
    let mut copy = |s: &[u32], d: &mut [u32], w: usize, sy: usize, dy: usize, rows: usize| view::cpu_copy_rows(s, d, w, sy, dy, rows);
    match view::render_scrolled(&tree, &st, &prev, hom3nfe::gfx::Canvas::new(0), b - a, &mut copy) {
        Ok((blit, _h3, _c3)) => {
            let diff = full.px.iter().zip(blit.px.iter()).filter(|(x, y)| x != y).count();
            println!("blit {} {} -> {}: {} pixels differ", tree_path, a, b, diff);
            if diff == 0 {
                0
            } else {
                1
            }
        }
        Err(_) => {
            println!("blit {} {} -> {}: not applicable (full render)", tree_path, a, b);
            0
        }
    }
}

/// The 3D drawing checked against the recorded scenes (fixtures/gl): each scene is the
/// WebGL calls a page made, as the page runtime hands them to the engine. A scene of shaders
/// that check themselves passes when every strip of every test's cell is green (a cell is 12
/// by 8, 21 to a row; its strips, 4 wide: the test run with uniforms, with varyings, in the
/// vertex shader); a picture scene passes when it is the picture a browser drew of the same
/// calls (NAME.png, from Chromium), but for so many pixels allowed to be further off than the
/// tolerance. index.txt: "scene NAME cells" followed by "test WAYS NAME" lines, or "scene NAME
/// picture TOLERANCE ALLOWED".
fn glcheck_cmd(dir: &str) -> i32 {
    let index = match std::fs::read_to_string(format!("{}/index.txt", dir)) {
        Ok(t) => t,
        Err(e) => {
            println!("GL FAIL: {}/index.txt: {}", dir, e);
            return 1;
        }
    };
    struct Scene {
        name: String,
        cells: bool,
        tol: i32,
        allow: usize,
        tests: Vec<(String, String)>,
    }
    let mut scenes: Vec<Scene> = Vec::new();
    for line in index.lines() {
        let mut it = line.splitn(3, ' ');
        match (it.next(), it.next(), it.next()) {
            (Some("scene"), Some(name), Some(rest)) => {
                let mut r = rest.split_whitespace();
                let cells = r.next() == Some("cells");
                let tol = r.next().and_then(|t| t.parse().ok()).unwrap_or(0);
                let allow = r.next().and_then(|t| t.parse().ok()).unwrap_or(0);
                scenes.push(Scene { name: name.to_string(), cells, tol, allow, tests: Vec::new() });
            }
            (Some("test"), Some(ways), Some(name)) => {
                if let Some(s) = scenes.last_mut() {
                    s.tests.push((ways.to_string(), name.to_string()));
                }
            }
            _ => {}
        }
    }
    let (mut bad, mut strips, mut pictures) = (0usize, 0usize, 0usize);
    for sc in scenes.iter() {
        let calls = match std::fs::read_to_string(format!("{}/{}.calls", dir, sc.name)) {
            Ok(t) => t,
            Err(e) => {
                println!("glcheck FAIL {}: its calls: {}", sc.name, e);
                bad += 1;
                continue;
            }
        };
        let mut gl = hom3nfe::gl::Gl::new();
        gl.full_size();
        gl.exec(&calls);
        let notes = gl.take_notes();
        let (w, h) = gl.buf_size();
        let px = gl.pixels();
        let mut failed = false;
        if sc.cells {
            for (i, (ways, name)) in sc.tests.iter().enumerate() {
                let (cx, cy) = ((i % 21) * 12, (i / 21) * 8);
                for (k, how) in ["u", "v", "x"].iter().enumerate() {
                    if !ways.contains(how) {
                        continue;
                    }
                    strips += 1;
                    let green = (0..8).all(|dy| (0..4).all(|dx| px.get((cy + dy) * w + cx + k * 4 + dx).copied() == Some(0xFF00_FF00) && cy + dy < h));
                    if !green {
                        let got = px.get((cy + 4) * w + cx + k * 4 + 2).copied().unwrap_or(0);
                        let what = if got == 0xFFFF_0000 { "false" } else if got & 0x00FF_FFFF == 0x0026_0033 { "not drawn (its shader was not understood)" } else { "neither true nor false" };
                        println!("glcheck FAIL {}: {} ({}): {}", sc.name, name, match *how { "u" => "with uniforms", "v" => "with varyings", _ => "in the vertex shader" }, what);
                        failed = true;
                    }
                }
            }
        } else {
            pictures += 1;
            let want = std::fs::read(format!("{}/{}.png", dir, sc.name)).ok().and_then(|b| hom3nfe::images::decode_any(&b));
            match want {
                Some((rw, rh, rgba)) if rw == w && rh == h && rgba.len() >= w * h * 4 => {
                    let (mut off, mut worst) = (0usize, 0i32);
                    for (i, p) in px.iter().take(w * h).enumerate() {
                        let mine = [(p >> 16) & 255, (p >> 8) & 255, p & 255, p >> 24];
                        let d = (0..4).map(|c| (mine[c] as i32 - rgba[i * 4 + c] as i32).abs()).max().unwrap_or(0);
                        if d > sc.tol {
                            off += 1;
                        }
                        worst = worst.max(d);
                    }
                    if off > sc.allow {
                        println!("glcheck FAIL {}: {} of {} pixels are more than {} off the browser's picture (the furthest {}); {} allowed", sc.name, off, w * h, sc.tol, worst, sc.allow);
                        failed = true;
                    }
                }
                Some((rw, rh, _)) => {
                    println!("glcheck FAIL {}: drawn {}x{}, the browser's picture is {}x{}", sc.name, w, h, rw, rh);
                    failed = true;
                }
                None => {
                    println!("glcheck FAIL {}: its picture {}/{}.png was not read", sc.name, dir, sc.name);
                    failed = true;
                }
            }
        }
        if failed {
            bad += 1;
            for n in notes.iter().take(6) {
                println!("     the engine said: {}", n);
            }
        }
    }
    if bad == 0 && !scenes.is_empty() {
        println!("GL PASS ({} scenes: {} self-checks true, {} pictures as a browser draws them)", scenes.len(), strips, pictures);
        0
    } else {
        println!("GL FAIL ({} of {} scenes)", bad, scenes.len());
        1
    }
}

/// The shaders' arithmetic (sin, cos, exp, log, pow and the rest, worked out here in single
/// precision) against the same in double precision over each one's range: the largest error of
/// each, as a part of the true value (of 1 where the true value is smaller), and the most
/// allowed. 1 when any is over.
/// One sound held to another: how many samples differ by more than the allowance, the largest
/// difference and where. The allowance: a ten-thousandth of full scale, and what a fiftieth of
/// a sample's shift in time would make (Chromium's own single-precision steps move an
/// oscillator's edge by less).
#[cfg(quickjs)]
fn audio_diff(mine: &[f32], theirs: &[f32]) -> (usize, f32, usize) {
    let n = theirs.len();
    let (mut bad, mut worst, mut at) = (0usize, 0.0f32, 0usize);
    for i in 0..n {
        let m = mine.get(i).copied().unwrap_or(0.0);
        let r = theirs[i];
        let before = if i > 0 { (r - theirs[i - 1]).abs() } else { 0.0 };
        let after = if i + 1 < n { (theirs[i + 1] - r).abs() } else { 0.0 };
        let d = (m - r).abs();
        if d.is_nan() || d > 1e-4 + 0.02 * before.max(after) {
            bad += 1;
        }
        if d.is_nan() || d > worst {
            worst = if d.is_nan() { f32::INFINITY } else { d };
            at = i;
        }
    }
    (bad, worst, at)
}

/// The AUDIO check: every case of <dir>/cases.js is run in the engine's page runtime (its Web
/// Audio, the mixer's offline render) and its sound held to Chromium's render of the same
/// script (<dir>/chrome.bin, made by tools/mkaudiofixtures.js); each sound file is decoded
/// through a page's fetch and decodeAudioData and held to Chromium's decoding of it.
#[cfg(quickjs)]
fn audiocheck_cmd(dir: &str) -> i32 {
    use hom3nfe::pagejs::PageJs;
    let text = |name: &str| std::fs::read_to_string(format!("{}/{}", dir, name));
    let (index, cases_js) = match (text("index.txt"), text("cases.js")) {
        (Ok(a), Ok(b)) => (a, b),
        _ => {
            println!("AUDIO FAIL: {}/index.txt and cases.js could not be read", dir);
            return 1;
        }
    };
    let refs: Vec<f32> = match std::fs::read(format!("{}/chrome.bin", dir)) {
        Ok(b) => b.chunks(4).filter(|c| c.len() == 4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        Err(e) => {
            println!("AUDIO FAIL: {}/chrome.bin: {}", dir, e);
            return 1;
        }
    };
    // name -> (kind, channels, frames, rate, where its samples start)
    let mut want: Vec<(String, String, usize, usize, f64, usize)> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    for line in index.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.len() >= 6 && (w[0] == "case" || w[0] == "decode") {
            let num = |i: usize| w[i].parse::<f64>().unwrap_or(0.0);
            want.push((w[0].to_string(), w[1].to_string(), num(2) as usize, num(3) as usize, num(4), num(5) as usize));
            if w[0] == "decode" {
                files.push(w[1].to_string());
            }
        }
    }
    hom3nfe::sound::manual_clock();
    let list = files.iter().map(|f| format!("\"{}\"", f)).collect::<Vec<_>>().join(",");
    let driver = format!(
        r#"(function () {{
  var lines = [], pre = document.getElementById("r"), chain = Promise.resolve(), keep = window.__keep = [], live = new AudioContext();
  Object.keys(CASES).forEach(function (nm) {{
    chain = chain.then(function () {{
      var c = CASES[nm], ctx = new OfflineAudioContext(c.ch, c.len, c.rate || 48000);
      return Promise.resolve(c.build(ctx)).then(function () {{ return ctx.startRendering(); }}).then(function (b) {{
        keep.push(b); lines.push("case " + nm + " " + b._id + " " + b.numberOfChannels + " " + b.length + " " + b.sampleRate);
        if (c.after) {{ var x = new Float32Array(c.after(ctx, b)), e = live.createBuffer(1, x.length, 48000); e.copyToChannel(x, 0); e._push(); keep.push(e); keep.push(ctx); lines.push("case " + nm + "@after " + e._id + " 1 " + x.length + " 48000"); }}
      }});
    }}).catch(function (e) {{ lines.push("fail " + nm + " " + (e && e.message ? e.message : e)); }});
  }});
  [{}].forEach(function (f) {{
    chain = chain.then(function () {{ return fetch("/" + f); }}).then(function (r) {{ return r.arrayBuffer(); }}).then(function (ab) {{ return live.decodeAudioData(ab); }})
      .then(function (b) {{ keep.push(b); lines.push("decode " + f + " " + b._id + " " + b.numberOfChannels + " " + b.length + " " + b.sampleRate); }})
      .catch(function (e) {{ lines.push("fail " + f + " " + (e && e.message ? e.message : e)); }});
  }});
  chain.then(function () {{ lines.push("end"); pre.textContent = lines.join("\n"); }});
}})();"#,
        list
    );
    let html = "<!doctype html><html><body><pre id=\"r\"></pre><script src=\"/cases.js\"></script><script src=\"/driver.js\"></script></body></html>";
    let scripts = vec![("/cases.js".to_string(), cases_js), ("/driver.js".to_string(), driver)];
    let t0 = Instant::now();
    let Some(mut page) = PageJs::load(html, "/", &scripts, 0, "", "") else {
        println!("AUDIO FAIL: the page runtime did not start");
        return 1;
    };
    let folder = dir.to_string();
    let mut fetch = |_m: &str, url: &str, _b: Option<&[u8]>, _c: &str, _h: &[(String, String)]| -> Result<hom3nfe::http::Resp, String> {
        let name = url.trim_start_matches('/');
        if name.contains("..") || name.contains('/') {
            return Err("not a fixture".to_string());
        }
        match std::fs::read(format!("{}/{}", folder, name)) {
            Ok(body) => Ok(hom3nfe::http::Resp { status: 200, headers: vec![("Content-Type".to_string(), "audio/wav".to_string())], body }),
            Err(_) => Ok(hom3nfe::http::Resp { status: 404, headers: Vec::new(), body: Vec::new() }),
        }
    };
    let mut said = String::new();
    for round in 0..200u64 {
        let out = page.pump_with(&mut fetch);
        if let Some(h) = out.html {
            said = h;
        }
        if said.contains("\nend") {
            break;
        }
        page.tick(round * 10);
    }
    let body = said.split("<pre id=\"r\"").nth(1).and_then(|t| t.split_once('>')).and_then(|t| t.1.split("</pre>").next()).unwrap_or("").to_string();
    if std::env::var("HOM3_AUDIO_PAGE").is_ok() {
        println!("{}", said.chars().take(3000).collect::<String>());
    }
    let verbose = std::env::var("HOM3_AUDIO_VERBOSE").is_ok();
    let dump = std::env::var("HOM3_AUDIO_DUMP").ok();
    let (mut bad, mut cases, mut reads, mut decodes, mut samples) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for (kind, name, ch, len, rate, at) in want.iter() {
        let line = body.lines().find(|l| {
            let w: Vec<&str> = l.split(' ').collect();
            w.len() >= 6 && w[0] == kind && w[1] == name
        });
        let Some(line) = line else {
            let why = body.lines().find(|l| l.starts_with(&format!("fail {} ", name))).unwrap_or("it did not finish");
            println!("   FAIL audio {}: {}", name, why);
            bad += 1;
            continue;
        };
        let w: Vec<&str> = line.split(' ').collect();
        let id = w[2].parse::<u32>().unwrap_or(0);
        let Some(pcm) = hom3nfe::sound::buffer(page.sound_page(), id) else {
            println!("   FAIL audio {}: the engine holds no sound for it", name);
            bad += 1;
            continue;
        };
        if pcm.channels() != *ch || pcm.frames() != *len || pcm.rate != *rate {
            println!("   FAIL audio {}: {} channels of {} frames at {} Hz, Chromium's has {} of {} at {}", name, pcm.channels(), pcm.frames(), pcm.rate, ch, len, rate);
            bad += 1;
            continue;
        }
        let mut worst_bad = 0usize;
        let mut worst = (0.0f32, 0usize, 0usize);
        for c in 0..*ch {
            let theirs = &refs[at + c * len..at + (c + 1) * len];
            let (mut b, w, i) = audio_diff(&pcm.ch[c], theirs);
            if name.ends_with("_bytes@after") {
                // bytes a script read back (an analyser's), as 255ths: one step either way
                b = pcm.ch[c].iter().zip(theirs.iter()).filter(|(m, t)| (**m - **t).abs() > 1.01 / 255.0).count();
            }
            worst_bad += b;
            if w >= worst.0 {
                worst = (w, i, c);
            }
            if let Some(d) = dump.as_ref() {
                let bytes: Vec<u8> = pcm.ch[c].iter().flat_map(|v| v.to_le_bytes()).collect();
                let _ = std::fs::write(format!("{}/{}.{}.f32", d, name, c), bytes);
            }
        }
        samples += ch * len;
        if kind != "case" {
            decodes += 1;
        } else if name.ends_with("@after") {
            reads += 1;
        } else {
            cases += 1;
        }
        if worst_bad > 0 {
            let theirs = refs[at + worst.2 * len + worst.1];
            println!("   FAIL audio {}: {} of {} samples differ; the most at frame {} of channel {}: {} here, {} in Chromium", name, worst_bad, ch * len, worst.1, worst.2, pcm.ch[worst.2][worst.1], theirs);
            bad += 1;
        } else if verbose {
            println!("   ok   {} (largest difference {:.2e})", name, worst.0);
        }
    }
    if verbose {
        println!("   ({} ms)", t0.elapsed().as_millis());
    }
    drop(page);
    let mut rc = 0;
    if bad == 0 && cases > 0 {
        println!("AUDIO MATCH ({} sounds, {} read-backs and {} decoded files against Chromium's, {} samples)", cases, reads, decodes, samples);
    } else {
        println!("AUDIO FAIL ({} of {})", bad, want.len());
        rc = 1;
    }
    // what plays: pages' live sound through the mixer, the device as the mixer uses it, and the
    // device's thread (soundcheck.rs)
    let parts: [(&str, (usize, Vec<String>)); 3] = [
        ("AUDIO PLAY", hom3nfe::soundcheck::play(dir)),
        ("AUDIO DEVICE", hom3nfe::soundcheck::device()),
        ("AUDIO THREAD", hom3nfe::soundcheck::thread(dir)),
    ];
    for (name, (n, fails)) in parts.iter() {
        for f in fails {
            println!("   FAIL {}: {}", name.to_lowercase(), f);
        }
        if fails.is_empty() {
            println!("{} PASS ({} checks)", name, n);
        } else {
            println!("{} FAIL ({} of {})", name, fails.iter().filter(|f| !f.starts_with('(')).count(), n);
            rc = 1;
        }
    }
    rc
}

#[cfg(not(quickjs))]
fn audiocheck_cmd(_dir: &str) -> i32 {
    println!("AUDIO: not checked (this build has no JavaScript engine)");
    1
}

/// The GAMES check: the interpreter against V8's answers, packs, the checks' own game played,
/// the GAMES screen (gamecheck.rs).
fn gamescheck_cmd(dir: &str) -> i32 {
    use hom3nfe::gamecheck as g;
    let (wasm, what) = g::wasm(dir);
    let parts = [("GAMES WASM", wasm, what), ("GAMES PACKS", g::packs(dir), String::new()), ("GAMES PLAY", g::play(dir), String::new()), ("GAMES SCREEN", g::screen(dir), String::new())];
    let mut rc = 0;
    for (name, t, what) in parts {
        for f in &t.bad {
            println!("   FAIL {}: {}", name.to_lowercase(), f);
        }
        if t.bad.is_empty() {
            println!("{} {} ({})", name, if what.is_empty() { "PASS" } else { "MATCH" }, if what.is_empty() { format!("{} checks", t.n) } else { what });
        } else {
            println!("{} FAIL ({} of {})", name, t.bad.len(), t.n);
            rc = 1;
        }
    }
    rc
}

fn glmath_cmd() -> i32 {
    use hom3nfe::glslx as k;
    let mut bad = 0;
    let mut check = |name: &str, allow: f64, xs: &mut dyn Iterator<Item = (f64, f64)>| {
        let (mut worst, mut at) = (0.0f64, 0.0f64);
        let mut n = 0u64;
        for (got, want) in xs {
            n += 1;
            let e = if got.is_nan() || want.is_nan() { if got.is_nan() == want.is_nan() { 0.0 } else { f64::INFINITY } } else { (got - want).abs() / want.abs().max(1.0) };
            if e > worst {
                worst = e;
                at = want;
            }
        }
        let ok = worst <= allow;
        println!("glmath {:<6} {:>9} values: largest error {:.2e} (near {:.6}); allowed {:.0e}{}", name, n, worst, at, allow, if ok { "" } else { "   OVER" });
        if !ok {
            bad += 1;
        }
    };
    // values spread evenly over [lo, hi]
    let lin = |lo: f64, hi: f64, n: usize| (0..=n).map(move |i| (lo + (hi - lo) * i as f64 / n as f64) as f32);
    // values spread by their size over [lo, hi] (both above nought)
    let geo = |lo: f64, hi: f64, n: usize| (0..=n).map(move |i| (lo * (hi / lo).powf(i as f64 / n as f64)) as f32);
    check("sin", 3e-7, &mut lin(-10.0, 10.0, 400_000).chain(lin(-5000.0, 5000.0, 400_000)).map(|x| (k::k_sin(x) as f64, (x as f64).sin())));
    check("cos", 3e-7, &mut lin(-10.0, 10.0, 400_000).chain(lin(-5000.0, 5000.0, 400_000)).map(|x| (k::k_cos(x) as f64, (x as f64).cos())));
    check("tan", 2e-6, &mut lin(-1.55, 1.55, 400_000).chain(lin(-100.0, 100.0, 400_000)).filter(|x| (*x as f64).cos().abs() > 1e-3).map(|x| (k::k_tan(x) as f64, (x as f64).tan())));
    check("exp", 3e-7, &mut lin(-80.0, 80.0, 400_000).map(|x| (k::k_exp(x) as f64 / (x as f64).exp(), 1.0)));
    check("log", 3e-7, &mut geo(1e-30, 1e30, 400_000).chain(lin(0.5, 2.0, 200_000)).map(|x| (k::k_log(x) as f64, (x as f64).ln())));
    check("pow", 4e-6, &mut geo(1e-3, 1e3, 600).flat_map(|x| lin(-6.0, 6.0, 600).map(move |y| (x, y))).map(|(x, y)| (k::k_pow(x, y) as f64 / (x as f64).powf(y as f64), 1.0)));
    check("atan", 3e-7, &mut lin(-10.0, 10.0, 400_000).chain(geo(1e-6, 1e6, 100_000)).map(|x| (k::k_atan(x) as f64, (x as f64).atan())));
    check("atan2", 4e-7, &mut lin(-8.0, 8.0, 500).flat_map(|y| lin(-8.0, 8.0, 500).map(move |x| (y, x))).filter(|(y, x)| *x != 0.0 || *y != 0.0).map(|(y, x)| (k::k_atan2(y, x) as f64, (y as f64).atan2(x as f64))));
    check("asin", 6e-7, &mut lin(-1.0, 1.0, 400_000).map(|x| (k::k_asin(x) as f64, (x as f64).asin())));
    check("acos", 6e-7, &mut lin(-1.0, 1.0, 400_000).map(|x| (k::k_acos(x) as f64, (x as f64).acos())));
    check("sinh", 6e-7, &mut lin(-10.0, 10.0, 400_000).map(|x| (k::k_sinh(x) as f64, (x as f64).sinh())));
    check("cosh", 6e-7, &mut lin(-10.0, 10.0, 400_000).map(|x| (k::k_cosh(x) as f64, (x as f64).cosh())));
    check("tanh", 6e-7, &mut lin(-10.0, 10.0, 400_000).map(|x| (k::k_tanh(x) as f64, (x as f64).tanh())));
    // the values a shader counts on being exact
    let exact = [
        ("sin 0", k::k_sin(0.0), 0.0f32),
        ("cos 0", k::k_cos(0.0), 1.0),
        ("tan 0", k::k_tan(0.0), 0.0),
        ("exp 0", k::k_exp(0.0), 1.0),
        ("log 1", k::k_log(1.0), 0.0),
        ("pow 2 3", k::k_pow(2.0, 3.0), 8.0),
        ("pow 4 0.5", k::k_pow(4.0, 0.5), 2.0),
        ("pow x 0", k::k_pow(7.5, 0.0), 1.0),
        ("pow 0 2", k::k_pow(0.0, 2.0), 0.0),
        ("atan 0", k::k_atan(0.0), 0.0),
        ("asin 0", k::k_asin(0.0), 0.0),
        ("acos 1", k::k_acos(1.0), 0.0),
        ("floor -2.25", k::k_floor(-2.25), -3.0),
        ("ceil -2.25", k::k_ceil(-2.25), -2.0),
        ("trunc -2.25", k::k_trunc(-2.25), -2.0),
        ("fract -2.25", k::k_fract(-2.25), 0.75),
        ("mod -4 3", k::k_mod(-4.0, 3.0), 2.0),
        ("rint 2.5", k::k_rint(2.5), 2.0),
        ("rint 3.5", k::k_rint(3.5), 4.0),
        ("smooth mid", k::k_smooth(0.0, 1.0, 0.5), 0.5),
    ];
    for (name, got, want) in exact.iter() {
        if got != want {
            println!("glmath exact {}: {} (should be {})", name, got, want);
            bad += 1;
        }
    }
    if bad == 0 {
        println!("GLMATH PASS (13 functions over their ranges, {} exact values)", exact.len());
        0
    } else {
        println!("GLMATH FAIL ({} over)", bad);
        1
    }
}

fn render_cmd(tree_path: &str, out: &str, state_path: Option<&String>) -> i32 {
    let tree = match load(tree_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("ERROR: {}", e);
            return 1;
        }
    };
    let st = match state_path {
        Some(p) => match load(p) {
            Ok(v) => state_from(&v),
            Err(e) => {
                eprintln!("ERROR: {}", e);
                return 1;
            }
        },
        None => State::default(),
    };
    let (cv, hits, ch) = view::render(&tree, &st);
    if let Err(e) = std::fs::write(out, cv.png()) {
        eprintln!("ERROR: {}: {}", out, e);
        return 1;
    }
    println!("rendered {} -> {} ({} hit regions, content {} px)", tree_path, out, hits.len(), ch);
    0
}

fn tls_cmd(addr: &str, name: &str, suites: Option<&String>, now: Option<&String>) -> i32 {
    use std::io::{Read, Write};
    if let Ok(r) = std::env::var("HOM3_WEB_ROOTS") {
        hom3nfe::cert::set_roots_file(&r);
    }
    let mut opts = hom3nfe::tls::Opts::default();
    if let Some(s) = suites.filter(|s| s.as_str() != "-") {
        opts.suites = s.split(',').filter_map(|x| u16::from_str_radix(x.trim(), 16).ok()).collect();
    }
    opts.now = now.and_then(|n| n.parse::<i64>().ok());
    // the key exchange groups to offer: HOM3_TLS_GROUPS="0017,001d" (the checks force each one)
    if let Ok(g) = std::env::var("HOM3_TLS_GROUPS") {
        opts.groups = g.split(',').filter_map(|x| u16::from_str_radix(x.trim(), 16).ok()).collect();
    }
    let sock = match std::net::TcpStream::connect(addr) {
        Ok(s) => s,
        Err(e) => {
            println!("ERR connect: {}", e);
            return 1;
        }
    };
    let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let _ = sock.set_nodelay(true);
    let t0 = Instant::now();
    let mut t = match hom3nfe::tls::Tls::connect(sock, name, &opts) {
        Ok(t) => t,
        Err(e) => {
            println!("ERR {}", e);
            return 1;
        }
    };
    let hs_ms = t0.elapsed().as_millis();
    let req = format!("GET / HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", name);
    if let Err(e) = t.write_all(req.as_bytes()) {
        println!("ERR write: {}", e);
        return 1;
    }
    let mut body = Vec::new();
    if let Err(e) = t.read_to_end(&mut body) {
        println!("ERR read: {}", e);
        return 1;
    }
    t.close();
    let text = String::from_utf8_lossy(&body);
    let first = text.lines().next().unwrap_or("").to_string();
    let i = &t.info;
    println!("OK {} {} {} | {} | {} | {} bytes | handshake {} ms | {} by {}", i.version, i.suite, i.group, first, sha_tail(&body), body.len(), hs_ms, i.who, i.issuer);
    0
}

fn sha_tail(b: &[u8]) -> String {
    // the body's sha256 (after the header), so tools/tlscheck.py can compare what arrived
    let start = b.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(b.len());
    hom3nfe::sha2::hex(&hom3nfe::sha2::hash(hom3nfe::sha2::Alg::Sha256, &b[start..]))
}

fn webshot_cmd(url: &str, out: &str) -> i32 {
    let t0 = Instant::now();
    let mut c = Client::new(0);
    c.settle_pages = true;
    let dl = std::env::temp_dir().join("engine-real-downloads").to_string_lossy().to_string();
    c.open_web(url, &dl, "pc-real", 0);
    let mut finished = web_wait(&mut c, &t0);
    // a site with no secure version stops at the window's question; this check answers it yes,
    // as a person would by tapping "Open over plain http", so the plain-http path is tried too
    let mut asked = false;
    if c.web.as_ref().map(|w| w.insecure.is_some()).unwrap_or(false) {
        asked = true;
        let now = t0.elapsed().as_millis() as u64;
        c.act(view::Action::Go("hom3web:http".to_string()), now);
        finished = web_wait(&mut c, &t0);
    }
    let cv = c.render();
    let _ = std::fs::write(out, cv.png());
    let ms = t0.elapsed().as_millis();
    let Some(w) = c.web.as_ref() else {
        println!("ERR {} | the window closed", url);
        return 1;
    };
    let failed = c.tree.to_json().contains("could not be opened");
    if w.insecure.is_some() {
        println!("ERR {} | still asking about plain http after the yes | {} ms", url, ms);
        return 1;
    }
    if failed || w.url.is_none() || w.status == 0 {
        let why = c.tree.arr("c").first().map(|card| card.arr("c").iter().filter_map(|t| t.s("x").map(|x| x.to_string())).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        println!("ERR {} | {} | {} ms", url, why, ms);
        return 1;
    }
    let how = match &w.tls {
        Some(t) => format!("{} {} {} | cert {} by {}, until {}", t.version, t.suite, t.group, t.who, t.issuer, t.until),
        None if asked => "plain http, after the window asked (answered yes)".to_string(),
        None => "plain http".to_string(),
    };
    let at = w.url.as_ref().map(|u| u.href()).unwrap_or_default();
    let pics = if w.images == 1 { "1 image".to_string() } else { format!("{} images", w.images) };
    // a page still bringing in its parts when the check stopped waiting says so
    let took = if finished { format!("{} ms", ms) } else { format!("{} ms, still loading when the check stopped waiting", ms) };
    println!("OK {} | {} | HTTP {} | \"{}\" | {} | {}", at, how, w.status, w.title.chars().take(60).collect::<String>(), pics, took);
    0
}

/// Tick the client until the web window's fetch is done (at most 20 s).
/// Wait for the window's fetch to end (at most 20 s); true when it ended.
fn web_wait(c: &mut Client, t0: &Instant) -> bool {
    let start = Instant::now();
    let mut ended = false;
    loop {
        let now = t0.elapsed().as_millis() as u64;
        c.tick(now);
        let busy = c.web.as_ref().map(|w| w.loading.is_some() || w.rx.is_some()).unwrap_or(false);
        if !busy {
            ended = true;
            break;
        }
        if start.elapsed().as_secs() >= 20 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let now = t0.elapsed().as_millis() as u64;
    c.tick(now);
    c.render();
    c.settle_now();
    ended
}

fn tap_tag(c: &mut Client, tag: &str, now: u64) -> bool {
    c.render();
    c.settle_now();
    let hit = c.hits.iter().rev().find(|h| h.tag == tag).cloned();
    match hit {
        Some(h) => {
            let (x, y) = (h.x + h.w / 2, h.y + h.h / 2);
            c.touch(Touch::Down(x, y), now);
            c.touch(Touch::Up(x, y), now + 50);
            true
        }
        None => false,
    }
}

fn script_cmd(port: &str, script: &str, outdir: &str) -> i32 {
    let port: u16 = match port.parse() {
        Ok(p) => p,
        Err(_) => {
            eprintln!("ERROR: bad port {}", port);
            return 2;
        }
    };
    let text = match std::fs::read_to_string(script) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("ERROR: {}: {}", script, e);
            return 2;
        }
    };
    let _ = std::fs::create_dir_all(outdir);
    let t0 = Instant::now();
    let mut c = Client::new(port);
    // each frame drawn here is the page as it is (its new layout waited for)
    c.settle_pages = true;
    let (mut checks, mut fails) = (0, 0);
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let now = t0.elapsed().as_millis() as u64;
        let (cmd, arg) = match line.find(' ') {
            Some(i) => (&line[..i], line[i + 1..].trim()),
            None => (line, ""),
        };
        let ok: Option<bool> = match cmd {
            "go" => {
                c.navigate(arg, true, now);
                None
            }
            "tap" => Some(tap_tag(&mut c, arg, now)),
            "key" => {
                let k = if arg == "space" { " " } else { arg };
                c.key(k, now);
                None
            }
            // a key from a hardware keyboard, as the device delivers it (tab and esc included)
            "hwkey" => {
                let k = if arg == "space" { " " } else { arg };
                c.touch(Touch::Key(k.to_string()), now);
                None
            }
            // a key let go (the device sends one when a held key is released)
            "hwkeyup" => {
                let k = if arg == "space" { " " } else { arg };
                c.touch(Touch::KeyUp(k.to_string()), now);
                None
            }
            // a finger (or the mouse's button) on the frame's canvas, at fractions of its box on the
            // screen: press, move or release FX FY (a check: the canvas is on the screen)
            "canvas" => {
                let mut it = arg.split_whitespace();
                let what = it.next().unwrap_or("");
                let fx: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                let fy: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                if what == "press" {
                    c.render();
                    c.settle_now();
                }
                let id = c.game.as_ref().map(|g| format!("game:{}", g.id)).unwrap_or_default();
                match c.hits.iter().rev().find(|h| h.tag == id).cloned() {
                    Some(h) => {
                        let (x, y) = (h.x + (h.w as f64 * fx) as i32, h.y + (h.h as f64 * fy) as i32);
                        let t = match what {
                            "press" => Touch::Down(x, y),
                            "move" => Touch::Move(x, y),
                            _ => Touch::Up(x, y),
                        };
                        c.touch(t, now);
                        c.tick(now);
                        c.render();
                        Some(true)
                    }
                    None => Some(false),
                }
            }
            "game_frames_gt" => {
                // the game's frames, ticked for up to 3 s until there are more than N
                let want: u64 = arg.trim().parse().unwrap_or(0);
                let start = std::time::Instant::now();
                // frames as the device draws them: a page's new layout is not waited for
                c.settle_pages = false;
                while c.game.as_ref().map(|g| g.frames).unwrap_or(0) <= want && start.elapsed().as_millis() < 3000 {
                    std::thread::sleep(std::time::Duration::from_millis(17));
                    let later = t0.elapsed().as_millis() as u64;
                    c.tick(later);
                    c.render();
                }
                c.settle_pages = true;
                let n = c.game.as_ref().map(|g| g.frames).unwrap_or(0);
                if n <= want {
                    println!("     the game has drawn {} frames ({} ms a frame)", n, c.game.as_ref().map(|g| g.frame_ms()).unwrap_or(0));
                }
                Some(n > want)
            }
            "no_game" => Some(c.game.is_none()),
            "game_says" => {
                // the game's live texts (score, messages) contain this, within 3 s
                let start = std::time::Instant::now();
                loop {
                    let ok = c.game.as_ref().map(|g| g.status().contains(arg)).unwrap_or(false);
                    if ok || start.elapsed().as_millis() >= 3000 {
                        break Some(ok);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(17));
                    let later = t0.elapsed().as_millis() as u64;
                    c.tick(later);
                    c.render();
                }
            }
            "wheel" => {
                c.render(); // a frame on screen first, as on the device (the page's height is known)
                c.touch(Touch::Wheel(arg.trim().parse::<i32>().unwrap_or(0)), now);
                None
            }
            "mouse" => {
                c.touch(Touch::Button(arg.trim().to_string()), now);
                None
            }
            "type" => {
                for ch in arg.chars() {
                    c.key(&ch.to_string(), now);
                }
                None
            }
            // the web window: open it on an address (the Portal's opening, without the app)
            "webgo" => {
                let dl = format!("{}/downloads", outdir);
                c.open_web(arg, &dl, "pc-check", now);
                web_wait(&mut c, &t0);
                None
            }
            // the window's fetch done (page, its stylesheets and images, or a file)
            "webwait" => {
                web_wait(&mut c, &t0);
                None
            }
            // the targets on the screen, by name (writing flows: prints, checks nothing)
            "hits" => {
                c.render();
                c.settle_now();
                let tags: Vec<String> = c.hits.iter().map(|h| h.tag.clone()).filter(|t| !t.is_empty()).collect();
                println!("     hits: {}", tags.join(" | "));
                None
            }
            // the targets of the Nth frame's page (its tags), printed
            "frame_hits" => {
                c.render();
                println!("     frame hits: {}", c.sub_tags(arg.trim().parse().unwrap_or(0)).join(" | "));
                None
            }
            "webat" => Some(c.web.as_ref().and_then(|w| w.url.as_ref()).map(|u| u.href() == arg).unwrap_or(false)),
            "webopen" => Some(c.web.is_some()),
            // the app's page runtime is not running (never in the web window)
            "nojs" => Some(!c.js_running()),
            "webclosed" => Some(c.web.is_none()),
            "webcookies" => Some(c.web_cookies().to_string() == arg),
            "webimages" => Some(c.web.as_ref().map(|w| w.images.to_string() == arg).unwrap_or(false)),
            // a file the window saved: "webfile NAME SHA256"
            "webfile" => {
                let (name, want) = arg.split_once(' ').unwrap_or((arg, ""));
                let p = format!("{}/downloads/{}", outdir, name);
                let got = std::fs::read(&p).map(|b| hom3nfe::sha2::hex(&hom3nfe::sha2::hash(hom3nfe::sha2::Alg::Sha256, &b))).unwrap_or_default();
                Some(got == want)
            }
            // what the app (the stand-in) says at a path: "appget PATH TEXT"
            "appget" => {
                let (path, want) = arg.split_once(' ').unwrap_or((arg, ""));
                let r = hom3nfe::http::request(port, "GET", path, None, "", &mut c.jar);
                Some(r.map(|r| String::from_utf8_lossy(&r.body).contains(want)).unwrap_or(false))
            }
            // a finger along the Nth slider on the screen (input type range, in reading order):
            // down at FX0 of its width, moved to FX1 in four steps, lifted there: "slide N FX0 FX1"
            "slide" => {
                c.render();
                c.settle_now();
                let mut it = arg.split_whitespace();
                let n: usize = it.next().and_then(|t| t.parse().ok()).unwrap_or(0);
                let f0: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                let f1: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                // the sliders in reading order: top to bottom, left to right
                let mut sliders: Vec<(i32, i32, i32, i32)> = c.hits.iter().filter(|h| matches!(h.act, hom3nfe::view::Action::Range { .. })).map(|h| (h.x, h.y, h.w, h.h)).collect();
                sliders.sort_by_key(|r| (r.1, r.0));
                match sliders.get(n) {
                    Some(&(x, y, w, h)) => {
                        let at = |f: f64| x + (f * w as f64) as i32;
                        let my = y + h / 2;
                        c.touch(Touch::Down(at(f0), my), now);
                        for k in 1..=4 {
                            let f = f0 + (f1 - f0) * k as f64 / 4.0;
                            c.touch(Touch::Move(at(f), my), now + 20 * k as u64);
                        }
                        c.touch(Touch::Up(at(f1), my), now + 100);
                        c.tick(now + 110);
                        c.render();
                        Some(true)
                    }
                    None => {
                        println!("     slide: {} sliders on the screen", sliders.len());
                        Some(false)
                    }
                }
            }
            "drag" => {
                let dy: i32 = arg.parse().unwrap_or(0);
                c.render();
                c.settle_now();
                c.touch(Touch::Down(400, 700), now);
                c.touch(Touch::Move(400, 700 + dy), now + 20);
                c.touch(Touch::Up(400, 700 + dy), now + 40);
                None
            }
            // a finger by hand: "press X Y", "move X Y", "release X Y" (panel px), each drawn first
            "press" | "move" | "release" => {
                let mut it = arg.split_whitespace().filter_map(|t| t.parse::<i32>().ok());
                let (x, y) = (it.next().unwrap_or(0), it.next().unwrap_or(0));
                if cmd == "press" {
                    c.render();
                    c.settle_now();
                }
                let t = match cmd {
                    "press" => Touch::Down(x, y),
                    "move" => Touch::Move(x, y),
                    _ => Touch::Up(x, y),
                };
                c.touch(t, now);
                c.tick(now);
                c.render();
                None
            }
            // what was copied last is exactly this
            "clip" => Some(c.clipboard == arg),
            // the device's loop for a while: ticked and drawn about every 17 ms for MS ms
            "run" => {
                let ms: u64 = arg.trim().parse().unwrap_or(0);
                let start = std::time::Instant::now();
                c.settle_pages = false;
                while (start.elapsed().as_millis() as u64) < ms {
                    std::thread::sleep(std::time::Duration::from_millis(17));
                    let later = t0.elapsed().as_millis() as u64;
                    c.tick(later);
                    c.render();
                }
                c.settle_pages = true;
                None
            }
            "wait" => {
                let ms: u64 = arg.parse().unwrap_or(0);
                std::thread::sleep(std::time::Duration::from_millis(ms));
                let later = t0.elapsed().as_millis() as u64;
                c.tick(later);
                None
            }
            "shot" => {
                let cv = c.render();
                let p = format!("{}/{}.png", outdir, arg);
                Some(std::fs::write(&p, cv.png()).is_ok())
            }
            "expect" => Some(c.tree.to_json().contains(arg) || c.st.toast.contains(arg)),
            // a field's typed value: "field NAME VALUE"
            "field" => {
                let (name, want) = arg.split_once(' ').unwrap_or((arg, ""));
                Some(c.st.field(name).unwrap_or("") == want)
            }
            // the file chosen for a file input: "chosen NAME FILENAME"
            "chosen" => {
                let (name, want) = arg.split_once(' ').unwrap_or((arg, ""));
                Some(c.st.file(name).map(|p| p.ends_with(&format!("/{}", want))).unwrap_or(false))
            }
            // which field has the focus ("focus none": no field)
            "focus" => Some(if arg == "none" { c.st.focus.is_empty() } else { c.st.focus == arg }),
            "expect_not" => Some(!c.tree.to_json().contains(arg) && !c.st.toast.contains(arg)),
            // the page in a frame (an iframe) of the page has this text / has not
            "in_frame" => Some(c.sub_trees().contains(arg)),
            "not_in_frame" => Some(!c.sub_trees().contains(arg)),
            // how many frames show their page, frames drawn as the device draws them (ticked and
            // drawn for up to 3 s until that many show; exactly that many then)
            "frames" => {
                let want: usize = arg.trim().parse().unwrap_or(0);
                let start = std::time::Instant::now();
                while c.subs_shown() < want && start.elapsed().as_millis() < 3000 {
                    std::thread::sleep(std::time::Duration::from_millis(17));
                    let later = t0.elapsed().as_millis() as u64;
                    c.tick(later);
                    c.render();
                }
                let n = c.subs_shown();
                if n != want {
                    println!("     {} frames show their page", n);
                }
                Some(n == want)
            }
            // a tap at a place in the box of the Nth frame shown (FX, FY from its top left, 0 to
            // 1), through the page around it, as a finger's: "frame_touch N FX FY"
            "frame_touch" => {
                c.render();
                let mut it = arg.split_whitespace();
                let n: usize = it.next().and_then(|t| t.parse().ok()).unwrap_or(0);
                let fx: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                let fy: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                match c.sub_box(n) {
                    Some((bx, by, bw, bh)) => {
                        let (x, y) = (bx + (fx * bw as f64) as i32, by + (fy * bh as f64) as i32);
                        c.touch(Touch::Down(x, y), now);
                        c.touch(Touch::Up(x, y), now + 50);
                        c.tick(now + 60);
                        c.render();
                        Some(true)
                    }
                    None => Some(false),
                }
            }
            // a tap on the target with this tag in the Nth frame's page, where it is on the
            // screen (through the page around it, as a finger's): "frame_tap N TAG"
            "frame_tap" => {
                c.render();
                c.settle_now();
                let (n, tag) = arg.split_once(' ').unwrap_or(("0", arg));
                match c.sub_hit(n.parse().unwrap_or(0), tag) {
                    Some((x, y)) => {
                        c.touch(Touch::Down(x, y), now);
                        c.touch(Touch::Up(x, y), now + 50);
                        c.tick(now + 60);
                        c.render();
                        Some(true)
                    }
                    None => Some(false),
                }
            }
            "expect_toast" => Some(c.st.toast.contains(arg)),
            "cookies" => Some(c.jar.count().to_string() == arg),
            "scroll_gt" => Some(c.st.scroll > arg.parse::<i32>().unwrap_or(0)),
            // the frame's colour at a place in the page's canvas box: "game_pixel FX FY RRGGBB
            // [TOL]" (FX, FY from the box's top left, 0 to 1; each channel within TOL, 8 unless given)
            // the screen's colour at a place (panel px): "pixel X Y RRGGBB [TOL]"
            "pixel" => {
                let cv = c.render();
                let mut it = arg.split_whitespace();
                let x: i32 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0);
                let y: i32 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0);
                let want = it.next().and_then(|t| u32::from_str_radix(t, 16).ok()).unwrap_or(0);
                let tol: i32 = it.next().and_then(|t| t.parse().ok()).unwrap_or(8);
                let (sw, sh) = (hom3nfe::gfx::scr_w(), hom3nfe::gfx::scr_h());
                let got = if x >= 0 && y >= 0 && x < sw && y < sh { cv.px.get((y * sw + x) as usize).copied() } else { None };
                let near = |g: u32| [16u32, 8, 0].iter().all(|s| (((g >> s) & 255) as i32 - ((want >> s) & 255) as i32).abs() <= tol);
                match got {
                    Some(p) if near(p) => Some(true),
                    Some(p) => {
                        println!("     pixel: #{:06x} at {},{}", p & 0xff_ffff, x, y);
                        Some(false)
                    }
                    None => Some(false),
                }
            }
            // the frame's colour at a place in the box of the Nth frame shown (an iframe's page):
            // "frame_pixel N FX FY RRGGBB [TOL]"
            "frame_pixel" => {
                let cv = c.render();
                let mut it = arg.split_whitespace();
                let n: usize = it.next().and_then(|t| t.parse().ok()).unwrap_or(0);
                let fx: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                let fy: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                let want = it.next().and_then(|t| u32::from_str_radix(t, 16).ok()).unwrap_or(0);
                let tol: i32 = it.next().and_then(|t| t.parse().ok()).unwrap_or(8);
                match c.sub_box(n) {
                    Some((bx, by, bw, bh)) => {
                        let (x, y) = (bx + (fx * bw as f64) as i32, by + (fy * bh as f64) as i32);
                        let (sw, sh) = (hom3nfe::gfx::scr_w(), hom3nfe::gfx::scr_h());
                        let got = if x >= 0 && y >= 0 && x < sw && y < sh { cv.px.get((y * sw + x) as usize).copied() } else { None };
                        let near = |g: u32| [16u32, 8, 0].iter().all(|s| (((g >> s) & 255) as i32 - ((want >> s) & 255) as i32).abs() <= tol);
                        match got {
                            Some(p) if near(p) => Some(true),
                            Some(p) => {
                                println!("     frame_pixel: #{:06x} at {},{} (box {}x{} at {},{})", p & 0xff_ffff, x, y, bw, bh, bx, by);
                                Some(false)
                            }
                            None => {
                                println!("     frame_pixel: {},{} is off the screen (box {}x{} at {},{})", x, y, bw, bh, bx, by);
                                Some(false)
                            }
                        }
                    }
                    None => {
                        println!("     frame_pixel: no frame {} on the screen", n);
                        Some(false)
                    }
                }
            }
            "game_pixel" => {
                let cv = c.render();
                let mut it = arg.split_whitespace();
                let fx: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                let fy: f64 = it.next().and_then(|t| t.parse().ok()).unwrap_or(0.5);
                let want = it.next().and_then(|t| u32::from_str_radix(t, 16).ok()).unwrap_or(0);
                let tol: i32 = it.next().and_then(|t| t.parse().ok()).unwrap_or(8);
                match c.game.as_ref() {
                    Some(g) => {
                        let (bx, by, bw, bh) = g.box_rect();
                        let (x, y) = (bx + (fx * bw as f64) as i32, by + (fy * bh as f64) as i32);
                        let (sw, sh) = (hom3nfe::gfx::scr_w(), hom3nfe::gfx::scr_h());
                        let got = if x >= 0 && y >= 0 && x < sw && y < sh { cv.px.get((y * sw + x) as usize).copied() } else { None };
                        let near = |g: u32| [16u32, 8, 0].iter().all(|s| (((g >> s) & 255) as i32 - ((want >> s) & 255) as i32).abs() <= tol);
                        match got {
                            Some(p) if near(p) => Some(true),
                            Some(p) => {
                                println!("     game_pixel: #{:06x} at {},{} (box {}x{} at {},{})", p & 0xff_ffff, x, y, bw, bh, bx, by);
                                Some(false)
                            }
                            None => {
                                println!("     game_pixel: {},{} is off the screen (box {}x{} at {},{})", x, y, bw, bh, bx, by);
                                Some(false)
                            }
                        }
                    }
                    None => Some(false),
                }
            }
            _ => {
                println!("FAIL unknown command: {}", line);
                fails += 1;
                checks += 1;
                continue;
            }
        };
        if let Some(good) = ok {
            checks += 1;
            if good {
                println!("ok   {}", line);
            } else {
                fails += 1;
                println!("FAIL {}   (screen: {:?}, toast: {:?})", line, c.tree.sd("x"), c.st.toast);
            }
        }
    }
    if fails > 0 {
        println!("SCRIPT FAIL ({} of {} checks)", fails, checks);
        1
    } else {
        println!("SCRIPT PASS ({} checks)", checks);
        0
    }
}
